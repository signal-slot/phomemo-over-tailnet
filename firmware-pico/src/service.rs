//! The three services on the tailnet:
//!
//! - the line service (`port`, 35930 unless set): one command per line, see
//!   `phomemo_core::command`;
//! - the MCP server (80): JSON-RPC over HTTP POST at `/mcp`, see
//!   `phomemo_core::mcp`;
//! - the raw stream (9100): what a client sends goes to the printer as it
//!   is, for a program that makes the printer's commands itself.
//!
//! Each serves one client at a time; the next one waits its turn.

use crate::net::{self, Conn, End};
use crate::printer;
use alloc::string::String;
use alloc::vec::Vec;
use embassy_time::Duration;
use log::info;
use phomemo_core::command::{self, Session};
use phomemo_core::mcp;

/// A client of the line service that says nothing for this long is dropped,
/// so that it does not keep the others out.
const IDLE: Duration = Duration::from_secs(120);
/// The same for a raw stream, which holds the printer.
const RAW_IDLE: Duration = Duration::from_secs(15);
/// A line of the line service at most: a text of 4000 characters of three
/// bytes, and the command.
const LINE_MAX: usize = 12 * 1024 + 16;

#[embassy_executor::task]
pub async fn line_task(port: u16) -> ! {
    let listener = net::listen(port).await;
    info!("service: lines on tailnet port {port}");
    loop {
        let conn = net::accept(listener).await;
        serve_lines(&conn).await;
        conn.close().await;
    }
}

async fn serve_lines(conn: &Conn) {
    let mut session = Session::default();
    let mut line: Vec<u8> = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let Ok(n) = conn.read(&mut buf, IDLE).await else {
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
                command::Step::Run(c) => command::answer(&printer::run(c).await),
                command::Step::Close => return,
            };
            if !answer.is_empty() && !conn.write_all(answer.as_bytes()).await {
                return;
            }
        }
    }
}

#[embassy_executor::task]
pub async fn mcp_task(port: u16) -> ! {
    let listener = net::listen(port).await;
    info!("service: MCP on tailnet port {port}");
    loop {
        let conn = net::accept(listener).await;
        let (status, body) = serve_mcp(&conn).await;
        let _ = conn
            .write_all(mcp::http_response(status, &body).as_bytes())
            .await;
        conn.close().await;
    }
}

/// Reads one request and makes its answer.
async fn serve_mcp(conn: &Conn) -> (u16, String) {
    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 512];
    let request = loop {
        match mcp::parse_request(&data, mcp::BODY_MAX) {
            Ok(Some(r)) => break r,
            Ok(None) => {}
            Err(status) => return (status, String::new()),
        }
        match conn.read(&mut buf, Duration::from_secs(10)).await {
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(_) => return (400, String::new()),
        }
    };
    drop(data);
    match mcp::respond(&request.method, &request.path, &request.body) {
        mcp::Step::Answer(status, body) => (status, body),
        mcp::Step::Run { id, command } => {
            drop(request);
            (200, mcp::tool_result(&id, &printer::run(command).await))
        }
    }
}

#[embassy_executor::task]
pub async fn raw_task(port: u16) -> ! {
    let listener = net::listen(port).await;
    info!("service: raw stream on tailnet port {port}");
    loop {
        let conn = net::accept(listener).await;
        let mut buf = [0u8; 512];
        // The printer is taken with the first bytes, not with the
        // connection: something that only looks whether the port is open
        // connects to nothing.
        if let Ok(n) = conn.read(&mut buf, RAW_IDLE).await {
            let stream = printer::stream().await;
            stream.write(&buf[..n]).await;
            let mut total = n;
            loop {
                match conn.read(&mut buf, RAW_IDLE).await {
                    Ok(n) => {
                        stream.write(&buf[..n]).await;
                        total += n;
                    }
                    Err(End::Closed) => break,
                    Err(End::Idle) => {
                        info!("service: raw client idle, dropped");
                        break;
                    }
                }
            }
            match stream.finish().await {
                Ok(_) => info!("service: raw stream of {total} bytes printed"),
                Err(e) => info!("service: raw stream of {total} bytes: {e}"),
            }
        }
        conn.close().await;
    }
}
