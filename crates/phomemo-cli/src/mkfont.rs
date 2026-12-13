//! Makes `crates/phomemo-core/font/font24.bin` from X11 bitmap fonts.
//!
//! The file (little-endian):
//!
//! ```text
//! "PHF1", height, half width, full width, 0
//! u16 half entries, u16 half glyphs, u16 full entries, u16 full glyphs
//! half entries, then full entries: (u16 code point, u16 glyph), sorted
//! half glyphs: height rows of 2 bytes; full glyphs: height rows of 3 bytes
//! ```
//!
//! Several code points may share a glyph (the wave dash and the
//! full-width tilde, for one).

use std::collections::BTreeMap;
use std::path::Path;

const HEIGHT: usize = 24;

/// A glyph in its cell: a row is its dots, the rightmost in bit 0.
type Cell = [u32; HEIGHT];

/// `{encoding: glyph}` with each glyph placed in a `width` x HEIGHT cell.
fn bdf(path: &Path, width: u32) -> Result<BTreeMap<u32, Cell>, String> {
    let bad = |what: &str| format!("{}: {what}", path.display());
    let data = std::fs::read(path).map_err(|e| bad(&e.to_string()))?;
    // The comments are ISO 8859-1; what is read here is ASCII.
    let text: String = data.iter().map(|b| *b as char).collect();
    let mut glyphs = BTreeMap::new();
    let (mut ascent, mut descent) = (None, None);
    let mut enc = 0u32;
    let mut bbx = [0i32; 4];
    let mut rows: Option<Vec<&str>> = None;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(word) = words.next() else { continue };
        let mut number = || -> Result<i32, String> {
            words
                .next()
                .and_then(|w| w.parse().ok())
                .ok_or_else(|| bad(&format!("a number is missing in {line:?}")))
        };
        match word {
            "FONT_ASCENT" => ascent = Some(number()?),
            "FONT_DESCENT" => descent = Some(number()?),
            "ENCODING" => enc = number()? as u32,
            "BBX" => {
                for b in bbx.iter_mut() {
                    *b = number()?;
                }
            }
            "BITMAP" => rows = Some(Vec::new()),
            "ENDCHAR" => {
                let ascent = ascent.ok_or_else(|| bad("no FONT_ASCENT"))?;
                let [bw, bh, bx, by] = bbx;
                let mut cell = [0u32; HEIGHT];
                // Rows above the glyph's box.
                let top = ascent - (by + bh);
                for (i, r) in rows.take().unwrap_or_default().iter().enumerate() {
                    let y = top + i as i32;
                    if !(0..HEIGHT as i32).contains(&y) {
                        continue;
                    }
                    let bits = u64::from_str_radix(r, 16).map_err(|_| bad("a bad row"))?;
                    // The box's columns, then into the cell.
                    let bits = bits >> (r.len() as i32 * 4 - bw);
                    let shift = width as i32 - bw - bx;
                    let placed = if shift >= 0 {
                        bits << shift
                    } else {
                        bits >> -shift
                    };
                    cell[y as usize] = (placed & ((1u64 << width) - 1)) as u32;
                }
                glyphs.insert(enc, cell);
            }
            _ => {
                if let Some(rows) = rows.as_mut() {
                    rows.push(word);
                }
            }
        }
    }
    if ascent.zip(descent).map(|(a, d)| a + d) != Some(HEIGHT as i32) {
        return Err(bad("not a font of 24 dots"));
    }
    Ok(glyphs)
}

/// Code points that other encodings of JIS X 0208 (CP932) use for a
/// character.
const ALIASES: [(u32, u32); 8] = [
    (0xFF5E, 0x301C), // full-width tilde: wave dash
    (0x2225, 0x2016), // parallel to: double vertical line
    (0xFF0D, 0x2212), // full-width hyphen-minus: minus sign
    (0xFFE0, 0x00A2), // full-width cent sign
    (0xFFE1, 0x00A3), // full-width pound sign
    (0xFFE2, 0x00AC), // full-width not sign
    (0x2015, 0x2014), // horizontal bar: em dash
    (0xFFE5, 0x00A5), // full-width yen sign (when the font has it as U+00A5)
];

