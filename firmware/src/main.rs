//! phomemo-over-tailnet firmware: an ESP32-S3 that joins a tailnet by itself
//! and prints on a Phomemo M02S over Bluetooth LE.
//!
//! Wi-Fi, the Tailscale node, the setup shell and the boot flow are
//! tailnet-rs's (`tailnet::esp`); this firmware adds Bluetooth (`ble`), the
//! printer (`printer`) and its three services on the tailnet (`service`).
//!
//! - Setup mode (the button held, or Wi-Fi or the Tailscale login missing):
//!   the USB port runs the setup shell.
//! - Normal mode: the node, Bluetooth and the services. The shell stays on
//!   the USB port, quiet until a key is pressed.

mod ble;
mod board;
mod printer;
mod service;

use anyhow::{Context, Result};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use log::{info, warn};
use printer::Printer;
use std::sync::{Arc, OnceLock};
use tailnet::esp::nvs_store::{self, NvsStore};
use tailnet::esp::{boot, button, console, flash_mode, wifi, App, EspPlatform};

const PRODUCT: &str = "phomemo-over-tailnet";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The tailnet port of the line service (`service::run_lines`) when `port`
/// in the shell has not set another.
const DEFAULT_PORT: u16 = 35930;
/// The tailnet ports of the MCP server and of the raw stream.
const MCP_PORT: u16 = 80;
const RAW_PORT: u16 = 9100;
/// Where `port` and `printer` are kept in the store.
const K_PORT: &str = "tcp_port";
const K_PRINTER: &str = "printer";

/// This firmware's part of the setup shell.
struct Phomemo {
    /// The printer, set once Bluetooth is up (normal mode).
    printer: OnceLock<Arc<Printer>>,
}

fn port(store: &NvsStore) -> u16 {
    nvs_store::get_parsed(store, K_PORT).unwrap_or(DEFAULT_PORT)
}

fn printer_address(store: &NvsStore) -> Option<String> {
    nvs_store::get_parsed(store, K_PRINTER)
}

impl App for Phomemo {
    fn product(&self) -> &str {
        PRODUCT
    }

    fn version(&self) -> &str {
        VERSION
    }

    fn default_hostname(&self) -> &str {
        "phomemo"
    }

    fn status(&self, platform: &EspPlatform<Self>) -> Vec<(String, String)> {
        let printer = match self.printer.get() {
            Some(p) => p.describe(),
            None => match printer_address(&platform.store) {
                Some(a) => format!("{a} (Bluetooth not started)"),
                None => "not set ('printer <address>')".into(),
            },
        };
        vec![
            ("Printer".into(), printer),
            ("Board".into(), board::describe().into()),
        ]
    }

    fn help(&self) -> &[&str] {
        &[
            "printer <address>  Bluetooth address of the printer (aa:bb:cc:dd:ee:ff)",
            "port <n>           TCP port of the line service (default 35930)",
        ]
    }

    fn command(&self, platform: &EspPlatform<Self>, verb: &str, args: &[&str]) -> Option<String> {
        let (key, value, done) = match (verb, args) {
            ("printer", [a]) if printer::parse_address(a).is_some() => {
                (K_PRINTER, a.to_ascii_uppercase(), "saved")
            }
            ("printer", _) => return Some("usage: printer <aa:bb:cc:dd:ee:ff>".into()),
            ("port", [p]) => match p.parse::<u16>() {
                Ok(n) if n != 0 && n != MCP_PORT && n != RAW_PORT => {
                    (K_PORT, n.to_string(), "saved; takes effect after 'reboot'")
                }
                _ => {
                    return Some(format!(
                        "usage: port <1-65535>  (default {DEFAULT_PORT}; {MCP_PORT} is the MCP \
                         server's, {RAW_PORT} the raw stream's)"
                    ))
                }
            },
            ("port", _) => return Some("usage: port <1-65535>".into()),
            _ => return None,
        };
        Some(
            match nvs_store::set_or_remove(platform.store.as_ref(), key, Some(&value)) {
                Ok(()) => done.into(),
                Err(e) => format!("save failed: {e}"),
            },
        )
    }

