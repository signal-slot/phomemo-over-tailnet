//! The setup shell: tailnet-rs's [`Shell`] with this firmware's own settings
//! (`printer`, `port`), run on core 1.
//!
//! The shell is written against blocking calls, so it gets a core of its
//! own and waits by spinning. What needs the radio, the network stack or a
//! flash write is handed to the Wi-Fi task on core 0 ([`crate::wifi`]) as a
//! [`Request`], and the shell waits for the [`Response`].

use crate::{config, console};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;
use critical_section::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use tailnet::shell::{
    ApInfo, Console, NodeState, Platform, SavedConfig, Shell, StatusSnapshot, WifiNetwork,
};

/// Work for core 0.
pub enum Request {
    Scan,
    Connect {
        ssid: String,
        password: String,
    },
    Reconnect,
    Save(SavedConfig),
    /// Stores a setting, or removes it.
    Set(&'static str, Option<String>),
    FactoryReset,
    StartNode,
}

pub enum Response {
    Scan(Result<Vec<ApInfo>, String>),
    /// The address after joining a network.
    Address(Result<String, String>),
    Done(Result<(), String>),
}

pub static REQUESTS: Channel<CriticalSectionRawMutex, Request, 1> = Channel::new();
pub static RESPONSES: Channel<CriticalSectionRawMutex, Response, 1> = Channel::new();

/// What `status` shows on the Wi-Fi line; the Wi-Fi task keeps it current.
static WIFI_STATE: Mutex<RefCell<String>> = Mutex::new(RefCell::new(String::new()));
/// Why the chip last reset, for `status`.
static LAST_RESET: Mutex<RefCell<String>> = Mutex::new(RefCell::new(String::new()));

pub fn set_wifi_state(s: String) {
    critical_section::with(|cs| *WIFI_STATE.borrow_ref_mut(cs) = s);
}

pub fn set_last_reset(s: String) {
    critical_section::with(|cs| *LAST_RESET.borrow_ref_mut(cs) = s);
}

fn spin(d: Duration) {
    embassy_time::block_for(embassy_time::Duration::from_micros(d.as_micros() as u64));
}

/// Hands `req` to core 0 and waits for the answer.
fn call(req: Request) -> Response {
    let mut req = Some(req);
    while let Some(r) = req.take() {
        if let Err(embassy_sync::channel::TrySendError::Full(r)) = REQUESTS.try_send(r) {
            req = Some(r);
            spin(Duration::from_millis(2));
        }
    }
    loop {
        if let Ok(r) = RESPONSES.try_receive() {
            return r;
        }
        spin(Duration::from_millis(2));
    }
}

/// Keys of the shell's settings in [`config`]; the node's identity lives
/// beside them under other keys.
const K_WIFI: &str = "wifi.";
const K_HOST: &str = "hostname";
const K_AUTHKEY: &str = "authkey";
const K_PORT: &str = "port";
const K_PRINTER: &str = "printer";

/// The tailnet port of the line service when `port` has not set another.
pub const DEFAULT_PORT: u16 = 35930;
/// The ports of the MCP server and of the raw stream.
pub const MCP_PORT: u16 = 80;
pub const RAW_PORT: u16 = 9100;

/// The tailnet port of the line service.
pub fn port() -> u16 {
    config::values()
        .get(K_PORT)
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// The printer's Bluetooth address as it was typed, if one is set.
pub fn printer() -> Option<String> {
    config::values().get(K_PRINTER).cloned()
}

/// A Bluetooth address (`11:22:33:44:55:66`) as its six bytes, the last
/// one first, as the controller takes it.
pub fn parse_address(text: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = text.split(':');
    for b in out.iter_mut().rev() {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *b = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

const HELP: &[&str] = &[
    "printer <address>  Bluetooth address of the printer (as on its test page)",
    "port <n>           TCP port of the line service (default 35930)",
];

/// Wi-Fi, the hostname and the auth key as stored; `None` until something
/// is saved, as on the ESP32.
pub fn saved_config() -> Option<SavedConfig> {
    let v = config::values();
    let networks: Vec<WifiNetwork> = v
        .iter()
        .filter(|(k, _)| k.starts_with(K_WIFI))
        .filter_map(|(_, n)| {
            let (ssid, password) = n.split_once('\t')?;
            Some(WifiNetwork {
                ssid: ssid.to_string(),
                password: password.to_string(),
            })
        })
        .collect();
    let cfg = SavedConfig {
        networks,
        hostname: v.get(K_HOST).cloned().unwrap_or_default(),
        auth_key: v.get(K_AUTHKEY).cloned(),
    };
    (cfg != SavedConfig::default()).then_some(cfg)
}

/// Whether a Wi-Fi network is known.
pub fn has_wifi() -> bool {
    saved_config().is_some_and(|c| !c.networks.is_empty())
}

/// Writes `c` into the stored values, replacing Wi-Fi, the hostname and the
/// auth key; the adapter's settings stay.
pub fn store_config(v: &mut BTreeMap<String, String>, c: &SavedConfig) {
    v.retain(|k, _| !(k.starts_with(K_WIFI) || [K_HOST, K_AUTHKEY].contains(&k.as_str())));
    for (i, n) in c.networks.iter().enumerate() {
        v.insert(
            format!("{K_WIFI}{i}"),
            format!("{}\t{}", n.ssid, n.password),
        );
    }
    if !c.hostname.is_empty() {
        v.insert(K_HOST.into(), c.hostname.clone());
    }
    if let Some(key) = &c.auth_key {
        v.insert(K_AUTHKEY.into(), key.clone());
    }
}

struct UsbConsole;

impl Console for UsbConsole {
    fn read_byte(&mut self, timeout: Duration) -> Option<u8> {
        let mut waited = Duration::ZERO;
        loop {
            if let Some(b) = console::try_read_byte() {
                return Some(b);
            }
            if waited >= timeout {
                return None;
            }
            spin(Duration::from_millis(5));
            waited += Duration::from_millis(5);
        }
    }

    fn write(&mut self, s: &str) {
        console::print(s);
    }
}

struct PicoPlatform;

impl Platform for PicoPlatform {
    fn product(&self) -> &str {
        "phomemo-over-tailnet"
    }

    fn default_hostname(&self) -> &str {
        "phomemo"
    }

    fn app_help(&self) -> &[&str] {
        HELP
    }

    fn app_command(&self, verb: &str, args: &[&str]) -> Option<String> {
        let (key, value): (&'static str, String) = match (verb, args) {
            ("printer", [address]) if parse_address(address).is_some() => {
                (K_PRINTER, address.to_ascii_uppercase())
            }
            ("printer", _) => return Some("usage: printer <aa:bb:cc:dd:ee:ff>".into()),
            ("port", [p]) => match p.parse::<u16>() {
                Ok(n) if n != 0 && n != MCP_PORT && n != RAW_PORT => (K_PORT, n.to_string()),
                _ => {
                    return Some(format!(
                        "usage: port <1-65535>  ({MCP_PORT} is the MCP server's, {RAW_PORT} the raw stream's)"
                    ))
                }
            },
            ("port", _) => return Some("usage: port <1-65535>".into()),
            _ => return None,
        };
        Some(match call(Request::Set(key, Some(value))) {
            // The printer's address is read at every job.
            Response::Done(Ok(())) if key == K_PRINTER => "saved".into(),
            Response::Done(Ok(())) => "saved; takes effect after 'reboot'".into(),
            Response::Done(Err(e)) => format!("save failed: {e}"),
            _ => "internal error".into(),
        })
    }

    fn app_config(&self) -> String {
        format!(
            "printer={} port={}",
            printer().as_deref().unwrap_or("(not set)"),
            port()
        )
    }

    fn after_setup(&self) -> &str {
        "Set the printer's Bluetooth address with 'printer <address>'."
    }

    fn status(&self) -> StatusSnapshot {
        let node = crate::node::snapshot();
        StatusSnapshot {
            firmware: env!("CARGO_PKG_VERSION").into(),
            setup_mode: false,
            wifi: critical_section::with(|cs| WIFI_STATE.borrow_ref(cs).clone()),
            node: Some(self.node_state()),
            derp: node.as_ref().map_or("-".into(), |s| s.derp.clone()),
            peers: node.as_ref().map_or("-".into(), |s| s.peers.clone()),
            app: alloc::vec![
                ("Printer".into(), crate::printer::describe()),
                ("Board".into(), "Raspberry Pi Pico 2 W".into()),
            ],
            heap: format!(
                "free {} KB, used {} KB",
                crate::HEAP.free() / 1024,
                crate::HEAP.used() / 1024
            ),
            last_reset: critical_section::with(|cs| LAST_RESET.borrow_ref(cs).clone()),
        }
    }

    fn scan_wifi(&self) -> Result<Vec<ApInfo>, String> {
        match call(Request::Scan) {
            Response::Scan(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn connect_wifi(&self, ssid: &str, password: &str) -> Result<String, String> {
        match call(Request::Connect {
            ssid: ssid.into(),
            password: password.into(),
        }) {
            Response::Address(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn reconnect_wifi(&self) -> Result<String, String> {
        match call(Request::Reconnect) {
            Response::Address(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn config(&self) -> Option<SavedConfig> {
        saved_config()
    }

    fn save_config(&self, cfg: &SavedConfig) -> Result<(), String> {
        match call(Request::Save(cfg.clone())) {
            Response::Done(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn start_node(&self) -> Result<(), String> {
        match call(Request::StartNode) {
            Response::Done(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn node_state(&self) -> NodeState {
        crate::node::snapshot().map_or(NodeState::Off, |s| s.state)
    }

    fn is_registered(&self) -> bool {
        config::values()
            .get(tailnet::node::KEY_REGISTERED)
            .map(String::as_str)
            == Some("1")
    }

    fn factory_reset(&self) -> Result<(), String> {
        match call(Request::FactoryReset) {
            Response::Done(r) => r,
            _ => Err("internal error".into()),
        }
    }

    fn reboot(&self) -> ! {
        // Let the console send what the shell just wrote.
        spin(Duration::from_millis(200));
        crate::panic::reset_chip()
    }
}

/// Core 1's program: the shell, forever.
pub fn run() -> ! {
    let mut console = UsbConsole;
    let platform = PicoPlatform;
    let first_setup = !has_wifi();
    let mut shell = Shell::new(&mut console, &platform);
    shell.run(first_setup, false);
    unreachable!()
}
