//! Writes the stream that prints a text to standard output, as the
//! firmware would send it: `cargo run --example stream -- 2 'text' > job.bin`
//! (`tools/probe.py ADDRESS --file job.bin` sends it from a PC).

use phomemo_core::command::Command;
use std::io::Write;

fn main() {
    let mut args = std::env::args().skip(1);
    let size = args.next().and_then(|s| s.parse().ok()).expect("size 1-4");
    let text = args.next().expect("text").replace("\\n", "\n");
    let mut job = Command::Print { text, size }.job().unwrap();
    let mut out = std::io::stdout().lock();
    while let Some(piece) = job.next_piece() {
        out.write_all(&piece).unwrap();
    }
}
