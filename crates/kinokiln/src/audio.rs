//! Audio helpers on top of ffmpeg/ffprobe: probing and waveform pictures.
//!
//! A waveform is the thumbnail and preview of an audio asset. It does not let Claude hear
//! the result, but it shows length, silences, loudness and structure (a song's sections,
//! gaps between spoken sentences).

use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};
use image::{DynamicImage, Rgba, RgbaImage};
use serde_json::Value;

use crate::video::tool;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioInfo {
    pub duration_s: f64,
    pub sample_rate: u32,
    pub channels: u32,
    pub codec: String,
}

pub fn probe(path: &Path) -> anyhow::Result<AudioInfo> {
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

fn parse_probe(v: &Value) -> anyhow::Result<AudioInfo> {
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .context("no audio stream")?;
    let num = |s: &Value| -> Option<f64> {
        s.as_str()
            .and_then(|t| t.parse().ok())
            .or_else(|| s.as_f64())
    };
    Ok(AudioInfo {
        duration_s: num(&audio["duration"])
            .or_else(|| num(&v["format"]["duration"]))
            .unwrap_or(0.0),
        sample_rate: num(&audio["sample_rate"]).unwrap_or(0.0) as u32,
        channels: audio["channels"].as_u64().unwrap_or(0) as u32,
        codec: audio["codec_name"].as_str().unwrap_or("").to_string(),
    })
}

/// Integrated loudness (LUFS, EBU R128) and true peak (dBFS) of the whole file, so a
/// level can be judged without listening. None if ffmpeg cannot measure it.
pub fn loudness(path: &Path) -> Option<(f64, f64)> {
    let out = Command::new(tool("ffmpeg"))
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(path)
        .args(["-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()
        .ok()?;
    parse_loudness(&String::from_utf8_lossy(&out.stderr))
}

fn parse_loudness(log: &str) -> Option<(f64, f64)> {
    // The summary at the end: "I:  -14.2 LUFS" ... "Peak:  -1.0 dBFS".
    let summary = &log[log.rfind("Summary:")?..];
    let value = |key: &str| -> Option<f64> {
        let line = summary.lines().find(|l| l.trim_start().starts_with(key))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    let lufs = value("I:")?;
    let peak = value("Peak:")?;
    lufs.is_finite().then_some((lufs, peak))
}

/// Pauses in the file: `(start, end)` in seconds of every stretch quieter than `noise_db`
/// for at least `min_s`. Empty if ffmpeg cannot read it.
pub fn pauses(path: &Path, noise_db: f64, min_s: f64) -> Vec<(f64, f64)> {
    let Ok(out) = Command::new(tool("ffmpeg"))
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(path)
        .args([
            "-af",
            &format!("silencedetect=n={noise_db}dB:d={min_s}"),
            "-f",
            "null",
            "-",
        ])
        .output()
    else {
        return vec![];
    };
    parse_pauses(&String::from_utf8_lossy(&out.stderr))
}

fn parse_pauses(log: &str) -> Vec<(f64, f64)> {
    let after = |line: &str, key: &str| -> Option<f64> {
        let rest = &line[line.find(key)? + key.len()..];
        rest.split_whitespace().next()?.parse().ok()
    };
    let mut out = vec![];
    let mut start = None;
    for line in log.lines() {
        if let Some(s) = after(line, "silence_start: ") {
            start = Some(s.max(0.0));
        } else if let (Some(s), Some(e)) = (start, after(line, "silence_end: ")) {
            out.push((s, e));
            start = None;
        }
    }
    out
}

/// Background and wave colours of waveform pictures.
const BG: Rgba<u8> = Rgba([24, 27, 36, 255]);
const WAVE: &str = "0x7aa2f7";

/// A `width`x`height` waveform of the whole file (channels mixed to mono) on a dark
/// background, with a faint centre line.
pub fn waveform(path: &Path, width: u32, height: u32) -> anyhow::Result<DynamicImage> {
    let filter = format!(
        "aformat=channel_layouts=mono,showwavespic=s={width}x{height}:colors={WAVE}:scale=sqrt"
    );
    let out = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-filter_complex", &filter, "-frames:v", "1"])
        .args(["-f", "image2pipe", "-c:v", "png", "-"])
        .output()
        .context("running ffmpeg")?;
    if !out.status.success() || out.stdout.is_empty() {
        bail!(
            "ffmpeg could not draw a waveform of {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let wave = image::load_from_memory(&out.stdout)?.to_rgba8();
    let mut canvas = RgbaImage::from_pixel(wave.width(), wave.height(), BG);
    let mid = wave.height() / 2;
    for x in 0..wave.width() {
        canvas.put_pixel(x, mid, Rgba([60, 66, 84, 255]));
    }
    image::imageops::overlay(&mut canvas, &wave, 0, 0);
    Ok(DynamicImage::ImageRgba8(canvas))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_from_silencedetect() {
        let log = "[silencedetect @ 0x1] silence_start: -0.002\n\
                   [silencedetect @ 0x1] silence_end: 0.21 | silence_duration: 0.21\n\
                   size=N/A time=00:00:03.00\n\
                   [silencedetect @ 0x1] silence_start: 2.5\n\
                   [silencedetect @ 0x1] silence_end: 2.9 | silence_duration: 0.4\n\
                   [silencedetect @ 0x1] silence_start: 3.8\n";
        assert_eq!(parse_pauses(log), vec![(0.0, 0.21), (2.5, 2.9)]);
    }
    use serde_json::json;

    #[test]
    fn parses_audio_streams() {
        let v = json!({
            "streams": [{"codec_type": "audio", "codec_name": "pcm_s16le",
                         "sample_rate": "24000", "channels": 1, "duration": "8.320000"}],
            "format": {"duration": "8.32"}
        });
        let info = parse_probe(&v).unwrap();
        assert_eq!(info.sample_rate, 24000);
        assert_eq!(info.channels, 1);
        assert!((info.duration_s - 8.32).abs() < 1e-6);
        assert!(parse_probe(&json!({"streams": [{"codec_type": "video"}]})).is_err());
    }

    #[test]
    fn parses_the_loudness_summary() {
        let log = "[Parsed_ebur128_0] t: 1.2 M: -20.1\n[Parsed_ebur128_0 @ 0x1] Summary:\n\n  \
                   Integrated loudness:\n    I:         -18.3 LUFS\n    Threshold: -28.4 LUFS\n\n  \
                   True peak:\n    Peak:       -3.2 dBFS\n";
        assert_eq!(parse_loudness(log), Some((-18.3, -3.2)));
        assert_eq!(parse_loudness("no summary"), None);
        let silent = "Summary:\n    I:         -inf LUFS\n    Peak:      -inf dBFS\n";
        assert_eq!(parse_loudness(silent), None);
    }

    #[test]
    fn waveform_of_a_real_tone() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("tone.wav");
        let ok = Command::new(tool("ffmpeg"))
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1.5",
            ])
            .arg(&wav)
            .status();
        if !ok.is_ok_and(|s| s.success()) {
            eprintln!("ffmpeg not available; skipping");
            return;
        }
        let info = probe(&wav).unwrap();
        assert!((info.duration_s - 1.5).abs() < 0.05);
        let (lufs, peak) = loudness(&wav).unwrap();
        assert!((-30.0..0.0).contains(&lufs) && peak < 0.5, "{lufs} {peak}");
        let img = waveform(&wav, 400, 100).unwrap();
        assert_eq!((img.width(), img.height()), (400, 100));
        let px = img.to_rgba8();
        assert!(px.pixels().any(|p| p.0[2] > 200), "the wave is drawn");
    }
}
