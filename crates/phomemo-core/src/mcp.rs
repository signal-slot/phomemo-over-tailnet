//! The printer as an MCP server: JSON-RPC over HTTP POST at `/mcp`,
//! stateless, one request per connection, answered with JSON. The same
//! shape as the servers of eplug-bt-over-tailnet and serial-over-tailnet.
//!
//! Tools: `print_text`, `print_image` (a raw PBM picture in base64), `feed`
//! and `printer_status`.

use crate::command::{Command, FEED_MAX};
use crate::pbm;
use crate::text::{DEFAULT_SIZE, SIZES, TEXT_MAX};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde_json::{json, Value};

const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
pub const HEAD_MAX: usize = 4096;
/// The largest body a board with room takes: a picture of 576 x 600 dots
/// in base64 is 58 KB.
pub const BODY_MAX: usize = 64 * 1024;
/// The same for a board with little RAM: 576 x 150 dots.
pub const BODY_MAX_SMALL: usize = 16 * 1024;

/// One HTTP request.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

/// Reads a request from what has arrived so far: `Ok(None)` while it is
/// incomplete, `Err` with the HTTP status for one that cannot be served
/// (413 for a body of more than `body_max` bytes).
pub fn parse_request(data: &[u8], body_max: usize) -> Result<Option<Request>, u16> {
    let Some(head_end) = data
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
    else {
        return if data.len() > HEAD_MAX {
            Err(413)
        } else {
            Ok(None)
        };
    };
    let head = String::from_utf8_lossy(&data[..head_end]);
    let mut lines = head.split("\r\n");
    let mut request = lines.next().unwrap_or("").split(' ');
    let method = request.next().unwrap_or("").to_string();
    let path = request.next().unwrap_or("").to_string();
    let length = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(Ok(0), |(_, v)| v.trim().parse::<usize>())
        .map_err(|_| 400u16)?;
    if length > body_max {
        return Err(413);
    }
    if data.len() < head_end + length {
        return Ok(None);
    }
    Ok(Some(Request {
        method,
        path,
        body: data[head_end..head_end + length].to_vec(),
    }))
}

/// The whole HTTP answer for `status` and `body`.
pub fn http_response(status: u16, body: &str) -> String {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Payload Too Large",
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// What a request asks for.
#[derive(Debug)]
pub enum Step {
    /// The HTTP status and the body.
    Answer(u16, String),
    /// A tool call: carry `command` out and answer with [`tool_result`].
    Run { id: Value, command: Command },
}

pub fn respond(method: &str, path: &str, body: &[u8]) -> Step {
    let path = path.split('?').next().unwrap_or("");
    if !matches!(path, "/mcp" | "/mcp/") {
        return Step::Answer(404, String::new());
    }
    if method != "POST" {
        return Step::Answer(405, String::new());
    }
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        return Step::Answer(200, error(&Value::Null, -32700, "not JSON").to_string());
    };
    let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
        return Step::Answer(202, String::new()); // a notification
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let reply = match message.get("method").and_then(Value::as_str) {
        Some("initialize") => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| Some(**v) == asked)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            result(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "phomemo", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "A Phomemo M02S, a pocket thermal printer for paper 53 mm \
                        wide (48 mm, 576 dots, are printed). Every call that prints uses paper \
                        and cannot be undone. The printer switches itself off when it is left \
                        alone; a call then fails until someone switches it on.",
                }),
            )
        }
        Some("ping") => result(&id, json!({})),
        Some("tools/list") => result(&id, json!({"tools": tools()})),
        Some("tools/call") => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            match command(name, &args) {
                Ok(command) => return Step::Run { id, command },
                Err(text) => tool_result_value(&id, &Err(text)),
            }
        }
        _ => error(&id, -32601, "method not found"),
    };
    Step::Answer(200, reply.to_string())
}

/// The body that answers a tool call with what came of it.
pub fn tool_result(id: &Value, outcome: &Result<String, String>) -> String {
    tool_result_value(id, outcome).to_string()
}

fn tool_result_value(id: &Value, outcome: &Result<String, String>) -> Value {
    let (text, failed) = match outcome {
        Ok(text) if text.is_empty() => ("done", false),
        Ok(text) => (text.as_str(), false),
        Err(text) => (text.as_str(), true),
    };
    result(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": failed}),
    )
}

fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools() -> Value {
    json!([
        {
            "name": "print_text",
            "description": "Prints a text and feeds it past the cutter. Line feeds in it break \
                lines, and a line that is too long goes on in the next. The font has ASCII, \
                Latin-1 and Japanese (JIS X 0208: kana, kanji of levels 1 and 2); any other \
                character is printed as a filled mark.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": format!("At most {TEXT_MAX} characters.")},
                    "size": {
                        "type": "integer", "minimum": SIZES.start(), "maximum": SIZES.end(),
                        "description": "1: 2 mm high, 48 half-width or 24 full-width characters \
                            to a line. 2 (the default): 4 mm, 24 or 12. 3: 6 mm, 16 or 8. \
                            4: 8 mm, 12 or 6.",
                    },
                },
                "required": ["text"],
            },
            "annotations": {"readOnlyHint": false},
        },
        {
            "name": "print_image",
            "description": "Prints a picture of black and white dots, at most 576 wide \
                (300 dpi), and feeds it past the cutter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pbm": {
                        "type": "string",
                        "description": "A raw portable bitmap (PBM, starting with P4) in base64.",
                    },
                },
                "required": ["pbm"],
            },
            "annotations": {"readOnlyHint": false},
        },
        {
            "name": "feed",
            "description": "Feeds empty paper.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lines": {"type": "integer", "minimum": 1, "maximum": FEED_MAX,
                              "description": "Lines of about 4 mm (default 2)."},
                },
            },
            "annotations": {"readOnlyHint": false},
        },
        {
            "name": "printer_status",
            "description": "Which printer this is, whether it answers now, and what happened \
                to the last job. Prints nothing.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        },
    ])
}

