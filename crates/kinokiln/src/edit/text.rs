//! Drawing captions and titles: system fonts, word wrap, outline, soft shadow and boxes.
//!
//! A block of text is laid out and rasterised once into coverage masks (fill, outline,
//! shadow), remembering which word owns each pixel, so the same caption can be drawn many
//! times with a different word highlighted for almost no cost.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use anyhow::{Context, bail};
use image::RgbaImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Heavy,
    Bold,
    Medium,
}

pub struct Fonts {
    heavy: FontVec,
    bold: FontVec,
    medium: FontVec,
}

/// Font files searched, and the full names wanted for each weight in order of preference.
const FONT_FILES: &[&str] = &[
    "/System/Library/Fonts/Avenir Next.ttc",
    "/System/Library/Fonts/HelveticaNeue.ttc",
    "/System/Library/Fonts/Supplemental/Arial Black.ttf",
    "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/Library/Fonts/Arial Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
];
const HEAVY: &[&str] = &[
    "Avenir Next Heavy",
    "Arial Black",
    "Helvetica Neue Bold",
    "Arial Bold",
    "DejaVu Sans Bold",
];
const BOLD: &[&str] = &[
    "Avenir Next Bold",
    "Helvetica Neue Bold",
    "Arial Bold",
    "DejaVu Sans Bold",
];
const MEDIUM: &[&str] = &[
    "Avenir Next Demi Bold",
    "Helvetica Neue Medium",
    "Arial",
    "DejaVu Sans",
];

static FONTS: Mutex<Option<Arc<Fonts>>> = Mutex::new(None);

impl Fonts {
    /// The system fonts (loaded once), or `custom` (a .ttf/.otf/.ttc) for every weight.
    pub fn load(custom: Option<&Path>) -> anyhow::Result<Arc<Fonts>> {
        if let Some(path) = custom {
            let data = std::fs::read(path)
                .with_context(|| format!("reading the font {}", path.display()))?;
            let f = || FontVec::try_from_vec(data.clone()).context("not a usable font file");
            return Ok(Arc::new(Fonts {
                heavy: f()?,
                bold: f()?,
                medium: f()?,
            }));
        }
        let mut cached = FONTS.lock().unwrap();
        if let Some(f) = cached.as_ref() {
            return Ok(f.clone());
        }
        let faces = scan_faces();
        let pick = |names: &[&str]| -> anyhow::Result<FontVec> {
            for want in names {
                if let Some((path, index)) = faces
                    .iter()
                    .find(|(name, _, _)| name.eq_ignore_ascii_case(want))
                    .map(|(_, p, i)| (p, *i))
                {
                    let data = std::fs::read(path)?;
                    return FontVec::try_from_vec_and_index(data, index)
                        .with_context(|| format!("loading {want} from {}", path.display()));
                }
            }
            bail!(
                "no suitable font found (looked for {}); set `font` in ~/Kinokiln/config.toml",
                names.join(", ")
            )
        };
        let fonts = Arc::new(Fonts {
            heavy: pick(HEAVY)?,
            bold: pick(BOLD)?,
            medium: pick(MEDIUM)?,
        });
        *cached = Some(fonts.clone());
        Ok(fonts)
    }

    fn get(&self, w: Weight) -> &FontVec {
        match w {
            Weight::Heavy => &self.heavy,
            Weight::Bold => &self.bold,
            Weight::Medium => &self.medium,
        }
    }
}

