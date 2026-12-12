//! What a Phomemo M02S is sent over Bluetooth LE, and the commands of the
//! print service that the firmware offers on the tailnet.
//!
//! The printer (checked against a real one on 2026-12-12):
//!
//! - It advertises the name `M02S` and the service 0xaf30, and takes a
//!   connection without pairing.
//! - Service 0xff00: 0xff02 is written to (with or without response),
//!   0xff03 notifies, 0xff01 reads as nothing. It grants an MTU of 200.
//! - What is written is a stream of ESC/POS-like commands ([`raster`]); a
//!   line is 576 dots (48 mm at 300 dpi), the first bit of a row is its
//!   left dot, and a set bit is black.
//! - It notifies `01 01` while it takes data, and `1a 0f 0c` when a job
//!   has been printed.
//!
//! [`Job`] turns text ([`text`], with the font in [`font`]) or a picture
//! ([`pbm`]) into that stream piece by piece, so that a long text is never
//! held as a whole bitmap. [`command`] is the line protocol and [`mcp`] the
//! MCP server; both end in a [`command::Command`] for the firmware to carry
//! out.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod command;
pub mod font;
pub mod mcp;
pub mod pbm;
pub mod raster;
pub mod text;

pub use raster::{Bitmap, Job};

/// The service and the characteristics of the printer (16-bit UUIDs).
pub const SERVICE: u16 = 0xff00;
pub const WRITE: u16 = 0xff02;
pub const NOTIFY: u16 = 0xff03;
/// The service in its advertisements, and its name there.
pub const ADVERTISED: u16 = 0xaf30;
pub const NAME: &str = "M02S";
/// What it notifies when a job has been printed.
pub const PRINTED: [u8; 3] = [0x1a, 0x0f, 0x0c];
