//! The text layer: captions and titles drawn into transparent full-frame PNGs, one per
//! change (a caption appears, the highlighted word moves on), sequenced by an ffconcat
//! file that ffmpeg overlays on the picture.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use image::RgbaImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};

use super::captions::{Chunk, highlight_spans};
use super::parse_color;
use super::plan::Plan;
use super::text::{Align, Block, Fonts, Shadow, TextStyle, Weight, render};
use super::timeline::{Captions, TextOverlay};

struct Placed {
    block: usize,
    x: i64,
    y: i64,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    start: f64,
    end: f64,
    placed: usize,
    highlight: Option<usize>,
}

pub struct Overlay {
    width: u32,
    height: u32,
    blocks: Vec<Block>,
    placed: Vec<Placed>,
    events: Vec<Event>,
}

/// Caption settings resolved from the request: style, max words, punctuation.
#[derive(Debug)]
pub struct CaptionLook {
    pub style: TextStyle,
    pub max_words: usize,
    pub strip_punct: bool,
    position: String,
}

fn portrait(plan: &Plan) -> bool {
    plan.height as f64 > plan.width as f64 * 1.2
}

pub fn caption_look(c: &Captions, plan: &Plan) -> Result<CaptionLook, String> {
    let short = plan.width.min(plan.height) as f32;
    let style = c.style.as_deref().unwrap_or("bold");
    let scale = match c.size.as_deref().unwrap_or("medium") {
        "small" => 0.8,
        "medium" => 1.0,
        "large" => 1.25,
        s => return Err(format!("caption size {s:?} is not small, medium or large")),
    };
    let color = match &c.color {
        Some(col) => parse_color(col).ok_or_else(|| format!("unknown colour {col:?}"))?,
        None => [255, 255, 255, 255],
    };
    let highlight = match c.highlight.as_deref() {
        Some("none" | "off") => None,
        Some(col) => Some(parse_color(col).ok_or_else(|| format!("unknown colour {col:?}"))?),
        None if style == "bold" => Some([255, 222, 50, 255]),
        None => None,
    };
    let position = c.position.clone().unwrap_or_else(|| "bottom".into());
    if !matches!(position.as_str(), "bottom" | "center" | "top") {
        return Err(format!(
            "caption position {position:?} is not bottom, center or top"
        ));
    }
    let max_width = plan.width as f32 * 0.84;
    let (style, words, strip) = match style {
        "bold" => {
            let size = 0.08 * short * scale;
            (
                TextStyle {
                    weight: Weight::Heavy,
                    size,
                    color,
                    highlight,
                    outline: Some((size * 0.09, [0, 0, 0, 255])),
                    shadow: Some(Shadow {
                        blur: size * 0.08,
                        dx: 0.0,
                        dy: size * 0.04,
                        color: [0, 0, 0, 110],
                    }),
                    boxed: None,
                    max_width,
                    align: Align::Center,
                    uppercase: c.uppercase.unwrap_or(true),
                },
                3,
                true,
            )
        }
        "clean" | "boxed" => {
            let size = 0.052 * short * scale;
            let boxed = style == "boxed";
            (
                TextStyle {
                    weight: if boxed { Weight::Medium } else { Weight::Bold },
                    size,
                    color,
                    highlight,
                    outline: None,
                    shadow: (!boxed).then_some(Shadow {
                        blur: size * 0.14,
                        dx: 0.0,
                        dy: size * 0.05,
                        color: [0, 0, 0, 210],
                    }),
                    boxed: boxed.then_some(([0, 0, 0, 170], size * 0.3)),
                    max_width,
                    align: Align::Center,
                    uppercase: c.uppercase.unwrap_or(false),
                },
                7,
                false,
            )
        }
        s => return Err(format!("caption style {s:?} is not bold, clean or boxed")),
    };
    Ok(CaptionLook {
        style,
        max_words: c.max_words.map_or(words, |n| n.clamp(1, 20) as usize),
        strip_punct: strip,
        position,
    })
}