/// (full name, file, index in the collection) of every face in the known font files.
fn scan_faces() -> Vec<(String, PathBuf, u32)> {
    let mut out = Vec::new();
    for file in FONT_FILES {
        let Ok(data) = std::fs::read(file) else {
            continue;
        };
        let n = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
        for i in 0..n {
            let Ok(face) = ttf_parser::Face::parse(&data, i) else {
                continue;
            };
            let name = |id: u16| {
                face.names()
                    .into_iter()
                    .filter(|n| n.name_id == id && n.is_unicode())
                    .find_map(|n| n.to_string())
            };
            if let Some(full) = name(ttf_parser::name_id::FULL_NAME) {
                out.push((full, PathBuf::from(file), i));
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub blur: f32,
    pub dx: f32,
    pub dy: f32,
    pub color: [u8; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub weight: Weight,
    /// Font size in pixels.
    pub size: f32,
    pub color: [u8; 4],
    /// Colour of the highlighted word, when one is highlighted.
    pub highlight: Option<[u8; 4]>,
    /// Outline width in pixels and colour.
    pub outline: Option<(f32, [u8; 4])>,
    pub shadow: Option<Shadow>,
    /// A box behind each line: colour and padding in pixels.
    pub boxed: Option<([u8; 4], f32)>,
    /// Lines wrap at this width (pixels of text, not counting outline or box).
    pub max_width: f32,
    pub align: Align,
    pub uppercase: bool,
}

/// Rasterised text, ready to draw at any position.
pub struct Block {
    pub width: u32,
    pub height: u32,
    pub words: usize,
    pub lines: usize,
    fill: Vec<f32>,
    /// Which word (index + 1) owns each pixel; 0 for none.
    owner: Vec<u16>,
    outline: Vec<f32>,
    shadow: Vec<f32>,
    /// Line boxes (x0, y0, x1, y1) in block pixels.
    boxes: Vec<[f32; 4]>,
    style: TextStyle,
}

struct Laid {
    word: usize,
    x: f32,
    text: String,
}

pub fn render(fonts: &Fonts, text: &str, style: &TextStyle) -> Block {
    let text = if style.uppercase {
        text.to_uppercase()
    } else {
        text.to_string()
    };
    let font = fonts.get(style.weight);
    // Shrink to fit if a single word is wider than the line.
    let mut size = style.size;
    let widest = text
        .split_whitespace()
        .map(|w| word_width(font, w, size))
        .fold(0.0_f32, f32::max);
    if widest > style.max_width && widest > 0.0 {
        size *= style.max_width / widest;
    }
    let scaled = font.as_scaled(PxScale::from(size));
    let space = scaled.h_advance(font.glyph_id(' '));
    let line_h = (scaled.ascent() - scaled.descent()) * 1.08;

    // Greedy wrap, keeping explicit line breaks.
    let mut lines: Vec<(Vec<Laid>, f32)> = Vec::new();
    let mut word_index = 0;
    for para in text.split('\n') {
        let mut line: Vec<Laid> = Vec::new();
        let mut x = 0.0_f32;
        for w in para.split_whitespace() {
            let ww = word_width(font, w, size);
            if !line.is_empty() && x + space + ww > style.max_width {
                lines.push((std::mem::take(&mut line), x));
                x = 0.0;
            }
            if !line.is_empty() {
                x += space;
            }
            line.push(Laid {
                word: word_index,
                x,
                text: w.to_string(),
            });
            word_index += 1;
            x += ww;
        }
        lines.push((line, x));
    }

    let outline_w = style.outline.map_or(0.0, |(w, _)| w);
    let shadow_room = style
        .shadow
        .map_or(0.0, |s| s.blur * 2.0 + s.dx.abs().max(s.dy.abs()));
    let pad = style.boxed.map_or(0.0, |(_, p)| p);
    let margin = (outline_w + shadow_room + pad + 2.0).ceil();
    let text_w = lines.iter().map(|(_, w)| *w).fold(0.0_f32, f32::max);
    let width = (text_w + 2.0 * margin).ceil().max(1.0) as u32;
    let height = (line_h * lines.len() as f32 + 2.0 * margin).ceil().max(1.0) as u32;
    let (w, h) = (width as usize, height as usize);
    let mut fill = vec![0.0_f32; w * h];
    let mut owner = vec![0_u16; w * h];
    let mut boxes = Vec::new();

    for (li, (line, line_w)) in lines.iter().enumerate() {
        let x0 = margin
            + match style.align {
                Align::Left => 0.0,
                Align::Center => (text_w - line_w) / 2.0,
                Align::Right => text_w - line_w,
            };
        let top = margin + li as f32 * line_h;
        let baseline =
            top + (line_h - (scaled.ascent() - scaled.descent())) / 2.0 + scaled.ascent();
        if !line.is_empty() {
            boxes.push([
                x0 - pad,
                top - pad * 0.35,
                x0 + line_w + pad,
                top + line_h + pad * 0.35,
            ]);
        }
        for laid in line {
            let mut x = x0 + laid.x;
            let mut prev = None;
            for ch in laid.text.chars() {
                let id = font.glyph_id(ch);
                if let Some(p) = prev {
                    x += scaled.kern(p, id);
                }
                let glyph = id.with_scale_and_position(PxScale::from(size), point(x, baseline));
                if let Some(og) = font.outline_glyph(glyph) {
                    let b = og.px_bounds();
                    og.draw(|gx, gy, c| {
                        let px = b.min.x as i64 + gx as i64;
                        let py = b.min.y as i64 + gy as i64;
                        if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
                            return;
                        }
                        let i = py as usize * w + px as usize;
                        let v = (fill[i] + c).min(1.0);
                        if c > 0.0 && c >= fill[i] * 0.5 {
                            owner[i] = (laid.word + 1) as u16;
                        }
                        fill[i] = v;
                    });
                }
                x += scaled.h_advance(id);
                prev = Some(id);
            }
        }
    }

    let outline = match style.outline {
        Some((r, _)) if r > 0.0 => dilate(&fill, w, h, r),
        _ => Vec::new(),
    };
    let shadow = match style.shadow {
        Some(s) => {
            let base = if outline.is_empty() { &fill } else { &outline };
            box_blur(base, w, h, (s.blur / 2.0).round().max(1.0) as usize)
        }
        None => Vec::new(),
    };
    Block {
        width,
        height,
        words: word_index,
        lines: lines.len(),
        fill,
        owner,
        outline,
        shadow,
        boxes,
        style: TextStyle {
            size,
            ..style.clone()
        },
    }
}

fn word_width(font: &FontVec, word: &str, size: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size));
    let mut x = 0.0;
    let mut prev = None;
    for ch in word.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            x += scaled.kern(p, id);
        }
        x += scaled.h_advance(id);
        prev = Some(id);
    }
    x
}

