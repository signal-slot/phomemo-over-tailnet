//! The stream of bytes that prints.
//!
//! ```text
//! 1b 40                    initialize
//! 1b 61 00                 justify: left
//! 1f 11 02 04              density
//! 1d 76 30 00 wL wH hL hH  a band of h rows (at most 255) of w bytes,
//! <w * h bytes>            the rows from the top, each from the left
//! 1b 64 n                  feed n lines
//! ```
//!
//! A job is the first three, bands, and the feed that brings what was
//! printed past the cutter.

use crate::text::Layout;
use alloc::vec::Vec;

/// Dots across the paper.
pub const WIDTH: usize = 576;
/// Bytes of one row.
pub const ROW: usize = WIDTH / 8;
/// Rows of one band at most.
pub const BAND: usize = 255;

const START: &[u8] = &[0x1b, 0x40, 0x1b, 0x61, 0x00, 0x1f, 0x11, 0x02, 0x04];

/// Feeds `lines` text lines (of the printer's own line height).
pub fn feed(lines: u8) -> Vec<u8> {
    // Two at a time: the form that was tried.
    let mut out = Vec::new();
    let mut left = lines;
    while left > 0 {
        let n = left.min(2);
        out.extend_from_slice(&[0x1b, 0x64, n]);
        left -= n;
    }
    out
}

/// A band of `rows` (a multiple of [`ROW`] bytes, at most [`BAND`] rows).
pub fn band(rows: &[u8]) -> Vec<u8> {
    debug_assert!(rows.len().is_multiple_of(ROW) && rows.len() / ROW <= BAND);
    let h = (rows.len() / ROW) as u16;
    let mut out = Vec::with_capacity(8 + rows.len());
    out.extend_from_slice(&[0x1d, 0x76, 0x30, 0x00]);
    out.extend_from_slice(&(ROW as u16).to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    out.extend_from_slice(rows);
    out
}

/// A picture as wide as the paper; a set bit is a black dot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bitmap {
    rows: Vec<u8>,
}

impl Bitmap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn height(&self) -> usize {
        self.rows.len() / ROW
    }

    /// Adds a row at the bottom: `bits` from the left, cut or filled with
    /// white to the paper's width.
    pub fn push_row(&mut self, bits: &[u8]) {
        let n = bits.len().min(ROW);
        self.rows.extend_from_slice(&bits[..n]);
        self.rows.resize(self.rows.len() + ROW - n, 0);
    }

    pub fn get(&self, x: usize, y: usize) -> bool {
        self.rows[y * ROW + x / 8] & (0x80 >> (x % 8)) != 0
    }

    pub fn rows(&self) -> &[u8] {
        &self.rows
    }
}

enum Source {
    Text(Layout),
    Image(Bitmap),
    Nothing,
}

/// One print job, handed out in pieces of the stream.
pub struct Job {
    source: Source,
    /// The next line of the text or row of the picture.
    next: usize,
    started: bool,
    feed: u8,
    done: bool,
}

/// Lines fed after a text or a picture, so that it clears the cutter.
pub const FEED_AFTER: u8 = 4;

impl Job {
    pub fn text(layout: Layout) -> Self {
        Self::new(Source::Text(layout), FEED_AFTER)
    }

    pub fn image(bitmap: Bitmap) -> Self {
        Self::new(Source::Image(bitmap), FEED_AFTER)
    }

    /// Paper alone.
    pub fn feed(lines: u8) -> Self {
        Self::new(Source::Nothing, lines)
    }

    fn new(source: Source, feed: u8) -> Self {
        Job {
            source,
            next: 0,
            started: false,
            feed,
            done: false,
        }
    }

    /// The next piece, `None` after the last.
    pub fn next_piece(&mut self) -> Option<Vec<u8>> {
        if self.done {
            return None;
        }
        if !self.started {
            self.started = true;
            return Some(START.to_vec());
        }
        let piece = match &self.source {
            Source::Text(layout) => layout.line(self.next).map(|rows| {
                self.next += 1;
                band(&rows)
            }),
            Source::Image(bitmap) => {
                let rows = &bitmap.rows()[self.next * ROW..];
                let n = (rows.len() / ROW).min(BAND);
                self.next += n;
                (n > 0).then(|| band(&rows[..n * ROW]))
            }
            Source::Nothing => None,
        };
        piece.or_else(|| {
            self.done = true;
            Some(feed(self.feed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(mut job: Job) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(p) = job.next_piece() {
            out.extend_from_slice(&p);
        }
        out
    }

    #[test]
    fn a_picture_is_the_stream_that_printed() {
        // What tools/probe.py sent to the real printer, but for the
        // justification (it centred, which changes nothing at full width).
        let mut bitmap = Bitmap::new();
        for _ in 0..300 {
            bitmap.push_row(&[0x80, 0x01]);
        }
        let out = whole(Job::image(bitmap));
        assert_eq!(&out[..9], START);
        assert_eq!(&out[9..17], &[0x1d, 0x76, 0x30, 0x00, 72, 0, 255, 0]);
        assert_eq!(&out[17..20], &[0x80, 0x01, 0x00]);
        let second = 17 + 255 * 72;
        assert_eq!(
            &out[second..second + 8],
            &[0x1d, 0x76, 0x30, 0x00, 72, 0, 45, 0]
        );
        let end = second + 8 + 45 * 72;
        assert_eq!(&out[end..], &[0x1b, 0x64, 2, 0x1b, 0x64, 2]);
    }

    #[test]
    fn feed_alone() {
        assert_eq!(
            whole(Job::feed(3)),
            [START, &[0x1b, 0x64, 2, 0x1b, 0x64, 1]].concat()
        );
    }

    #[test]
    fn rows_are_cut_and_filled() {
        let mut b = Bitmap::new();
        b.push_row(&[0xff; 100]);
        b.push_row(&[0x40]);
        assert_eq!(b.height(), 2);
        assert!(b.get(575, 0) && b.get(1, 1) && !b.get(0, 1) && !b.get(8, 1));
    }
}