/// The code point JIS X 0208 itself gives a character where the decoder
/// follows CP932 (the web's EUC-JP does): the other one comes back as an
/// alias.
fn jis(cp: u32) -> u32 {
    match cp {
        0xFF5E => 0x301C,
        0x2225 => 0x2016,
        0xFF0D => 0x2212,
        0xFFE0 => 0x00A2,
        0xFFE1 => 0x00A3,
        0xFFE2 => 0x00AC,
        other => other,
    }
}

/// The entries `(code point, glyph)` in order, and the glyphs.
fn table(glyphs: &BTreeMap<u32, Cell>) -> (Vec<(u32, usize)>, Vec<Cell>) {
    let mut index = BTreeMap::new();
    let mut cells = Vec::new();
    for (cp, cell) in glyphs {
        index.insert(*cp, cells.len());
        cells.push(*cell);
    }
    for (cp, to) in ALIASES {
        if !glyphs.contains_key(&cp) {
            if let Some(at) = glyphs.contains_key(&to).then(|| index[&to]) {
                index.insert(cp, at);
            }
        }
    }
    (index.into_iter().collect(), cells)
}

pub fn run(kanji: &Path, latin: &Path, kana: &Path, out: &Path) -> Result<(), String> {
    let mut full = BTreeMap::new();
    let mut half = BTreeMap::new();
    for (enc, cell) in bdf(kanji, 24)? {
        // The font's encoding is JIS X 0208's rows and columns: as EUC-JP.
        let bytes = [(enc >> 8) as u8 | 0x80, (enc & 0xff) as u8 | 0x80];
        let (text, _, bad) = encoding_rs::EUC_JP.decode(&bytes);
        let mut chars = text.chars();
        if let (false, Some(c), None) = (bad, chars.next(), chars.next()) {
            if (c as u32) < 0x10000 {
                full.insert(jis(c as u32), cell);
            }
        }
    }
    for (enc, cell) in bdf(latin, 12)? {
        if (0x20..=0x7e).contains(&enc) || (0xa0..=0xff).contains(&enc) {
            half.insert(enc, cell);
        }
    }
    for (enc, cell) in bdf(kana, 12)? {
        if (0xa1..=0xdf).contains(&enc) {
            half.insert(0xff61 + enc - 0xa1, cell);
        }
    }
    // A character of ISO 8859-1 is printed half-width even where JIS X 0208
    // has it too (the multiplication sign, the degree sign).
    full.retain(|cp, _| !half.contains_key(cp));

    let (half_entries, half_cells) = table(&half);
    let (full_entries, full_cells) = table(&full);
    let mut data = b"PHF1".to_vec();
    data.extend_from_slice(&[HEIGHT as u8, 12, 24, 0]);
    for n in [
        half_entries.len(),
        half_cells.len(),
        full_entries.len(),
        full_cells.len(),
    ] {
        data.extend_from_slice(&(n as u16).to_le_bytes());
    }
    for (cp, glyph) in half_entries.iter().chain(&full_entries) {
        data.extend_from_slice(&(*cp as u16).to_le_bytes());
        data.extend_from_slice(&(*glyph as u16).to_le_bytes());
    }
    for cell in &half_cells {
        for row in cell {
            data.extend_from_slice(&((row << 4) as u16).to_be_bytes());
        }
    }
    for cell in &full_cells {
        for row in cell {
            data.extend_from_slice(&row.to_be_bytes()[1..]);
        }
    }
    std::fs::write(out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "{}: {} half-width, {} full-width code points, {} bytes",
        out.display(),
        half_entries.len(),
        full_entries.len(),
        data.len()
    );
    Ok(())
}