/// Grow a coverage mask by `r` pixels with a round brush (anti-aliased edge).
fn dilate(src: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let ri = r.ceil() as i64 + 1;
    let mut brush = Vec::new();
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            let k = (r + 1.0 - d).clamp(0.0, 1.0);
            if k > 0.0 {
                brush.push((dx, dy, k));
            }
        }
    }
    let mut out = vec![0.0_f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let c = src[y * w + x];
            if c <= 0.01 {
                continue;
            }
            for &(dx, dy, k) in &brush {
                let (px, py) = (x as i64 + dx, y as i64 + dy);
                if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
                    continue;
                }
                let o = &mut out[py as usize * w + px as usize];
                *o = o.max(c * k);
            }
        }
    }
    out
}

/// Two passes of a separable box blur (close to a Gaussian).
fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut a = src.to_vec();
    let mut b = vec![0.0_f32; w * h];
    for _ in 0..2 {
        blur_1d(&a, &mut b, w, h, r, true);
        blur_1d(&b, &mut a, w, h, r, false);
    }
    a
}

fn blur_1d(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, m) = if horizontal { (h, w) } else { (w, h) };
    let at = |i: usize, j: usize| if horizontal { i * w + j } else { j * w + i };
    let norm = 1.0 / (2 * r + 1) as f32;
    for i in 0..n {
        let mut sum = 0.0;
        for j in 0..=r.min(m - 1) {
            sum += src[at(i, j)];
        }
        for j in 0..m {
            dst[at(i, j)] = sum * norm;
            if j + r + 1 < m {
                sum += src[at(i, j + r + 1)];
            }
            if j >= r {
                sum -= src[at(i, j - r)];
            }
        }
    }
}

