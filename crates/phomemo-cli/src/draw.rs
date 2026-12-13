//! Pictures for the printer: a file, a text in a font of the PC, a label.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use phomemo_core::raster::{Bitmap, Job, ROW, WIDTH};
use phomemo_core::text::Layout;
use std::path::Path;

/// A grey picture as wide as the paper: 0 is white, 255 black.
struct Canvas {
    height: usize,
    ink: Vec<u8>,
}

impl Canvas {
    fn new(height: usize) -> Self {
        Canvas {
            height,
            ink: vec![0; WIDTH * height],
        }
    }

    fn add(&mut self, x: i32, y: i32, ink: f32) {
        if x < 0 || y < 0 || x as usize >= WIDTH || y as usize >= self.height {
            return;
        }
        let at = &mut self.ink[y as usize * WIDTH + x as usize];
        *at = (*at as f32 + ink * 255.0).min(255.0) as u8;
    }

    /// Draws `text` from `x` with its baseline at `baseline`; where it ends.
    fn draw(&mut self, font: &FontVec, scale: PxScale, text: &str, x: f32, baseline: f32) -> f32 {
        let scaled = font.as_scaled(scale);
        let mut pen = x;
        let mut last = None;
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            if let Some(last) = last {
                pen += scaled.kern(last, id);
            }
            let glyph = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, ink| {
                    self.add(
                        bounds.min.x as i32 + gx as i32,
                        bounds.min.y as i32 + gy as i32,
                        ink,
                    )
                });
            }
            pen += scaled.h_advance(id);
            last = Some(id);
        }
        pen
    }

    /// Black where more than half a dot is covered.
    fn bitmap(&self) -> Bitmap {
        let mut bitmap = Bitmap::new();
        for line in self.ink.chunks(WIDTH) {
            let mut row = [0u8; ROW];
            for (x, ink) in line.iter().enumerate() {
                if *ink >= 128 {
                    row[x / 8] |= 0x80 >> (x % 8);
                }
            }
            bitmap.push_row(&row);
        }
        bitmap
    }
}

fn load(path: &Path) -> Result<FontVec, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // The first face of a collection.
    FontVec::try_from_vec_and_index(data, 0).map_err(|e| format!("{}: {e}", path.display()))
}

/// The scale at which the font's em square is `px` dots high, as the
/// size of a font is usually given.
fn em(font: &FontVec, px: f32) -> PxScale {
    let units = font.units_per_em().unwrap_or(1000.0);
    PxScale::from(px * font.height_unscaled() / units)
}

fn width(font: &FontVec, scale: PxScale, text: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    let mut w = 0.0;
    let mut last = None;
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(last) = last {
            w += scaled.kern(last, id);
        }
        w += scaled.h_advance(id);
        last = Some(id);
    }
    w
}

/// `text` in the font at `path`, `px` dots to the em, from the left edge.
pub fn text(text: &str, path: &Path, px: f32) -> Result<Bitmap, String> {
    let font = load(path)?;
    let scale = em(&font, px);
    let scaled = font.as_scaled(scale);
    let line = scaled.height() + scaled.line_gap();
    let lines: Vec<&str> = text.split('\n').collect();
    let height = (line * lines.len() as f32 + px / 2.0).ceil() as usize;
    let mut canvas = Canvas::new(height);
    for (i, text) in lines.iter().enumerate() {
        canvas.draw(&font, scale, text, 0.0, line * i as f32 + scaled.ascent());
    }
    Ok(canvas.bitmap())
}

/// `text` in the firmware's own font, as `print` of the line service.
pub fn builtin_text(text: &str, size: u8) -> Bitmap {
    let layout = Layout::new(text, size);
    let mut bitmap = Bitmap::new();
    for i in 0..layout.lines() {
        for row in layout.line(i).unwrap_or_default().chunks(ROW) {
            bitmap.push_row(row);
        }
    }
    bitmap
}

pub struct LabelFonts {
    emoji: FontVec,
    text: FontVec,
}

impl LabelFonts {
    /// A label's height in dots: 9 mm.
    const HEIGHT: usize = 72;
    /// Where the name starts, and the room left at both edges.
    const NAME_AT: f32 = 84.0;
    const MARGIN: f32 = 4.0;

    pub fn load(emoji: &Path, text: &Path) -> Result<Self, String> {
        Ok(LabelFonts {
            emoji: load(emoji)?,
            text: load(text)?,
        })
    }