fn text_style(t: &TextOverlay, plan: &Plan, align: Align) -> Result<TextStyle, String> {
    let short = plan.width.min(plan.height) as f32;
    let size = short
        * match t.size.as_deref().unwrap_or("medium") {
            "small" => 0.045,
            "medium" => 0.065,
            "large" => 0.09,
            "huge" => 0.13,
            s => {
                return Err(format!(
                    "text size {s:?} is not small, medium, large or huge"
                ));
            }
        };
    let color = match &t.color {
        Some(c) => parse_color(c).ok_or_else(|| format!("unknown colour {c:?}"))?,
        None => [255, 255, 255, 255],
    };
    let max_width = plan.width as f32 * if align == Align::Center { 0.86 } else { 0.6 };
    let base = TextStyle {
        weight: Weight::Bold,
        size,
        color,
        highlight: None,
        outline: None,
        shadow: None,
        boxed: None,
        max_width,
        align,
        uppercase: false,
    };
    Ok(match t.style.as_deref().unwrap_or("title") {
        "title" => TextStyle {
            weight: Weight::Heavy,
            outline: Some((size * 0.07, [0, 0, 0, 255])),
            shadow: Some(Shadow {
                blur: size * 0.08,
                dx: 0.0,
                dy: size * 0.04,
                color: [0, 0, 0, 110],
            }),
            ..base
        },
        "box" => {
            let bc = match &t.box_color {
                Some(c) => parse_color(c).ok_or_else(|| format!("unknown colour {c:?}"))?,
                None => [0, 0, 0, 180],
            };
            TextStyle {
                boxed: Some((bc, size * 0.35)),
                ..base
            }
        }
        "plain" => TextStyle {
            shadow: Some(Shadow {
                blur: size * 0.14,
                dx: 0.0,
                dy: size * 0.05,
                color: [0, 0, 0, 210],
            }),
            ..base
        },
        s => return Err(format!("text style {s:?} is not title, box or plain")),
    })
}

/// Check text overlays without drawing them (at submit time).
pub fn validate_texts(texts: &[TextOverlay], plan: &Plan) -> Result<(), String> {
    for (i, t) in texts.iter().enumerate() {
        let (align, _) = anchor(t.position.as_deref())
            .ok_or_else(|| format!("text {}: unknown position {:?}", i + 1, t.position))?;
        text_style(t, plan, align).map_err(|e| format!("text {}: {e}", i + 1))?;
        let (s, e) = (t.start_s.unwrap_or(0.0), t.end_s.unwrap_or(plan.total_s));
        if s < 0.0 || e <= s || s >= plan.total_s {
            return Err(format!(
                "text {}: start_s/end_s must fall inside the video (0-{:.2} s)",
                i + 1,
                plan.total_s
            ));
        }
        if t.text.trim().is_empty() {
            return Err(format!("text {}: empty text", i + 1));
        }
    }
    Ok(())
}

/// Horizontal alignment and vertical anchor of a text position.
fn anchor(p: Option<&str>) -> Option<(Align, &'static str)> {
    Some(match p.unwrap_or("center") {
        "center" | "middle" => (Align::Center, "center"),
        "top" => (Align::Center, "top"),
        "bottom" => (Align::Center, "bottom"),
        "top_left" => (Align::Left, "top"),
        "top_right" => (Align::Right, "top"),
        "bottom_left" => (Align::Left, "bottom"),
        "bottom_right" => (Align::Right, "bottom"),
        _ => return None,
    })
}