/// Paint `color` with coverage `a` (0-1) over a straight-alpha pixel.
fn over(px: &mut image::Rgba<u8>, color: [u8; 4], a: f32) {
    let sa = a * color[3] as f32 / 255.0;
    if sa <= 0.0 {
        return;
    }
    let da = px.0[3] as f32 / 255.0;
    let oa = sa + da * (1.0 - sa);
    for (dst, src) in px.0.iter_mut().zip(color).take(3) {
        let v = (src as f32 * sa + *dst as f32 * da * (1.0 - sa)) / oa;
        *dst = v.round().clamp(0.0, 255.0) as u8;
    }
    px.0[3] = (oa * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Coverage of a rounded rectangle at pixel centre (x, y).
fn rounded_rect(x: f32, y: f32, r: [f32; 4], radius: f32) -> f32 {
    let cx = x.clamp(r[0] + radius, r[2] - radius);
    let cy = y.clamp(r[1] + radius, r[3] - radius);
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    (radius + 0.5 - d).clamp(0.0, 1.0)
}

impl Block {
    /// Draw onto `canvas` with the block's top-left corner at (x, y), optionally
    /// highlighting one word.
    pub fn draw(&self, canvas: &mut RgbaImage, x: i64, y: i64, highlight: Option<usize>) {
        let (w, h) = (self.width as usize, self.height as usize);
        let s = &self.style;
        let radius = s.boxed.map_or(0.0, |(_, p)| p * 0.6);
        for by in 0..h {
            let cy = y + by as i64;
            if cy < 0 || cy >= canvas.height() as i64 {
                continue;
            }
            for bx in 0..w {
                let cx = x + bx as i64;
                if cx < 0 || cx >= canvas.width() as i64 {
                    continue;
                }
                let px = canvas.get_pixel_mut(cx as u32, cy as u32);
                if let Some(sh) = s.shadow {
                    let sx = bx as i64 - sh.dx.round() as i64;
                    let sy = by as i64 - sh.dy.round() as i64;
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        over(px, sh.color, self.shadow[sy as usize * w + sx as usize]);
                    }
                }
                if let Some((color, _)) = s.boxed {
                    let (fx, fy) = (bx as f32 + 0.5, by as f32 + 0.5);
                    let a = self
                        .boxes
                        .iter()
                        .map(|r| rounded_rect(fx, fy, *r, radius))
                        .fold(0.0_f32, f32::max);
                    over(px, color, a);
                }
                let i = by * w + bx;
                if let Some((_, color)) = s.outline {
                    over(px, color, self.outline[i]);
                }
                let c = self.fill[i];
                if c > 0.0 {
                    let lit = highlight.is_some_and(|hw| self.owner[i] as usize == hw + 1);
                    let color = match (lit, s.highlight) {
                        (true, Some(hc)) => hc,
                        _ => s.color,
                    };
                    over(px, color, c);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style() -> TextStyle {
        TextStyle {
            weight: Weight::Heavy,
            size: 60.0,
            color: [255, 255, 255, 255],
            highlight: Some([255, 220, 0, 255]),
            outline: Some((5.0, [0, 0, 0, 255])),
            shadow: Some(Shadow {
                blur: 6.0,
                dx: 0.0,
                dy: 3.0,
                color: [0, 0, 0, 128],
            }),
            boxed: None,
            max_width: 500.0,
            align: Align::Center,
            uppercase: true,
        }
    }

    #[test]
    fn colours_masks() {
        let m = vec![0.0, 0.0, 1.0, 0.0, 0.0];
        let d = dilate(&m, 5, 1, 1.0);
        assert!(d[1] > 0.9 && d[3] > 0.9 && d[0] < 0.6);
        let b = box_blur(&m, 5, 1, 1);
        assert!(b[2] < 1.0 && b[1] > 0.0);
        let mut p = image::Rgba([0, 0, 0, 0]);
        over(&mut p, [255, 0, 0, 255], 0.5);
        assert_eq!(p.0, [255, 0, 0, 128]);
    }

    #[test]
    fn renders_wraps_and_highlights_with_system_fonts() {
        let Ok(fonts) = Fonts::load(None) else {
            eprintln!("no system fonts; skipping");
            return;
        };
        let block = render(&fonts, "the quick brown fox jumps over", &style());
        assert_eq!(block.words, 6);
        assert!(block.lines >= 2, "wrapped at 500 px");
        assert!(block.width <= 500 + 2 * 30);
        let mut canvas = RgbaImage::new(700, 400);
        block.draw(&mut canvas, 10, 10, Some(0));
        let yellow = canvas
            .pixels()
            .filter(|p| p.0[0] > 200 && p.0[1] > 180 && p.0[2] < 60 && p.0[3] > 200)
            .count();
        let white = canvas
            .pixels()
            .filter(|p| p.0[0] > 240 && p.0[1] > 240 && p.0[2] > 240)
            .count();
        assert!(yellow > 100 && white > yellow, "{yellow} {white}");
        // A word too wide for the line shrinks instead of overflowing.
        let long = render(&fonts, "Supercalifragilistic", &style());
        assert!(long.width <= 500 + 2 * 30, "{}", long.width);
    }
}
