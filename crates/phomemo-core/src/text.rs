//! Text as rows of dots: the font's glyphs enlarged by a whole factor,
//! broken into lines at the paper's width.

use crate::font::{self, HEIGHT};
use crate::raster::{ROW, WIDTH};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The sizes: the factor the 24-dot font is enlarged by. At 300 dpi size 1
/// is 2 mm high, and size 2 (4 mm, 24 half-width characters to a line) is
/// the default.
pub const SIZES: core::ops::RangeInclusive<u8> = 1..=4;
pub const DEFAULT_SIZE: u8 = 2;
/// Empty rows under a line, in dots of the font.
const LEADING: usize = 4;
/// Characters of one job at most.
pub const TEXT_MAX: usize = 4000;

/// A text broken into lines.
pub struct Layout {
    lines: Vec<String>,
    size: usize,
}

impl Layout {
    /// Breaks `text` at its line feeds and wherever the next character
    /// would not fit. Other control characters are left out.
    pub fn new(text: &str, size: u8) -> Self {
        let size = size.clamp(*SIZES.start(), *SIZES.end()) as usize;
        let room = WIDTH / size;
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            let mut used = 0;
            for c in paragraph.chars().filter(|c| !c.is_control()) {
                let w = font::glyph(c).width;
                if used + w > room {
                    lines.push(core::mem::take(&mut line));
                    used = 0;
                }
                line.push(c);
                used += w;
            }
            lines.push(line);
        }
        // Line feeds at the end of the text print nothing.
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        Layout { lines, size }
    }

    pub fn lines(&self) -> usize {
        self.lines.len()
    }

    /// The rows of line `i` (with the space under it), `None` past the end.
    pub fn line(&self, i: usize) -> Option<Vec<u8>> {
        let line = self.lines.get(i)?;
        let s = self.size;
        let mut rows = vec![0u8; (HEIGHT + LEADING) * s * ROW];
        let mut x0 = 0;
        for c in line.chars() {
            let g = font::glyph(c);
            for y in 0..HEIGHT {
                for x in (0..g.width).filter(|&x| g.dot(x, y)) {
                    for dy in 0..s {
                        let row = &mut rows[(y * s + dy) * ROW..][..ROW];
                        for px in (x0 + x) * s..(x0 + x + 1) * s {
                            row[px / 8] |= 0x80 >> (px % 8);
                        }
                    }
                }
            }
            x0 += g.width;
        }
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_at_the_width() {
        // Size 2: 24 half-width or 12 full-width characters to a line.
        let l = Layout::new(&"a".repeat(25), 2);
        assert_eq!(l.lines, ["a".repeat(24), "a".into()]);
        let l = Layout::new(&"あ".repeat(13), 2);
        assert_eq!(l.lines, ["あ".repeat(12), "あ".into()]);
        // A full-width character does not straddle the edge.
        let l = Layout::new(&("a".repeat(23) + "あ"), 2);
        assert_eq!(l.lines.len(), 2);
        assert_eq!(Layout::new(&"a".repeat(48), 1).lines.len(), 1);
    }

    #[test]
    fn line_feeds() {
        let l = Layout::new("one\n\ntwo\r\n\n", 2);
        assert_eq!(l.lines, ["one", "", "two"]);
        assert_eq!(Layout::new("", 2).lines(), 0);
    }

    #[test]
    fn enlarges() {
        let one = Layout::new("l", 1).line(0).unwrap();
        let three = Layout::new("l", 3).line(0).unwrap();
        assert_eq!(one.len(), 28 * ROW);
        assert_eq!(three.len(), 84 * ROW);
        let dot = |rows: &[u8], x: usize, y: usize| rows[y * ROW + x / 8] & (0x80 >> (x % 8)) != 0;
        for y in 0..24 {
            for x in 0..12 {
                let d = dot(&one, x, y);
                for (dx, dy) in [(0, 0), (2, 0), (0, 2), (2, 2)] {
                    assert_eq!(dot(&three, 3 * x + dx, 3 * y + dy), d);
                }
            }
        }
        // Nothing right of the glyph, nothing in the leading.
        assert!(three.chunks(ROW).all(|r| r[5..].iter().all(|&b| b == 0)));
        assert!(three[72 * ROW..].iter().all(|&b| b == 0));
    }
}
