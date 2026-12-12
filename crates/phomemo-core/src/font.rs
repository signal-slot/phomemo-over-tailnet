//! The built-in font: 12 x 24 dots for ISO 8859-1 and the half-width
//! katakana, 24 x 24 for JIS X 0208 (see `font/README.md` for where the
//! glyphs come from and `tools/mkfont.py` for the file's layout).

static DATA: &[u8] = include_bytes!("../font/font24.bin");

/// Rows of every glyph.
pub const HEIGHT: usize = 24;

/// A glyph: `HEIGHT` rows of `width / 8` bytes (the half-width ones use 12
/// of their 16 bits), the first bit the left dot.
#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    pub width: usize,
    rows: &'static [u8],
}

impl Glyph {
    /// Whether the dot at (`x`, `y`) is black.
    pub fn dot(&self, x: usize, y: usize) -> bool {
        let bytes = self.rows.len() / HEIGHT;
        self.rows[y * bytes + x / 8] & (0x80 >> (x % 8)) != 0
    }
}

fn u16_at(i: usize) -> usize {
    u16::from_le_bytes([DATA[i], DATA[i + 1]]) as usize
}

/// The glyph of `c`, if the font has one.
pub fn lookup(c: char) -> Option<Glyph> {
    let cp = u16::try_from(c as u32).ok()? as usize;
    let (half_entries, half_glyphs, full_entries) = (u16_at(8), u16_at(10), u16_at(12));
    let entries = 16;
    let half = entries + 4 * (half_entries + full_entries);
    let full = half + half_glyphs * HEIGHT * 2;
    let find = |first: usize, count: usize| -> Option<usize> {
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let at = entries + 4 * (first + mid);
            match u16_at(at).cmp(&cp) {
                core::cmp::Ordering::Equal => return Some(u16_at(at + 2)),
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    };
    if let Some(g) = find(0, half_entries) {
        let at = half + g * HEIGHT * 2;
        return Some(Glyph {
            width: 12,
            rows: &DATA[at..at + HEIGHT * 2],
        });
    }
    let g = find(half_entries, full_entries)?;
    let at = full + g * HEIGHT * 3;
    Some(Glyph {
        width: 24,
        rows: &DATA[at..at + HEIGHT * 3],
    })
}

/// The glyph printed for `c`: its own, or a mark for one the font lacks.
pub fn glyph(c: char) -> Glyph {
    lookup(c)
        .or_else(|| lookup('\u{3013}')) // the geta mark
        .expect("the font has the geta mark")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_whole() {
        assert_eq!(&DATA[..4], b"PHF1");
        assert_eq!(DATA[4] as usize, HEIGHT);
        let size =
            16 + 4 * (u16_at(8) + u16_at(12)) + u16_at(10) * HEIGHT * 2 + u16_at(14) * HEIGHT * 3;
        assert_eq!(DATA.len(), size);
    }

    #[test]
    fn widths() {
        assert_eq!(lookup('A').unwrap().width, 12);
        assert_eq!(lookup('ｱ').unwrap().width, 12);
        assert_eq!(lookup('語').unwrap().width, 24);
        assert_eq!(lookup('あ').unwrap().width, 24);
        assert_eq!(lookup('～').unwrap().width, 24); // an alias of the wave dash
        assert!(lookup('\u{1f600}').is_none());
        assert_eq!(glyph('\u{1f600}').width, 24);
    }

    #[test]
    fn shapes() {
        // The top stroke of 一 is one line; a space is empty.
        let one = lookup('一').unwrap();
        let black: usize = (0..HEIGHT)
            .map(|y| (0..24).filter(|&x| one.dot(x, y)).count())
            .sum();
        assert!(black > 20 && black < 80, "{black}");
        let space = lookup(' ').unwrap();
        assert!((0..HEIGHT).all(|y| (0..12).all(|x| !space.dot(x, y))));
        // 'l' has dots in most rows, in its middle columns.
        let l = lookup('l').unwrap();
        assert!((4..20).all(|y| (3..9).any(|x| l.dot(x, y))));
    }
}