    fn config(&self, platform: &EspPlatform<Self>) -> String {
        format!(
            "printer={} port={}",
            printer_address(&platform.store)
                .as_deref()
                .unwrap_or("(not set)"),
            port(&platform.store)
        )
    }
}

fn main() -> Result<()> {
    boot::init(PRODUCT, VERSION);

    let peripherals = Peripherals::take()?;
    let sysloop = EspSystemEventLoop::take()?;
    flash_mode::match_bootloader();
    let nvs_part = EspDefaultNvsPartition::take()?;
    let store = Arc::new(NvsStore::open(nvs_part.clone(), "phomemo")?);

    // The button: BOOT (GPIO0), or the ATOMS3's own under its face (GPIO41).
    #[cfg(not(feature = "board-atoms3"))]
    let boot_pin = peripherals.pins.gpio0;
    #[cfg(feature = "board-atoms3")]
    let boot_pin = peripherals.pins.gpio41;
    let mut boot_button = button::Button::new(boot_pin)?;

    let config = nvs_store::load_config(store.as_ref());
    let setup_mode = boot::setup_mode(&store, &config, boot_button.held_at_boot());

    let wifi = wifi::WifiManager::new(
        peripherals.modem,
        sysloop.clone(),
        nvs_part,
        board::WIFI_MAX_TX_QDBM,
    )
    .context("wifi")?;
    let _sntp = esp_idf_svc::sntp::EspSntp::new_default().ok();

    let (usb_dm, usb_dp) = (peripherals.pins.gpio19, peripherals.pins.gpio20);
    let cdc = console::UsbSerialConsole::install(peripherals.usb_serial, usb_dm, usb_dp);

    let platform = Arc::new(EspPlatform::new(
        store.clone(),
        wifi,
        setup_mode,
        Phomemo {
            printer: OnceLock::new(),
        },
    ));
    boot::start_network(&platform, &config)?;

    if !setup_mode {
        // Bluetooth after the Wi-Fi driver, which the two share the radio with.
        match ble::start() {
            Ok(()) => {
                let printer = Arc::new(Printer::new({
                    let store = store.clone();
                    move || printer_address(&store)
                }));
                let _ = platform.app.printer.set(printer.clone());
                let node = platform.node().expect("node started in normal mode");
                let port = port(&store);
                type Service = fn(tailnet::node::Node, Arc<Printer>, u16);
                // (name, stack with PSRAM, stack without, port, service)
                let services: [(&str, usize, usize, u16, Service); 3] = [
                    ("print-lines", 12 * 1024, 8 * 1024, port, service::run_lines),
                    (
                        "print-mcp",
                        16 * 1024,
                        12 * 1024,
                        MCP_PORT,
                        service::run_mcp,
                    ),
                    ("print-raw", 8 * 1024, 6 * 1024, RAW_PORT, service::run_raw),
                ];
                for (name, normal, small, port, run) in services {
                    let (node, printer) = (node.clone(), printer.clone());
                    tailnet::esp::spawn_thread(
                        name,
                        tailnet::esp::small_ram(normal, small),
                        false,
                        Box::new(move || run(node, printer, port)),
                    )
                    .with_context(|| format!("service {name}"))?;
                }
            }
            Err(e) => warn!("printer: Bluetooth not started: {e}"),
        }
    }

    match cdc {
        Ok(cdc) => boot::spawn_usb_shell(&platform, cdc)?,
        Err(e) => warn!("USB serial console unavailable: {e:#}"),
    }
    if setup_mode {
        info!("setup: open the USB serial port to configure");
    }
    boot::supervise(platform, (!setup_mode).then_some(boot_button))
}