fn command(name: &str, args: &Value) -> Result<Command, String> {
    // A whole number in `range`, or `default` when the argument is absent.
    let number = |key: &str, range: core::ops::RangeInclusive<u8>, default: u8| match args.get(key)
    {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| range.contains(n))
            .ok_or_else(|| format!("{key} is {} to {}", range.start(), range.end())),
    };
    match name {
        "print_text" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or("the argument text is missing")?;
            if text.trim().is_empty() {
                return Err("the text is empty".into());
            }
            if text.chars().count() > TEXT_MAX {
                return Err(format!("a text is at most {TEXT_MAX} characters"));
            }
            Ok(Command::Print {
                text: text.replace("\r\n", "\n"),
                size: number("size", SIZES, DEFAULT_SIZE)?,
            })
        }
        "print_image" => {
            let pbm = args
                .get("pbm")
                .and_then(Value::as_str)
                .ok_or("the argument pbm is missing")?;
            let data = base64(pbm).ok_or("pbm is not base64")?;
            Ok(Command::Image(pbm::parse(&data)?))
        }
        "feed" => Ok(Command::Feed(number("lines", 1..=FEED_MAX, 2)?)),
        "printer_status" => Ok(Command::Status),
        _ => Err(format!("no tool named {name:?}")),
    }
}

/// Decodes standard or URL-safe base64, with or without padding; white
/// space is skipped.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(body: Value) -> Step {
        respond("POST", "/mcp", body.to_string().as_bytes())
    }

    fn answer(step: Step) -> Value {
        match step {
            Step::Answer(200, body) => serde_json::from_str(&body).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn call(name: &str, args: Value) -> Step {
        post(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}))
    }

    #[test]
    fn http() {
        let raw = b"POST /mcp HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_request(&raw[..raw.len() - 1], BODY_MAX), Ok(None));
        let r = parse_request(raw, BODY_MAX).unwrap().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str(), &r.body[..]),
            ("POST", "/mcp", &b"{}"[..])
        );
        assert_eq!(
            parse_request(
                b"POST /mcp HTTP/1.1\r\nContent-Length: 20000\r\n\r\n",
                BODY_MAX_SMALL
            ),
            Err(413)
        );
        assert!(
            http_response(200, "{}").ends_with("Content-Length: 2\r\nConnection: close\r\n\r\n{}")
        );
        assert!(matches!(respond("GET", "/mcp", b""), Step::Answer(405, _)));
        assert!(matches!(
            respond("POST", "/other", b""),
            Step::Answer(404, _)
        ));
    }

    #[test]
    fn handshake_and_list() {
        let v = answer(post(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                   "params": {"protocolVersion": "2025-06-18"}}),
        ));
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        assert!(matches!(
            post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            Step::Answer(202, _)
        ));
        let v = answer(post(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        ));
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["print_text", "print_image", "feed", "printer_status"]
        );
    }

    #[test]
    fn calls() {
        match call("print_text", json!({"text": "こんにちは\r\n2", "size": 3})) {
            Step::Run { id, command } => {
                assert_eq!(id, json!(7));
                assert_eq!(
                    command,
                    Command::Print {
                        text: "こんにちは\n2".into(),
                        size: 3
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            call("feed", json!({})),
            Step::Run {
                command: Command::Feed(2),
                ..
            }
        ));
        assert!(matches!(
            call("printer_status", Value::Null),
            Step::Run {
                command: Command::Status,
                ..
            }
        ));
        // "P4\n8 1\n\xf0"
        match call("print_image", json!({"pbm": "UDQKOCAxCvA="})) {
            Step::Run {
                command: Command::Image(b),
                ..
            } => {
                assert_eq!(b.height(), 1);
                assert!(b.get(3, 0) && !b.get(4, 0));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bad_calls_are_tool_errors() {
        for (name, args) in [
            ("print_text", json!({})),
            ("print_text", json!({"text": " "})),
            ("print_text", json!({"text": "a", "size": 9})),
            ("print_image", json!({"pbm": "!!"})),
            ("print_image", json!({"pbm": "AAAA"})),
            ("feed", json!({"lines": 0})),
            ("cut", json!({})),
        ] {
            let v = answer(call(name, args.clone()));
            assert_eq!(v["result"]["isError"], true, "{name} {args}");
        }
    }

    #[test]
    fn results() {
        let v: Value = serde_json::from_str(&tool_result(&json!(7), &Ok(String::new()))).unwrap();
        assert_eq!(v["result"]["content"][0]["text"], "done");
        assert_eq!(v["result"]["isError"], false);
        let v: Value = serde_json::from_str(&tool_result(&json!(7), &Err("off".into()))).unwrap();
        assert_eq!(v["result"]["isError"], true);
    }
}