pub fn build(
    plan: &Plan,
    fonts: &Fonts,
    chunks: &[Chunk],
    look: Option<&CaptionLook>,
    texts: &[TextOverlay],
) -> Result<Overlay, String> {
    let (w, h) = (plan.width as f64, plan.height as f64);
    let tall = portrait(plan);
    let mut ov = Overlay {
        width: plan.width,
        height: plan.height,
        blocks: Vec::new(),
        placed: Vec::new(),
        events: Vec::new(),
    };
    for t in texts {
        let (align, v) = anchor(t.position.as_deref()).ok_or("unknown text position")?;
        let style = text_style(t, plan, align)?;
        let block = render(fonts, &t.text.replace("\\n", "\n"), &style);
        let (bw, bh) = (block.width as f64, block.height as f64);
        let margin_x = w * 0.06;
        let x = match align {
            Align::Left => margin_x,
            Align::Center => (w - bw) / 2.0,
            Align::Right => w - margin_x - bw,
        };
        let y = match v {
            "top" => h * if tall { 0.12 } else { 0.07 },
            "bottom" => h * if tall { 0.80 } else { 0.92 } - bh,
            _ => (h - bh) / 2.0,
        };
        ov.blocks.push(block);
        ov.placed.push(Placed {
            block: ov.blocks.len() - 1,
            x: x.round() as i64,
            y: y.round() as i64,
        });
        ov.events.push(Event {
            start: t.start_s.unwrap_or(0.0),
            end: t.end_s.unwrap_or(plan.total_s).min(plan.total_s),
            placed: ov.placed.len() - 1,
            highlight: None,
        });
    }
    if let Some(look) = look {
        for c in chunks {
            let block = render(fonts, &c.text(), &look.style);
            let (bw, bh) = (block.width as f64, block.height as f64);
            let centre_y = match look.position.as_str() {
                "top" => h * if tall { 0.2 } else { 0.12 } + bh / 2.0,
                "center" => h * 0.5,
                _ => h * if tall { 0.70 } else { 0.85 },
            };
            ov.blocks.push(block);
            ov.placed.push(Placed {
                block: ov.blocks.len() - 1,
                x: ((w - bw) / 2.0).round() as i64,
                y: (centre_y - bh / 2.0).round() as i64,
            });
            let placed = ov.placed.len() - 1;
            if c.timed && look.style.highlight.is_some() {
                for (a, b, i) in highlight_spans(c) {
                    ov.events.push(Event {
                        start: a,
                        end: b,
                        placed,
                        highlight: Some(i),
                    });
                }
            } else {
                ov.events.push(Event {
                    start: c.start,
                    end: c.end,
                    placed,
                    highlight: None,
                });
            }
        }
    }
    Ok(ov)
}

impl Overlay {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Draw every distinct state of the text layer into `dir` and write the ffconcat
    /// sequence. Returns its path and the number of images drawn.
    pub fn write(&self, dir: &Path, fps: f64, total_s: f64) -> anyhow::Result<(PathBuf, usize)> {
        std::fs::create_dir_all(dir)?;
        let q = |t: f64| ((t.clamp(0.0, total_s) * fps).round() / fps * 1e6).round() as i64;
        let mut cuts: Vec<i64> = vec![0, q(total_s)];
        for e in &self.events {
            cuts.push(q(e.start));
            cuts.push(q(e.end));
        }
        cuts.sort_unstable();
        cuts.dedup();

        // Consecutive intervals with what is on screen during each.
        type Key = Vec<(usize, Option<usize>)>;
        let mut segments: Vec<(i64, i64, Key)> = Vec::new();
        for pair in cuts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let mid = (a + b) as f64 / 2e6;
            let mut key: Key = self
                .events
                .iter()
                .filter(|e| e.start <= mid && mid < e.end)
                .map(|e| (e.placed, e.highlight))
                .collect();
            key.sort_unstable();
            key.dedup_by_key(|k| k.0);
            match segments.last_mut() {
                Some(last) if last.2 == key => last.1 = b,
                _ => segments.push((a, b, key)),
            }
        }

        let mut names: HashMap<Key, String> = HashMap::new();
        let mut todo: Vec<(Key, String)> = Vec::new();
        for (_, _, key) in &segments {
            if !names.contains_key(key) {
                let name = format!("t{:04}.png", names.len());
                names.insert(key.clone(), name.clone());
                todo.push((key.clone(), name));
            }
        }
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(8);
        let per = todo.len().div_ceil(threads).max(1);
        std::thread::scope(|s| -> anyhow::Result<()> {
            let handles: Vec<_> = todo
                .chunks(per)
                .map(|part| {
                    s.spawn(move || -> anyhow::Result<()> {
                        for (key, name) in part {
                            let mut canvas = RgbaImage::new(self.width, self.height);
                            for (p, hl) in key {
                                let pl = &self.placed[*p];
                                self.blocks[pl.block].draw(&mut canvas, pl.x, pl.y, *hl);
                            }
                            save_png(&canvas, &dir.join(name))?;
                        }
                        Ok(())
                    })
                })
                .collect();
            for h in handles {
                h.join()
                    .map_err(|_| anyhow::anyhow!("drawing text panicked"))??;
            }
            Ok(())
        })?;

