//! The printer: a Bluetooth LE central (trouble-host over the CYW43439's
//! HCI) that connects to it for each job, writes the job to characteristic
//! 0xff02 and waits for the printer to say that it printed.
//!
//! The services hand a job over with [`run`] or [`stream`]; one is carried
//! out at a time, the others wait their turn.

use crate::shell;
use alloc::format;
use alloc::string::String;
use bt_hci::controller::ExternalController;
use bt_hci::param::{AddrKind, BdAddr};
use core::cell::RefCell;
use cyw43::bluetooth::BtDriver;
use embassy_futures::join::join;
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::pipe::Pipe;
use embassy_sync::signal::Signal;
use embassy_time::{with_timeout, Duration, Timer};
use log::{info, warn};
use phomemo_core::command::Command;
use phomemo_core::{Job, NOTIFY, PRINTED, SERVICE, WRITE};
use trouble_host::prelude::*;

type Controller = ExternalController<BtDriver<'static>, 10>;
type Pool = DefaultPacketPool;

/// How long the printer is looked for. It advertises several times a
/// second while it is on.
const CONNECT: Duration = Duration::from_secs(15);
/// A pause after each write: the printer took 197 bytes every 20 ms from a
/// PC without losing any; faster was not tried.
const PACE: Duration = Duration::from_millis(15);

enum Work {
    Command(Command),
    /// What arrives in [`STREAM`], until [`STREAM_END`].
    Stream,
}

static TURN: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());
static WORK: Channel<CriticalSectionRawMutex, Work, 1> = Channel::new();
static DONE: Channel<CriticalSectionRawMutex, Result<String, String>, 1> = Channel::new();
static STREAM: Pipe<CriticalSectionRawMutex, 2048> = Pipe::new();
static STREAM_END: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// What happened to the last job, for `status` in the shell (core 1).
static LAST: critical_section::Mutex<RefCell<String>> =
    critical_section::Mutex::new(RefCell::new(String::new()));

/// Carries `command` out: `Ok` with what to tell the client.
pub async fn run(command: Command) -> Result<String, String> {
    let _turn = TURN.lock().await;
    WORK.send(Work::Command(command)).await;
    DONE.receive().await
}

/// Takes the printer for bytes that go to it as they are.
pub async fn stream() -> Stream {
    let turn = TURN.lock().await;
    STREAM_END.reset();
    WORK.send(Work::Stream).await;
    Stream(turn)
}

pub struct Stream(#[allow(dead_code)] MutexGuard<'static, CriticalSectionRawMutex, ()>);

impl Stream {
    /// Waits while the printer is slower than the client. When the printer
    /// cannot be reached the bytes are dropped; [`Stream::finish`] says so.
    pub async fn write(&self, data: &[u8]) {
        STREAM.write_all(data).await;
    }

    pub async fn finish(self) -> Result<String, String> {
        STREAM_END.signal(());
        DONE.receive().await
    }
}

/// The `Printer` line of `status` in the shell.
pub fn describe() -> String {
    let last = critical_section::with(|cs| LAST.borrow_ref(cs).clone());
    match shell::printer() {
        None => "not set ('printer <address>')".into(),
        Some(a) if last.is_empty() => format!("{a}, no job yet"),
        Some(a) => format!("{a}, last job: {last}"),
    }
}

fn error<E: core::fmt::Debug>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e:?}")
}

#[embassy_executor::task]
pub async fn task(bt: BtDriver<'static>) -> ! {
    let controller: Controller = ExternalController::new(bt);
    // A static random address, new at every start: nothing is bonded.
    let mut address = [0u8; 6];
    let _ = getrandom::getrandom(&mut address);
    address[5] |= 0xc0;
    let mut resources: HostResources<Pool, 1, 2> = HostResources::new();
    let stack =
        trouble_host::new(controller, &mut resources).set_random_address(Address::random(address));
    let Host {
        mut central,
        mut runner,
        ..
    } = stack.build();
    let host = async {
        loop {
            if let Err(e) = runner.run().await {
                warn!("printer: Bluetooth host stopped: {e:?}");
            }
            Timer::after(Duration::from_secs(1)).await;
        }
    };
    let jobs = async {
        loop {
            let mut source = match WORK.receive().await {
                Work::Command(Command::Status) => Source::Probe,
                Work::Command(c) => Source::Job(c.job().expect("a command that prints")),
                Work::Stream => Source::Stream { ended: false },
            };
            let outcome = session(&stack, &mut central, &mut source).await;
            if let Source::Stream { ended: false } = source {
                // The client goes on sending: take it until it is done.
                let mut buf = [0u8; 256];
                while let Either::First(_) = select(STREAM.read(&mut buf), STREAM_END.wait()).await
                {
                }
                STREAM.clear();
            }
            match &outcome {
                Ok(text) => info!("printer: {text}"),
                Err(e) => warn!("printer: {e}"),
            }
            if !matches!(source, Source::Probe) {
                let text = match &outcome {
                    Ok(t) => t.clone(),
                    Err(e) => format!("failed ({e})"),
                };
                critical_section::with(|cs| *LAST.borrow_ref_mut(cs) = text);
            }
            DONE.send(outcome).await;
        }
    };
    join(host, jobs).await;
    unreachable!()
}

