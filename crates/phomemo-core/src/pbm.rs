//! A picture as a raw portable bitmap (PBM, `P4`): one bit per dot, a set
//! bit black, rows padded to whole bytes. It is what the printer takes, so
//! nothing is converted; `convert in.png -resize 576x pbm:-` makes one.

use crate::raster::{Bitmap, WIDTH};
use alloc::format;
use alloc::string::String;

/// Rows of one picture at most (20 cm; 144 KB as a bitmap).
pub const ROWS_MAX: usize = 2400;

/// Reads a `P4` file. A picture narrower than the paper is printed at the
/// left; a wider one is refused.
pub fn parse(data: &[u8]) -> Result<Bitmap, String> {
    let mut at = 0;
    // A header field: digits (or the magic) after white space and comments.
    let mut field = |data: &[u8]| -> Option<(usize, usize)> {
        loop {
            match data.get(at)? {
                b' ' | b'\t' | b'\r' | b'\n' => at += 1,
                b'#' => at += data[at..].iter().position(|&b| b == b'\n')?,
                _ => break,
            }
        }
        let start = at;
        while data.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
            at += 1;
        }
        Some((start, at))
    };
    let magic = field(data).map(|(a, b)| &data[a..b]);
    if magic != Some(b"P4") {
        return Err("not a raw PBM picture (it does not start with P4)".into());
    }
    let mut number = |data: &[u8]| -> Option<usize> {
        let (a, b) = field(data)?;
        core::str::from_utf8(&data[a..b]).ok()?.parse().ok()
    };
    let (Some(width), Some(height)) = (number(data), number(data)) else {
        return Err("the PBM header has no width and height".into());
    };
    if width == 0 || width > WIDTH {
        return Err(format!(
            "the picture is {width} dots wide: 1 to {WIDTH} fit"
        ));
    }
    if height > ROWS_MAX {
        return Err(format!("the picture has {height} rows: at most {ROWS_MAX}"));
    }
    // One white-space character ends the header.
    let bytes = width.div_ceil(8);
    let body = data.get(at + 1..).unwrap_or(&[]);
    if body.len() < bytes * height {
        return Err(format!(
            "the picture is cut short: {} of {} bytes",
            body.len(),
            bytes * height
        ));
    }
    let mut bitmap = Bitmap::new();
    for row in body.chunks(bytes).take(height) {
        let mut row = row.to_vec();
        // The padding bits of the last byte are not part of the picture.
        if !width.is_multiple_of(8) {
            row[bytes - 1] &= 0xff << (8 - width % 8);
        }
        bitmap.push_row(&row);
    }
    Ok(bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_picture() {
        let b = parse(b"P4\n# made by hand\n10 2\n\xff\xff\x80\x40").unwrap();
        assert_eq!(b.height(), 2);
        assert!(b.get(0, 0) && b.get(9, 0) && !b.get(10, 0));
        assert!(b.get(0, 1) && !b.get(1, 1) && b.get(9, 1));
    }

    #[test]
    fn refuses_what_does_not_fit() {
        assert!(parse(b"P1\n1 1\n1").is_err());
        assert!(parse(b"P4\n577 1\n").is_err());
        assert!(parse(b"P4\n8 2\n\xff").is_err());
        assert!(parse(b"P4 8").is_err());
        assert!(parse(b"P4\n8 9999\n").is_err());
    }
}
