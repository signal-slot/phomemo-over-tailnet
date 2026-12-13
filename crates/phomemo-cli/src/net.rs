//! The firmware's services, from a PC.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let mut last = format!("{host}: no address");
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("{host}: {e}"))?;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(s) => {
                s.set_read_timeout(Some(TIMEOUT)).ok();
                s.set_write_timeout(Some(TIMEOUT)).ok();
                return Ok(s);
            }
            Err(e) => last = format!("{host}:{port}: {e}"),
        }
    }
    Err(last)
}

/// Sends `data` to the raw stream: it goes to the printer as it is. The
/// firmware answers nothing there.
pub fn send(host: &str, port: u16, data: &[u8]) -> Result<usize, String> {
    let mut s = connect(host, port)?;
    s.write_all(data)
        .map_err(|e| format!("{host}:{port}: {e}"))?;
    Ok(data.len())
}

/// The first line the line service answers to `status`: `ready`, or an
/// error that says why not.
pub fn status(host: &str, port: u16) -> Result<String, String> {
    let mut s = connect(host, port)?;
    s.write_all(b"status\n")
        .map_err(|e| format!("{host}:{port}: {e}"))?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .map_err(|e| format!("{host}:{port}: {e}"))?;
    Ok(match line.trim_end() {
        "" => "no answer".into(),
        said => said.into(),
    })
}
