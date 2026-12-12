//! The three services on the tailnet:
//!
//! - the line service (`port`, 35930 unless set): one command per line, see
//!   `phomemo_core::command`;
//! - the MCP server (80): JSON-RPC over HTTP POST at `/mcp`, see
//!   `phomemo_core::mcp`;
//! - the raw stream (9100): what a client sends goes to the printer as it
//!   is, for a program that makes the printer's commands itself.
//!
//! Each has a thread of its own and serves one client at a time; the next
//! one waits its turn.

use crate::board::MCP_BODY_MAX;
use crate::printer::Printer;
use log::info;
use phomemo_core::command::{self, Session};
use phomemo_core::mcp;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tailnet::netstack::TcpStream;
use tailnet::node::Node;

/// A client of the line service that says nothing for this long is dropped,
/// so that it does not keep the others out.
const IDLE: Duration = Duration::from_secs(120);
/// The same for a raw stream, which holds the printer.
const RAW_IDLE: Duration = Duration::from_secs(15);
/// A line of the line service at most: a text of 4000 characters of three
/// bytes, and the command.
const LINE_MAX: usize = 12 * 1024 + 16;

/// Why a read ended without data.
enum End {
    Closed,
    Idle,
}

/// Reads what has arrived, waiting up to `idle` for the first byte.
fn read(conn: &TcpStream, buf: &mut [u8], idle: Duration) -> Result<usize, End> {
    let start = Instant::now();
    loop {
        match conn.read(buf, Duration::from_millis(500)) {
            Ok(0) => return Err(End::Closed),
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == ErrorKind::TimedOut => {
                if start.elapsed() > idle {
                    return Err(End::Idle);
                }
            }
            Err(_) => return Err(End::Closed),
        }
    }
}

pub fn run_lines(node: Node, printer: Arc<Printer>, port: u16) {
    let listener = node.listen(port);
    info!("service: lines on tailnet port {port}");
    loop {
        if let Some(conn) = listener.accept(Duration::from_secs(1)) {
            serve_lines(&conn, &printer);
            conn.close();
        }
    }
}

fn serve_lines(conn: &TcpStream, printer: &Printer) {
    let mut session = Session::default();
    let mut line = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let Ok(n) = read(conn, &mut buf, IDLE) else {
            return;
        };
        for &b in &buf[..n] {
            if b != b'\n' {
                if line.len() < LINE_MAX {
                    line.push(b);
                }
                continue;
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            let answer = match session.line(&text) {
                command::Step::Answer(a) => a,
                command::Step::Run(c) => command::answer(&printer.run(c)),
                command::Step::Close => return,
            };
            if !answer.is_empty() && conn.write_all(answer.as_bytes()).is_err() {
                return;
            }
        }
    }
}

pub fn run_mcp(node: Node, printer: Arc<Printer>, port: u16) {
    let listener = node.listen(port);
    info!("service: MCP on tailnet port {port}");
    loop {
        if let Some(conn) = listener.accept(Duration::from_secs(1)) {
            let (status, body) = serve_mcp(&conn, &printer);
            let _ = conn.write_all(mcp::http_response(status, &body).as_bytes());
            conn.close();
        }
    }
}

/// Reads one request and makes its answer.
fn serve_mcp(conn: &TcpStream, printer: &Printer) -> (u16, String) {
    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 512];
    let request = loop {
        match mcp::parse_request(&data, MCP_BODY_MAX) {
            Ok(Some(r)) => break r,
            Ok(None) => {}
            Err(status) => return (status, String::new()),
        }
        match read(conn, &mut buf, Duration::from_secs(10)) {
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(_) => return (400, String::new()),
        }
    };
    drop(data);
    match mcp::respond(&request.method, &request.path, &request.body) {
        mcp::Step::Answer(status, body) => (status, body),
        mcp::Step::Run { id, command } => {
            drop(request);
            (200, mcp::tool_result(&id, &printer.run(command)))
        }
    }
}

pub fn run_raw(node: Node, printer: Arc<Printer>, port: u16) {
    let listener = node.listen(port);
    info!("service: raw stream on tailnet port {port}");
    loop {
        if let Some(conn) = listener.accept(Duration::from_secs(1)) {
            serve_raw(&conn, &printer);
            conn.close();
        }
    }
}

fn serve_raw(conn: &TcpStream, printer: &Printer) {
    let mut buf = [0u8; 488];
    // The printer is taken with the first bytes, not with the connection:
    // something that only looks whether the port is open connects to
    // nothing.
    let Ok(mut n) = read(conn, &mut buf, RAW_IDLE) else {
        return;
    };
    let Ok(mut stream) = printer.stream() else {
        return;
    };
    let failure = loop {
        if let Err(e) = stream.write(&buf[..n]) {
            break Some(e);
        }
        match read(conn, &mut buf, RAW_IDLE) {
            Ok(more) => n = more,
            Err(End::Closed) => break None,
            Err(End::Idle) => break Some("the client stopped sending".into()),
        }
    };
    let _ = stream.finish(failure);
}
