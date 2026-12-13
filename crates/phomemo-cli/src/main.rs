//! `phomemo`: the PC's side of phomemo-over-tailnet.
//!
//! - `print` and `label` draw a picture and send it through the firmware's
//!   raw stream (TCP 9100).
//! - `probe` talks to the printer itself over Bluetooth, without the
//!   firmware (Linux).
//! - `mkfont` makes the font the firmware carries.

mod draw;
mod mkfont;
mod net;
#[cfg(target_os = "linux")]
mod probe;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Duration;

/// Where Gentoo puts Noto's fonts; `--font` and `--emoji-font` name others.
const TEXT_FONT: &str = "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc";
const EMOJI_FONT: &str = "/usr/share/fonts/noto-emoji/NotoEmoji-Bold.ttf";

#[derive(Parser)]
#[command(name = "phomemo", version, about = "Prints on a Phomemo M02S")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print a picture, or a text drawn here, through the firmware
    Print {
        /// The firmware's name on the tailnet
        host: String,
        /// A picture (PNG, JPEG, GIF, BMP); scaled to the paper's 576 dots
        picture: Option<PathBuf>,
        /// A text instead of a picture; `\n` in it is a line break
        #[arg(long)]
        text: Option<String>,
        /// The font of the text (TTF, OTF, TTC); the firmware's own
        /// 24-dot font unless given
        #[arg(long)]
        font: Option<PathBuf>,
        /// The text's height in dots with `--font`
        #[arg(long, default_value_t = 40.0)]
        px: f32,
        /// The text's size without `--font`, as the firmware's: 1 to 4
        #[arg(long, default_value_t = 2)]
        size: u8,
        /// Write the picture as it would be printed here (PNG) and print nothing
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 9100)]
        port: u16,
    },
    /// Print labels with an emoji in front, one for each name
    Label {
        host: String,
        emoji: String,
        #[arg(required = true)]
        names: Vec<String>,
        /// Write the first label here (PNG) and print nothing
        #[arg(long)]
        out: Option<PathBuf>,
        /// Seconds left for the cut after each label
        #[arg(long, default_value_t = 12.0)]
        pause: f32,
        /// A monochrome emoji font
        #[arg(long, default_value = EMOJI_FONT)]
        emoji_font: PathBuf,
        #[arg(long, default_value = TEXT_FONT)]
        font: PathBuf,
        #[arg(long, default_value_t = 9100)]
        port: u16,
        /// The line service, asked whether the printer is ready
        #[arg(long, default_value_t = 35930)]
        line_port: u16,
    },
    /// Talk to the printer over Bluetooth from this PC: list its GATT,
    /// print a test pattern or send a file
    #[cfg(target_os = "linux")]
    Probe {
        /// The printer's address, `11:22:33:44:55:66`
        address: String,
        /// The address is a random one
        #[arg(long)]
        random: bool,
        /// Print a test pattern
        #[arg(long)]
        print: bool,
        /// A line of text under the pattern, in the firmware's font
        #[arg(long, default_value = "")]
        text: String,
        /// Send this file as it is instead of the pattern
        #[arg(long)]
        file: Option<PathBuf>,
        /// Bytes in one write (the MTU less 3 unless given)
        #[arg(long)]
        chunk: Option<usize>,
        /// Seconds between writes
        #[arg(long, default_value_t = 0.02)]
        gap: f32,
        /// Seconds listened after the last write
        #[arg(long, default_value_t = 8.0)]
        listen: f32,
    },
    /// Make `font24.bin` from X11's bitmap fonts
    Mkfont {
        /// `jiskan24.bdf` (font-jis-misc): JIS X 0208, 24 x 24 dots
        kanji: PathBuf,
        /// `12x24.bdf` (font-sony-misc): ISO 8859-1, 12 x 24 dots
        latin: PathBuf,
        /// `12x24rk.bdf` (font-sony-misc): its half-width katakana are taken
        kana: PathBuf,
        out: PathBuf,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse().command) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(command: Cmd) -> Result<(), String> {
    match command {
        Cmd::Print {
            host,
            picture,
            text,
            font,
            px,
            size,
            out,
            port,
        } => {
            let bitmap = match (picture, text) {
                (Some(path), None) => draw::picture(&path)?,
                (None, Some(text)) => {
                    let text = text.replace("\\n", "\n");
                    match font {
                        Some(font) => draw::text(&text, &font, px)?,
                        None => draw::builtin_text(&text, size),
                    }
                }
                _ => return Err("give a picture or --text".into()),
            };
            if let Some(out) = out {
                return draw::save(&bitmap, &out);
            }
            let sent = net::send(&host, port, &draw::stream(bitmap))?;
            println!("sent {sent} bytes");
            Ok(())
        }
        Cmd::Label {
            host,
            emoji,
            names,
            out,
            pause,
            emoji_font,
            font,
            port,
            line_port,
        } => {
            let fonts = draw::LabelFonts::load(&emoji_font, &font)?;
            if let Some(out) = out {
                return draw::save(&fonts.label(&emoji, &names[0]), &out);
            }
            for name in &names {
                let said = net::status(&host, line_port)?;
                if said != "ready" {
                    return Err(format!("{name}: not printed; the printer says: {said}"));
                }
                let sent = net::send(&host, port, &draw::stream(fonts.label(&emoji, name)))?;
                println!("{name}: sent {sent} bytes");
                std::thread::sleep(Duration::from_secs_f32(pause));
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Cmd::Probe {
            address,
            random,
            print,
            text,
            file,
            chunk,
            gap,
            listen,
        } => probe::run(probe::Options {
            address,
            random,
            print,
            text,
            file,
            chunk,
            gap: Duration::from_secs_f32(gap),
            listen: Duration::from_secs_f32(listen),
        }),
        Cmd::Mkfont {
            kanji,
            latin,
            kana,
            out,
        } => mkfont::run(&kanji, &latin, &kana, &out),
    }
}