    /// The baseline that puts the font's ascent and descent around the
    /// label's middle.
    fn baseline(font: &FontVec, scale: PxScale) -> f32 {
        let scaled = font.as_scaled(scale);
        Self::HEIGHT as f32 / 2.0 + (scaled.ascent() + scaled.descent()) / 2.0
    }

    /// `emoji`, then `name` as large as fits.
    pub fn label(&self, emoji: &str, name: &str) -> Bitmap {
        let mut canvas = Canvas::new(Self::HEIGHT);
        // A monochrome font has the emoji without its variation selector.
        let emoji: String = emoji.chars().filter(|c| *c != '\u{fe0f}').collect();
        let scale = em(&self.emoji, 56.0);
        canvas.draw(
            &self.emoji,
            scale,
            &emoji,
            Self::MARGIN,
            Self::baseline(&self.emoji, scale),
        );
        let room = WIDTH as f32 - Self::NAME_AT - Self::MARGIN;
        let mut px = 44.0;
        while px > 12.0 && width(&self.text, em(&self.text, px), name) > room {
            px -= 1.0;
        }
        let scale = em(&self.text, px);
        canvas.draw(
            &self.text,
            scale,
            name,
            Self::NAME_AT,
            Self::baseline(&self.text, scale),
        );
        canvas.bitmap()
    }
}

/// A picture file, scaled to the paper's width and dithered to black and
/// white (Floyd and Steinberg's way).
pub fn picture(path: &Path) -> Result<Bitmap, String> {
    let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Transparent parts are paper.
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut grey = image::GrayImage::new(w, h);
    for (x, y, p) in rgba.enumerate_pixels() {
        let [r, g, b, a] = p.0;
        let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        let a = a as f32 / 255.0;
        grey.put_pixel(x, y, image::Luma([(luma * a + 255.0 * (1.0 - a)) as u8]));
    }
    let grey = if w as usize == WIDTH {
        grey
    } else {
        let h = (h as u64 * WIDTH as u64 / w.max(1) as u64).max(1) as u32;
        image::imageops::resize(
            &grey,
            WIDTH as u32,
            h,
            image::imageops::FilterType::Triangle,
        )
    };
    let height = grey.height() as usize;
    let mut level: Vec<f32> = grey.as_raw().iter().map(|v| *v as f32).collect();
    let mut bitmap = Bitmap::new();
    for y in 0..height {
        let mut row = [0u8; ROW];
        for x in 0..WIDTH {
            let at = y * WIDTH + x;
            let black = level[at] < 128.0;
            if black {
                row[x / 8] |= 0x80 >> (x % 8);
            }
            let error = level[at] - if black { 0.0 } else { 255.0 };
            let mut spread = |dx: isize, dy: usize, part: f32| {
                let nx = x as isize + dx;
                if nx >= 0 && (nx as usize) < WIDTH && y + dy < height {
                    level[(y + dy) * WIDTH + nx as usize] += error * part;
                }
            };
            spread(1, 0, 7.0 / 16.0);
            spread(-1, 1, 3.0 / 16.0);
            spread(0, 1, 5.0 / 16.0);
            spread(1, 1, 1.0 / 16.0);
        }
        bitmap.push_row(&row);
    }
    Ok(bitmap)
}

/// What the printer is sent for `bitmap`, as the firmware's `print_image`
/// sends it.
pub fn stream(bitmap: Bitmap) -> Vec<u8> {
    let mut job = Job::image(bitmap);
    let mut out = Vec::new();
    while let Some(piece) = job.next_piece() {
        out.extend_from_slice(&piece);
    }
    out
}

/// Writes `bitmap` as a PNG, to look at before printing.
pub fn save(bitmap: &Bitmap, path: &Path) -> Result<(), String> {
    let mut img = image::GrayImage::new(WIDTH as u32, bitmap.height() as u32);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = image::Luma([if bitmap.get(x as usize, y as usize) {
            0
        } else {
            255
        }]);
    }
    img.save(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_in_the_own_font_is_what_the_firmware_prints() {
        let bitmap = builtin_text("A", 2);
        let layout = Layout::new("A", 2);
        assert_eq!(bitmap.rows(), &layout.line(0).unwrap()[..]);
        assert!((0..bitmap.height()).any(|y| (0..WIDTH).any(|x| bitmap.get(x, y))));
    }

    #[test]
    fn a_stream_carries_every_row() {
        let mut bitmap = Bitmap::new();
        for _ in 0..300 {
            bitmap.push_row(&[0xaa; ROW]);
        }
        let stream = stream(bitmap);
        assert_eq!(stream.iter().filter(|b| **b == 0xaa).count(), 300 * ROW);
    }
}