enum Source {
    Job(Job),
    Stream {
        /// The client has sent all it had, and all of it was taken.
        ended: bool,
    },
    /// Nothing to print: whether the printer answers.
    Probe,
}

/// One connection to the printer, for one job.
async fn session<'a>(
    stack: &'a Stack<'a, Controller, Pool>,
    central: &mut Central<'a, Controller, Pool>,
    source: &mut Source,
) -> Result<String, String> {
    let name =
        shell::printer().ok_or("no printer is set: 'printer <address>' in the setup shell")?;
    let address =
        BdAddr::new(shell::parse_address(&name).ok_or("the printer's address is not one")?);
    let config = ConnectConfig {
        connect_params: Default::default(),
        scan_config: ScanConfig {
            filter_accept_list: &[(AddrKind::PUBLIC, &address)],
            // Half of the time: the radio is also the Wi-Fi's.
            interval: Duration::from_millis(100),
            window: Duration::from_millis(50),
            ..Default::default()
        },
    };
    let conn = with_timeout(CONNECT, central.connect(&config))
        .await
        .map_err(|_| format!("the printer {name} does not answer: is it switched on?"))?
        .map_err(error("connecting"))?;
    let outcome = async {
        let client = GattClient::<Controller, Pool, 4>::new(stack, &conn)
            .await
            .map_err(error("GATT"))?;
        match select(client.task(), talk(&client, &conn, source)).await {
            Either::First(r) => Err(format!("the connection ended: {r:?}")),
            Either::Second(r) => r,
        }
    }
    .await;
    conn.disconnect();
    // Until the printer is free again for the next job.
    let _ = with_timeout(Duration::from_secs(2), async {
        while conn.is_connected() {
            Timer::after(Duration::from_millis(20)).await;
        }
    })
    .await;
    outcome
}

async fn talk(
    client: &GattClient<'_, Controller, Pool, 4>,
    conn: &Connection<'_, Pool>,
    source: &mut Source,
) -> Result<String, String> {
    let services = client
        .services_by_uuid(&Uuid::new_short(SERVICE))
        .await
        .map_err(error("services"))?;
    let service = services
        .first()
        .ok_or("this is not a Phomemo printer: it has no service ff00")?;
    let tx: Characteristic<[u8]> = client
        .characteristic_by_uuid(service, &Uuid::new_short(WRITE))
        .await
        .map_err(error("characteristic ff02"))?;
    if let Source::Probe = source {
        return Ok("ready".into());
    }
    let rx: Characteristic<[u8]> = client
        .characteristic_by_uuid(service, &Uuid::new_short(NOTIFY))
        .await
        .map_err(error("characteristic ff03"))?;
    let mut notified = client
        .subscribe(&rx, false)
        .await
        .map_err(error("notifications"))?;

    let chunk = (conn.att_mtu() as usize).saturating_sub(3).clamp(20, 244);
    let mut sent = 0usize;
    let mut send = async |data: &[u8]| -> Result<(), String> {
        for part in data.chunks(chunk) {
            client
                .write_characteristic_without_response(&tx, part)
                .await
                .map_err(error("writing"))?;
            sent += part.len();
            Timer::after(PACE).await;
        }
        Ok(())
    };
    match source {
        Source::Job(job) => {
            while let Some(piece) = job.next_piece() {
                send(&piece).await?;
            }
        }
        Source::Stream { ended } => {
            let mut buf = [0u8; 488];
            loop {
                match select(STREAM.read(&mut buf), STREAM_END.wait()).await {
                    Either::First(n) => send(&buf[..n]).await?,
                    Either::Second(()) => {
                        // What was written before the end was signalled.
                        while let Ok(n) = STREAM.try_read(&mut buf) {
                            send(&buf[..n]).await?;
                        }
                        *ended = true;
                        break;
                    }
                }
            }
        }
        Source::Probe => {}
    }

    // The printer says `1a 0f 0c` when it has printed. Printing is slower
    // than sending: about a second for every 10 KB was seen; ten times
    // that, and ten seconds, are waited for.
    let wait = Duration::from_secs(10) + Duration::from_millis(sent as u64);
    let printed = with_timeout(wait, async {
        while notified.next().await.as_ref() != PRINTED {}
    })
    .await;
    Ok(match printed {
        Ok(()) => format!("printed ({sent} bytes)"),
        Err(_) => format!("sent ({sent} bytes); the printer did not say that it printed"),
    })
}
