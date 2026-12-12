//! The printer: a connection for each job, the job written to it, and the
//! wait for the printer to say that it printed. One job at a time; the
//! other services' threads wait their turn.

use crate::ble::Connection;
use phomemo_core::command::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// How long the printer is looked for. It advertises several times a
/// second while it is on.
const CONNECT: Duration = Duration::from_secs(15);
/// A pause after each write: the printer took 197 bytes every 20 ms from a
/// PC without losing any; faster was not tried.
const PACE: Duration = Duration::from_millis(15);

/// A Bluetooth address (`11:22:33:44:55:66`) as its six bytes, the last
/// one first, as the host takes it.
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

pub struct Printer {
    /// Reads the address from the settings: it may change while we run.
    address: Box<dyn Fn() -> Option<String> + Send + Sync>,
    turn: Mutex<()>,
    /// What happened to the last job.
    last: Mutex<String>,
}

impl Printer {
    pub fn new(address: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Printer {
            address: Box::new(address),
            turn: Mutex::new(()),
            last: Mutex::new(String::new()),
        }
    }

    /// The `Printer` line of `status` in the shell.
    pub fn describe(&self) -> String {
        let last = self.last.lock().unwrap().clone();
        match (self.address)() {
            None => "not set ('printer <address>')".into(),
            Some(a) if last.is_empty() => format!("{a}, no job yet"),
            Some(a) => format!("{a}, last job: {last}"),
        }
    }

    fn connect(&self) -> Result<Connection, String> {
        let name =
            (self.address)().ok_or("no printer is set: 'printer <address>' in the setup shell")?;
        let address = parse_address(&name).ok_or("the printer's address is not one")?;
        let conn = Connection::open(address, CONNECT)
            .map_err(|e| format!("the printer {name} does not answer ({e}): is it switched on?"))?;
        if conn.has_paper() == Some(false) {
            return Err(
                "the printer has no paper, or its paper is not over the sensor: pull the end \
                 of the paper out of the slot and close the lid"
                    .into(),
            );
        }
        Ok(conn)
    }

    fn record(&self, outcome: &Result<String, String>) {
        let text = match outcome {
            Ok(t) => {
                log::info!("printer: {t}");
                t.clone()
            }
            Err(e) => {
                log::warn!("printer: {e}");
                format!("failed ({e})")
            }
        };
        *self.last.lock().unwrap() = text;
    }

    /// Carries `command` out: `Ok` with what to tell the client.
    pub fn run(&self, command: Command) -> Result<String, String> {
        let _turn = self.turn.lock().unwrap();
        // Paper fed alone ends without the printer's word.
        let feed = matches!(command, Command::Feed(_));
        let Some(mut job) = command.job() else {
            // `Status`: whether the printer answers.
            return self.connect().map(|_| "ready".into());
        };
        let outcome = self.connect().and_then(|conn| {
            let mut sent = 0;
            while let Some(piece) = job.next_piece() {
                conn.write(&piece, PACE)?;
                sent += piece.len();
            }
            if feed {
                // Let the printer take it before the connection closes.
                std::thread::sleep(Duration::from_millis(500));
                return Ok("fed".into());
            }
            Ok(finish(&conn, sent))
        });
        self.record(&outcome);
        outcome
    }

    /// Takes the printer for bytes that go to it as they are.
    pub fn stream(&self) -> Result<Stream<'_>, String> {
        let turn = self.turn.lock().unwrap();
        let conn = self
            .connect()
            .inspect_err(|e| self.record(&Err(e.clone())))?;
        Ok(Stream {
            printer: self,
            _turn: turn,
            conn,
            sent: 0,
        })
    }
}

/// Waits for the printer's `1a 0f 0c`. Printing is slower than sending:
/// about a second for every 10 KB was seen; ten times that, and ten
/// seconds, are waited for.
fn finish(conn: &Connection, sent: usize) -> String {
    let wait = Duration::from_secs(10) + Duration::from_millis(sent as u64);
    if conn.wait_printed(wait) {
        format!("printed ({sent} bytes)")
    } else {
        format!(
            "sent ({sent} bytes); the printer did not say that it printed ({})",
            conn.stats()
        )
    }
}

pub struct Stream<'a> {
    printer: &'a Printer,
    _turn: MutexGuard<'a, ()>,
    conn: Connection,
    sent: usize,
}

impl Stream<'_> {
    pub fn write(&mut self, data: &[u8]) -> Result<(), String> {
        self.conn.write(data, PACE)?;
        self.sent += data.len();
        Ok(())
    }

    /// `failure`: what went wrong on the way, if something did.
    pub fn finish(self, failure: Option<String>) -> Result<String, String> {
        let outcome = match failure {
            None => Ok(finish(&self.conn, self.sent)),
            Some(e) => Err(e),
        };
        self.printer.record(&outcome);
        outcome
    }
}
