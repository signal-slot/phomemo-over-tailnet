//! The line protocol of the print service: one command per line, answered
//! with lines of data and then `ok`, or with one line that starts with
//! `error:`.
//!
//! ```text
//! $ echo 'print Hello\nこんにちは' | nc -N phomemo 35930
//! ok
//! ```

use crate::raster::{Bitmap, Job};
use crate::text::{Layout, DEFAULT_SIZE, SIZES, TEXT_MAX};
use alloc::format;
use alloc::string::{String, ToString};

pub const HELP: &str = "\
print TEXT   print TEXT and feed it past the cutter; \\n in it is a line
             break, \\\\ a backslash
size N       the size of what this connection prints after: 1 (2 mm high)
             to 4 (8 mm), 2 unless set
feed [N]     feed N lines of paper (2 unless given, at most 20)
status       the printer and what happened to the last job
help         this text
quit         close the connection
";

/// Paper fed by `feed` at most, in lines.
pub const FEED_MAX: u8 = 20;

/// What the firmware carries out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Print { text: String, size: u8 },
    Image(Bitmap),
    Feed(u8),
    Status,
}

impl Command {
    /// The job that prints it; `None` for `Status`, which prints nothing.
    pub fn job(self) -> Option<Job> {
        match self {
            Command::Print { text, size } => Some(Job::text(Layout::new(&text, size))),
            Command::Image(bitmap) => Some(Job::image(bitmap)),
            Command::Feed(lines) => Some(Job::feed(lines)),
            Command::Status => None,
        }
    }
}

/// What a line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Send this as it is.
    Answer(String),
    /// Carry this out and send [`answer`] of the outcome.
    Run(Command),
    Close,
}

/// A client's connection: it remembers the size.
pub struct Session {
    size: u8,
}

impl Default for Session {
    fn default() -> Self {
        Session { size: DEFAULT_SIZE }
    }
}

impl Session {
    pub fn line(&mut self, line: &str) -> Step {
        let line = line.trim_end_matches('\r');
        let (verb, rest) = match line.trim_start().split_once(' ') {
            Some((v, r)) => (v, r),
            None => (line.trim(), ""),
        };
        let usage = |text: &str| Step::Answer(format!("error: {text}\n"));
        match verb {
            "" => Step::Answer(String::new()),
            "print" => match unescape(rest) {
                Ok(text) if text.trim().is_empty() => usage("usage: print TEXT"),
                Ok(text) if text.chars().count() > TEXT_MAX => {
                    usage(&format!("a text is at most {TEXT_MAX} characters"))
                }
                Ok(text) => Step::Run(Command::Print {
                    text,
                    size: self.size,
                }),
                Err(e) => usage(&e),
            },
            "size" => match rest.trim().parse::<u8>() {
                Ok(n) if SIZES.contains(&n) => {
                    self.size = n;
                    Step::Answer("ok\n".into())
                }
                _ => usage("usage: size 1-4"),
            },
            "feed" => match rest.trim() {
                "" => Step::Run(Command::Feed(2)),
                n => match n.parse::<u8>() {
                    Ok(n) if (1..=FEED_MAX).contains(&n) => Step::Run(Command::Feed(n)),
                    _ => usage(&format!("usage: feed [1-{FEED_MAX}]")),
                },
            },
            "status" => Step::Run(Command::Status),
            "help" => Step::Answer(format!("{HELP}ok\n")),
            "quit" | "exit" => Step::Close,
            other => usage(&format!("unknown command {other:?}; try help")),
        }
    }
}

/// The answer to a command that was run: its lines and `ok`, or the error.
pub fn answer(outcome: &Result<String, String>) -> String {
    match outcome {
        Ok(text) if text.is_empty() => "ok\n".into(),
        Ok(text) => format!("{}\nok\n", text.trim_end()),
        Err(e) => format!("error: {}\n", e.replace('\n', " ")),
    }
}

/// `\n` to a line feed, `\\` to a backslash.
fn unescape(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => return Err(format!("\\{other} means nothing: \\n or \\\\")),
            None => return Err("a backslash at the end: \\n or \\\\".to_string()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_keeps_the_text() {
        let mut s = Session::default();
        assert_eq!(
            s.line("print  two  spaces\\nline 2 \\\\ end\r"),
            Step::Run(Command::Print {
                text: " two  spaces\nline 2 \\ end".into(),
                size: 2
            })
        );
        assert_eq!(s.line("size 3"), Step::Answer("ok\n".into()));
        assert_eq!(
            s.line("print 日本語"),
            Step::Run(Command::Print {
                text: "日本語".into(),
                size: 3
            })
        );
    }

    #[test]
    fn refusals() {
        let mut s = Session::default();
        for line in [
            "print",
            "print   ",
            "print a\\x",
            "print a\\",
            "size 5",
            "size",
            "feed 0",
            "feed 21",
            "cut",
        ] {
            match s.line(line) {
                Step::Answer(a) => assert!(a.starts_with("error: "), "{line}: {a}"),
                other => panic!("{line}: {other:?}"),
            }
        }
        let long = format!("print {}", "a".repeat(TEXT_MAX + 1));
        assert!(matches!(s.line(&long), Step::Answer(a) if a.starts_with("error: ")));
    }

    #[test]
    fn the_rest() {
        let mut s = Session::default();
        assert_eq!(s.line("feed"), Step::Run(Command::Feed(2)));
        assert_eq!(s.line("feed 5"), Step::Run(Command::Feed(5)));
        assert_eq!(s.line("status"), Step::Run(Command::Status));
        assert_eq!(s.line(""), Step::Answer(String::new()));
        assert_eq!(s.line("quit"), Step::Close);
        assert!(matches!(s.line("help"), Step::Answer(a) if a.ends_with("ok\n")));
    }

    #[test]
    fn answers() {
        assert_eq!(answer(&Ok(String::new())), "ok\n");
        assert_eq!(answer(&Ok("M02S ready\n".into())), "M02S ready\nok\n");
        assert_eq!(answer(&Err("no\nprinter".into())), "error: no printer\n");
    }

    #[test]
    fn jobs() {
        assert!(Command::Status.job().is_none());
        let mut job = Command::Print {
            text: "a\nb".into(),
            size: 1,
        }
        .job()
        .unwrap();
        let mut pieces = 0;
        while job.next_piece().is_some() {
            pieces += 1;
        }
        assert_eq!(pieces, 4); // the start, two lines, the feed
    }
}