        let mut list = String::from("ffconcat version 1.0\n");
        let mut last = String::new();
        for (a, b, key) in &segments {
            last = names[key].clone();
            let _ = writeln!(list, "file '{last}'\nduration {:.6}", (b - a) as f64 / 1e6);
        }
        // The concat demuxer ignores the last entry's duration unless it is repeated.
        let _ = writeln!(list, "file '{last}'");
        let path = dir.join("text.ffconcat");
        std::fs::write(&path, list)?;
        Ok((path, todo.len()))
    }
}

fn save_png(img: &RgbaImage, path: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::create(path)?;
    let enc = PngEncoder::new_with_quality(
        std::io::BufWriter::new(file),
        CompressionType::Fast,
        FilterType::Adaptive,
    );
    image::ImageEncoder::write_image(
        enc,
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::captions::Word;
    use crate::edit::plan::{Plan, output_size};

    fn plan() -> Plan {
        let (width, height) = output_size(9.0 / 16.0, 540);
        Plan {
            width,
            height,
            fps: 30.0,
            total_s: 4.0,
            total_frames: 120,
            clips: vec![],
            audio: vec![],
            voice_spans: vec![],
            duck_db: 12.0,
            loudness_lufs: -14.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            background: [0, 0, 0, 255],
            warnings: vec![],
        }
    }

    #[test]
    fn writes_one_image_per_change() {
        let Ok(fonts) = Fonts::load(None) else {
            return;
        };
        let p = plan();
        let chunk = Chunk {
            words: vec![
                Word {
                    text: "hello".into(),
                    start: 1.0,
                    end: 1.4,
                },
                Word {
                    text: "there".into(),
                    start: 1.5,
                    end: 2.0,
                },
            ],
            start: 1.0,
            end: 2.4,
            timed: true,
        };
        let look = caption_look(&Captions::default(), &p).unwrap();
        let texts = vec![TextOverlay {
            text: "SALE".into(),
            end_s: Some(3.0),
            position: Some("top".into()),
            ..Default::default()
        }];
        validate_texts(&texts, &p).unwrap();
        let ov = build(&p, &fonts, &[chunk], Some(&look), &texts).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (list, drawn) = ov.write(dir.path(), 30.0, 4.0).unwrap();
        // title; title+hello; title+there; empty.
        assert_eq!(drawn, 4);
        let text = std::fs::read_to_string(list).unwrap();
        let durations: Vec<f64> = text
            .lines()
            .filter_map(|l| l.strip_prefix("duration "))
            .map(|d| d.parse().unwrap())
            .collect();
        assert_eq!(durations, vec![1.0, 0.5, 0.9, 0.6, 1.0]);
        assert!((durations.iter().sum::<f64>() - 4.0).abs() < 1e-6);
    }

    #[test]
    fn bad_text_settings_are_explained() {
        let p = plan();
        let t = |f: fn(&mut TextOverlay)| {
            let mut t = TextOverlay {
                text: "x".into(),
                ..Default::default()
            };
            f(&mut t);
            validate_texts(&[t], &p).unwrap_err()
        };
        assert!(t(|t| t.position = Some("left".into())).contains("position"));
        assert!(t(|t| t.size = Some("giant".into())).contains("huge"));
        assert!(t(|t| t.start_s = Some(5.0)).contains("inside the video"));
        let c = Captions {
            style: Some("comic".into()),
            ..Default::default()
        };
        assert!(
            caption_look(&c, &p)
                .unwrap_err()
                .contains("bold, clean or boxed")
        );
    }
}
