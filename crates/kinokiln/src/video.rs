//! Video helpers on top of ffmpeg/ffprobe: probing, frame grabs and contact sheets.
//!
//! Contact sheets matter because Claude cannot watch a video: a 2x2 grid of frames taken
//! across the clip is the preview it sees for every video result.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use image::{DynamicImage, GenericImageView, RgbImage};
use serde_json::Value;

use crate::media;

#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub duration_s: f64,
    pub fps: f64,
    pub frames: Option<u64>,
    pub codec: String,
    pub has_audio: bool,
}

/// Find a command-line tool (ffmpeg, uv, claude): on PATH, else where Homebrew and the tools'
/// own installers put them (a daemon started from a GUI app has neither on PATH).
pub fn tool(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .find(|d| d.join(name).is_file())
    {
        return dir.join(name);
    }
    let home = std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/bin"));
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"]
        .map(PathBuf::from)
        .into_iter()
        .chain(home)
    {
        let p = dir.join(name);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

pub fn probe(path: &Path) -> anyhow::Result<VideoInfo> {
    let out = Command::new(tool("ffprobe"))
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
        ])
        .arg(path)
        .output()
        .context("running ffprobe (is ffmpeg installed? `brew install ffmpeg`)")?;
    if !out.status.success() {
        bail!(
            "ffprobe could not read {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_probe(&serde_json::from_slice(&out.stdout)?)
}

fn parse_probe(v: &Value) -> anyhow::Result<VideoInfo> {
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .context("no video stream")?;
    let num = |s: &Value| -> Option<f64> {
        s.as_str()
            .and_then(|t| t.parse().ok())
            .or_else(|| s.as_f64())
    };
    let fps = video["avg_frame_rate"]
        .as_str()
        .or(video["r_frame_rate"].as_str())
        .and_then(|r| {
            let (a, b) = r.split_once('/')?;
            let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
            (b > 0.0 && a > 0.0).then_some(a / b)
        })
        .unwrap_or(0.0);
    let duration_s = num(&video["duration"])
        .or_else(|| num(&v["format"]["duration"]))
        .unwrap_or(0.0);
    let frames = num(&video["nb_frames"]).map(|f| f as u64);
    Ok(VideoInfo {
        width: video["width"].as_u64().unwrap_or(0) as u32,
        height: video["height"].as_u64().unwrap_or(0) as u32,
        duration_s,
        fps,
        frames,
        codec: video["codec_name"].as_str().unwrap_or("").to_string(),
        has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
    })
}

/// One frame at `t` seconds (clamped into the clip), decoded as an image.
pub fn frame_at(path: &Path, t: f64) -> anyhow::Result<DynamicImage> {
    let out = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-ss", &format!("{:.3}", t.max(0.0)), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .output()
        .context("running ffmpeg")?;
    if !out.status.success() || out.stdout.is_empty() {
        bail!(
            "ffmpeg could not grab a frame at {t:.2}s from {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(image::load_from_memory(&out.stdout)?)
}

/// Times for `n` frames spread across a clip, avoiding the very first and last frames.
pub fn sample_times(duration_s: f64, n: usize) -> Vec<f64> {
    let d = duration_s.max(0.0);
    (0..n)
        .map(|i| d * (i as f64 + 0.5) / n as f64)
        .map(|t| (t * 1000.0).round() / 1000.0)
        .collect()
}

/// The latest time a frame can be grabbed at: a time inside the last frame has nothing
/// after it to decode, which matters in clips a few frames long.
fn last_frame_start(info: &VideoInfo) -> f64 {
    if info.fps <= 0.0 {
        return info.duration_s;
    }
    let t = (info.duration_s - 1.0 / info.fps).max(0.0);
    (t * 1000.0).floor() / 1000.0
}

/// Tile frames into a grid (row-major), each scaled to `cell_w` wide, with a thin gutter.
pub fn contact_sheet(frames: &[DynamicImage], cols: u32, cell_w: u32) -> anyhow::Result<RgbImage> {
    if frames.is_empty() {
        bail!("no frames for a contact sheet");
    }
    let (fw, fh) = frames[0].dimensions();
    let cell_h = ((cell_w as f64) * fh as f64 / fw.max(1) as f64)
        .round()
        .max(1.0) as u32;
    let cols = cols.max(1).min(frames.len() as u32);
    let rows = (frames.len() as u32).div_ceil(cols);
    const GAP: u32 = 4;
    let mut sheet = RgbImage::from_pixel(
        cols * cell_w + (cols - 1) * GAP,
        rows * cell_h + (rows - 1) * GAP,
        image::Rgb([16, 16, 16]),
    );
    for (i, f) in frames.iter().enumerate() {
        let cell = media::resize_exact(f, cell_w, cell_h)?.to_rgb8();
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        image::imageops::replace(
            &mut sheet,
            &cell,
            (c * (cell_w + GAP)) as i64,
            (r * (cell_h + GAP)) as i64,
        );
    }
    Ok(sheet)
}

/// How many frames a contact sheet shows and in how many columns: 4 (2x2) for short
/// clips, 6 (3x2) up to 30 s, then 9 (3x3) landscape or 8 (4x2) portrait.
pub fn sheet_layout(info: &VideoInfo) -> (usize, u32) {
    let portrait = info.height > info.width;
    match info.duration_s {
        d if d <= 10.0 => (4, 2),
        d if d <= 30.0 => (6, 3),
        _ if portrait => (8, 4),
        _ => (9, 3),
    }
}

/// Poster (a frame a third of the way in, where generated clips have settled), a contact
/// sheet across the clip, and the times of its frames.
pub fn poster_and_sheet(
    path: &Path,
    info: &VideoInfo,
) -> anyhow::Result<(DynamicImage, RgbImage, Vec<f64>)> {
    let (n, cols) = sheet_layout(info);
    let last = last_frame_start(info);
    let times: Vec<f64> = sample_times(info.duration_s, n)
        .into_iter()
        .map(|t| t.min(last))
        .collect();
    let frames = times
        .iter()
        .map(|t| frame_at(path, *t))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let poster = frame_at(path, info.duration_s / 3.0).unwrap_or_else(|_| frames[0].clone());
    // Keep the sheet inside the 768 px preview box.
    let gaps = (cols - 1) * 4;
    let cell_w = match (cols, info.width >= info.height) {
        (2, true) => 382,
        (2, false) => 300,
        _ => (768 - gaps) / cols,
    };
    let sheet = contact_sheet(&frames, cols, cell_w)?;
    Ok((poster, sheet, times))
}

/// How a contact sheet is read, for the text next to it.
pub fn sheet_note(times: &[f64]) -> String {
    let ts: Vec<String> = times.iter().map(|t| format!("{t:.1}")).collect();
    format!(
        "contact sheet: {} frames at {} s, left to right then top to bottom",
        times.len(),
        ts.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ffprobe_output() {
        let v = json!({
            "streams": [
                {"codec_type": "video", "codec_name": "h264", "width": 768, "height": 512,
                 "avg_frame_rate": "24/1", "duration": "5.041667", "nb_frames": "121"},
                {"codec_type": "audio", "codec_name": "aac"}
            ],
            "format": {"duration": "5.06"}
        });
        let i = parse_probe(&v).unwrap();
        assert_eq!((i.width, i.height, i.frames), (768, 512, Some(121)));
        assert!((i.fps - 24.0).abs() < 1e-9);
        assert!((i.duration_s - 5.041667).abs() < 1e-6);
        assert!(i.has_audio);
        let silent = json!({"streams": [{"codec_type": "video", "width": 2, "height": 2,
            "r_frame_rate": "30000/1001"}], "format": {"duration": "1.5"}});
        let i = parse_probe(&silent).unwrap();
        assert!(!i.has_audio && (i.fps - 29.97).abs() < 0.01 && i.duration_s == 1.5);
        assert!(parse_probe(&json!({"streams": []})).is_err());
    }

    #[test]
    fn longer_clips_get_more_frames() {
        let info = |w, h, d| VideoInfo {
            width: w,
            height: h,
            duration_s: d,
            fps: 30.0,
            frames: None,
            codec: String::new(),
            has_audio: false,
        };
        assert_eq!(sheet_layout(&info(1920, 1080, 5.0)), (4, 2));
        assert_eq!(sheet_layout(&info(1080, 1920, 20.0)), (6, 3));
        assert_eq!(sheet_layout(&info(1080, 1920, 45.0)), (8, 4));
        assert_eq!(sheet_layout(&info(1920, 1080, 45.0)), (9, 3));
    }

    #[test]
    fn sample_times_spread_across_the_clip() {
        assert_eq!(sample_times(4.0, 4), vec![0.5, 1.5, 2.5, 3.5]);
    }

    #[test]
    fn frames_are_never_asked_for_past_the_last_one() {
        let clip = |duration_s, fps| VideoInfo {
            width: 640,
            height: 360,
            duration_s,
            fps,
            frames: None,
            codec: "h264".into(),
            has_audio: false,
        };
        // Six frames at 30 fps: the last one starts at 0.1667 s.
        assert_eq!(last_frame_start(&clip(0.2, 30.0)), 0.166);
        assert_eq!(last_frame_start(&clip(42.0, 30.0)), 41.966);
        assert_eq!(last_frame_start(&clip(0.02, 30.0)), 0.0);
        assert_eq!(last_frame_start(&clip(5.0, 0.0)), 5.0);
    }

    #[test]
    fn contact_sheet_layout() {
        let f = DynamicImage::ImageRgb8(RgbImage::from_pixel(160, 90, image::Rgb([200, 0, 0])));
        let s = contact_sheet(&[f.clone(), f.clone(), f.clone(), f], 2, 100).unwrap();
        // 2 cells of 100 + 4 px gap; height 2 * 56 (90 * 100/160 rounded) + 4.
        assert_eq!(s.dimensions(), (204, 116));
    }

    #[test]
    fn real_clip_round_trip() {
        // Skipped quietly when ffmpeg is not installed.
        if Command::new(tool("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("t.mp4");
        let ok = Command::new(tool("ffmpeg"))
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x180:rate=24:duration=2",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
            ])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let info = probe(&clip).unwrap();
        assert_eq!((info.width, info.height), (320, 180));
        assert!((info.duration_s - 2.0).abs() < 0.1, "{info:?}");
        assert!(!info.has_audio);
        let (poster, sheet, times) = poster_and_sheet(&clip, &info).unwrap();
        assert_eq!(poster.dimensions(), (320, 180));
        assert_eq!(times.len(), 4);
        assert!(sheet_note(&times).starts_with("contact sheet: 4 frames at 0.2, 0.8"));
        assert!(sheet.width() <= 768 && sheet.height() <= 768);
    }
}
