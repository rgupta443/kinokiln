//! Turning a timeline into exact positions: output size and frame rate, where each clip
//! starts and ends (frame-accurate, transitions overlapping), every sound with its level,
//! and when music ducks under voice. Pure, so it is tested without ffmpeg and used both
//! to validate a request when it is submitted and to render it.

use std::collections::HashMap;

use super::parse_color;
use super::timeline::{AudioTrack, Clip, Timeline};

/// What the planner needs to know about an input asset.
#[derive(Debug, Clone, Default)]
pub struct SourceInfo {
    /// image, video or audio.
    pub kind: String,
    pub path: String,
    pub duration_s: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub has_audio: bool,
    pub loudness_lufs: Option<f64>,
    /// Made by a music engine (its default role is music).
    pub music: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Visual {
    Video { path: String },
    Image { path: String },
    Color([u8; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Cover,
    Contain,
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    None,
    ZoomIn,
    ZoomOut,
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
    PushIn,
    PullOut,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedClip {
    pub asset: Option<String>,
    pub visual: Visual,
    /// Part of a video read: from `in_s`, `src_s` seconds of source.
    pub in_s: f64,
    pub src_s: f64,
    pub speed: f64,
    /// Place on the timeline.
    pub start_s: f64,
    pub dur_s: f64,
    pub frames: u64,
    /// xfade transition into this clip and its length.
    pub transition: Option<(String, f64)>,
    pub fit: Fit,
    /// Where a cover crop sits, 0-1 across and down the room it can slide in.
    pub crop_at: (f64, f64),
    /// Where the subject lands in the output frame (0-1), which zooms close in on.
    pub focus: (f64, f64),
    pub motion: Motion,
}

/// Place a cover crop so the subject at `f` (0-1 of the source) is as central as the
/// picture allows, and say where the subject then sits in the frame.
fn frame_subject(
    fit: Fit,
    f: (f64, f64),
    src: Option<(u32, u32)>,
    out: (u32, u32),
) -> ((f64, f64), (f64, f64)) {
    let Some((sw, sh)) = src.filter(|(w, h)| *w > 0 && *h > 0) else {
        return ((0.5, 0.5), f);
    };
    let (sw, sh, w, h) = (sw as f64, sh as f64, out.0 as f64, out.1 as f64);
    match fit {
        Fit::Cover => {
            let s = (w / sw).max(h / sh);
            let axis = |f: f64, size: f64, out: f64| {
                let room = size - out;
                if room < 0.5 {
                    return (0.5, f);
                }
                let start = (f * size - out / 2.0).clamp(0.0, room);
                (start / room, ((f * size - start) / out).clamp(0.0, 1.0))
            };
            let (cx, fx) = axis(f.0, sw * s, w);
            let (cy, fy) = axis(f.1, sh * s, h);
            ((cx, cy), (fx, fy))
        }
        Fit::Contain | Fit::Blur => {
            let s = (w / sw).min(h / sh);
            let (iw, ih) = (sw * s, sh * s);
            (
                (0.5, 0.5),
                (
                    ((w - iw) / 2.0 + f.0 * iw) / w,
                    ((h - ih) / 2.0 + f.1 * ih) / h,
                ),
            )
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Voice,
    Music,
    Sfx,
    /// A video clip's own sound.
    Clip,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Voice => "voice",
            Role::Music => "music",
            Role::Sfx => "sfx",
            Role::Clip => "clip",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedAudio {
    pub asset: String,
    pub path: String,
    pub role: Role,
    pub start_s: f64,
    pub in_s: f64,
    /// Seconds of source used per pass.
    pub src_s: f64,
    pub speed: f64,
    /// Length on the timeline.
    pub dur_s: f64,
    pub looped: bool,
    pub gain_db: f64,
    pub fade_in_s: f64,
    pub fade_out_s: f64,
    /// Drops by `duck_db` while a voice track plays.
    pub ducked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub total_s: f64,
    pub total_frames: u64,
    pub clips: Vec<PlannedClip>,
    pub audio: Vec<PlannedAudio>,
    /// Timeline spans where a voice plays (merged), for ducking.
    pub voice_spans: Vec<(f64, f64)>,
    pub duck_db: f64,
    pub loudness_lufs: f64,
    pub fade_in_s: f64,
    pub fade_out_s: f64,
    pub background: [u8; 4],
    pub warnings: Vec<String>,
}

/// Where speech that may be captioned sits on the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSource {
    pub asset: String,
    pub start_s: f64,
    pub in_s: f64,
    pub src_s: f64,
    pub speed: f64,
    /// Words after this timeline time are not heard (the track was cut).
    pub end_s: f64,
}

pub const MAX_CLIPS: usize = 200;
pub const MAX_TOTAL_S: f64 = 600.0;
/// Automatic level of voice, music and clip sound before the final mix is normalised.
const LEVEL_LUFS: f64 = -16.0;

const TRANSITIONS: &[(&str, &str)] = &[
    ("dissolve", "fade"),
    ("crossfade", "fade"),
    ("fade", "fadeblack"),
    ("fade_black", "fadeblack"),
    ("fade_white", "fadewhite"),
    ("wipe_left", "wipeleft"),
    ("wipe_right", "wiperight"),
    ("wipe_up", "wipeup"),
    ("wipe_down", "wipedown"),
    ("slide_left", "slideleft"),
    ("slide_right", "slideright"),
    ("slide_up", "slideup"),
    ("slide_down", "slidedown"),
    ("zoom", "zoomin"),
];

/// The request's name for an ffmpeg transition, for reports.
pub fn transition_name(xfade: &str) -> &str {
    TRANSITIONS
        .iter()
        .find(|(_, v)| *v == xfade)
        .map_or(xfade, |(k, _)| k)
}

/// "center", "left", "top_right", ... or "x,y" with each 0-1.
pub fn parse_focus(f: &str) -> Option<(f64, f64)> {
    let named = match f.trim() {
        "center" | "centre" | "middle" => Some((0.5, 0.5)),
        "left" => Some((0.0, 0.5)),
        "right" => Some((1.0, 0.5)),
        "top" => Some((0.5, 0.0)),
        "bottom" => Some((0.5, 1.0)),
        "top_left" => Some((0.0, 0.0)),
        "top_right" => Some((1.0, 0.0)),
        "bottom_left" => Some((0.0, 1.0)),
        "bottom_right" => Some((1.0, 1.0)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let (x, y) = f.split_once(',')?;
    let (x, y): (f64, f64) = (x.trim().parse().ok()?, y.trim().parse().ok()?);
    ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
}

pub fn parse_aspect(a: &str) -> Option<f64> {
    let (w, h) = a.trim().split_once([':', 'x', '/'])?;
    let (w, h): (f64, f64) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w > 0.0 && h > 0.0 && (0.2..=5.0).contains(&(w / h))).then_some(w / h)
}

fn even(x: f64) -> u32 {
    ((x / 2.0).round() as u32).max(1) * 2
}

/// Output size for an aspect ratio (width / height) and short side.
pub fn output_size(ratio: f64, short: u32) -> (u32, u32) {
    let short = short.clamp(240, 2160) as f64;
    if ratio >= 1.0 {
        (even((short * ratio).min(3840.0)), even(short))
    } else {
        (even(short), even((short / ratio).min(3840.0)))
    }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

pub fn plan(t: &Timeline, sources: &HashMap<String, SourceInfo>) -> Result<Plan, String> {
    if t.clips.is_empty() {
        return Err("the timeline needs at least one clip".into());
    }
    if t.clips.len() > MAX_CLIPS {
        return Err(format!("at most {MAX_CLIPS} clips"));
    }
    let src = |id: &str| -> Result<&SourceInfo, String> {
        sources
            .get(id)
            .ok_or_else(|| format!("asset {id} not found"))
    };
    let mut warnings = Vec::new();

    // Size: the requested aspect, else the first clip with a picture.
    let ratio = match &t.aspect {
        Some(a) => parse_aspect(a)
            .ok_or_else(|| format!("aspect {a:?} is not a ratio like 9:16, 16:9, 1:1 or 4:5"))?,
        None => t
            .clips
            .iter()
            .filter_map(|c| c.asset.as_deref())
            .filter_map(|id| sources.get(id))
            .find_map(|s| match (s.width, s.height) {
                (Some(w), Some(h)) if w > 0 && h > 0 => Some(w as f64 / h as f64),
                _ => None,
            })
            .unwrap_or(16.0 / 9.0),
    };
    let (width, height) = output_size(ratio, t.resolution.unwrap_or(1080));
    let fps = match t.fps {
        Some(f) if (10.0..=60.0).contains(&f) => f,
        Some(f) => return Err(format!("fps {f} is outside 10-60")),
        None => t
            .clips
            .iter()
            .filter_map(|c| c.asset.as_deref())
            .filter_map(|id| sources.get(id))
            .find(|s| s.kind == "video")
            .and_then(|s| s.fps)
            .filter(|f| (10.0..=60.0).contains(f))
            .map(round3)
            .unwrap_or(30.0),
    };
    let frames_of = |d: f64| ((d * fps).round() as u64).max(1);
    let background = match &t.background {
        Some(c) => parse_color(c).ok_or_else(|| format!("unknown colour {c:?}"))?,
        None => [0, 0, 0, 255],
    };
    let mut fade_in_s = t.fade_in_s.unwrap_or(0.0).max(0.0);
    let fade_out_s = t.fade_out_s.unwrap_or(0.0).max(0.0);

    // Picture track.
    let mut clips: Vec<PlannedClip> = Vec::new();
    let mut clip_sounds: Vec<(usize, &Clip, &SourceInfo)> = Vec::new();
    for (i, c) in t.clips.iter().enumerate() {
        let n = i + 1;
        let (visual, info) = match (&c.asset, &c.color) {
            (Some(_), Some(_)) => return Err(format!("clip {n}: give asset or color, not both")),
            (None, None) => return Err(format!("clip {n}: needs an asset or a color")),
            (None, Some(col)) => (
                Visual::Color(
                    parse_color(col).ok_or_else(|| format!("clip {n}: unknown colour {col:?}"))?,
                ),
                None,
            ),
            (Some(id), None) => {
                let s = src(id)?;
                let v = match s.kind.as_str() {
                    "video" => Visual::Video {
                        path: s.path.clone(),
                    },
                    "image" => Visual::Image {
                        path: s.path.clone(),
                    },
                    k => {
                        return Err(format!(
                            "clip {n}: {id} is {k}; clips are videos, images or colour cards \
                             (put sound in `audio`)"
                        ));
                    }
                };
                (v, Some(s))
            }
        };
        let speed = c.speed.unwrap_or(1.0);
        if !(0.25..=4.0).contains(&speed) {
            return Err(format!("clip {n}: speed {speed} is outside 0.25-4"));
        }
        let (in_s, src_s, dur) = match &visual {
            Visual::Video { .. } => {
                let len = info.and_then(|s| s.duration_s).unwrap_or(0.0);
                let in_s = c.in_s.unwrap_or(0.0);
                if in_s < 0.0 || in_s >= len - 0.04 {
                    return Err(format!(
                        "clip {n}: in_s {in_s} is outside the video (0-{len:.2} s)"
                    ));
                }
                let out = match (c.out_s, c.duration_s) {
                    (Some(o), _) => o.min(len),
                    (None, Some(d)) => (in_s + d * speed).min(len),
                    (None, None) => len,
                };
                if out - in_s < 0.04 {
                    return Err(format!("clip {n}: out_s must be after in_s"));
                }
                if c.duration_s.is_some_and(|d| in_s + d * speed > len + 0.05) {
                    warnings.push(format!(
                        "clip {n}: the video is only {len:.2} s long, so it plays for {:.2} s",
                        (len - in_s) / speed
                    ));
                }
                (in_s, out - in_s, (out - in_s) / speed)
            }
            _ => {
                if c.in_s.is_some() || c.out_s.is_some() || c.speed.is_some() {
                    return Err(format!(
                        "clip {n}: in_s, out_s and speed apply to videos; use duration_s"
                    ));
                }
                let d = c.duration_s.unwrap_or(3.0);
                if !(0.04..=MAX_TOTAL_S).contains(&d) {
                    return Err(format!("clip {n}: duration_s {d} is out of range"));
                }
                (0.0, d, d)
            }
        };
        let frames = frames_of(dur);
        let dur_s = frames as f64 / fps;

        let fit = match c.fit.as_deref().unwrap_or("cover") {
            "cover" | "crop" | "fill" => Fit::Cover,
            "contain" | "fit" | "letterbox" => Fit::Contain,
            "blur" => Fit::Blur,
            f => return Err(format!("clip {n}: fit {f:?} is not cover, contain or blur")),
        };
        let focus = match &c.focus {
            None => (0.5, 0.5),
            Some(f) => parse_focus(f).ok_or_else(|| {
                format!(
                    "clip {n}: focus {f:?} is not center, left, right, top, bottom, a corner \
                     (top_left, ...) or \"x,y\" between 0 and 1"
                )
            })?,
        };
        let dims = info.and_then(|s| Some((s.width?, s.height?)));
        let (crop_at, focus) = frame_subject(fit, focus, dims, (width, height));
        let motion = match (&visual, c.motion.as_deref()) {
            (Visual::Image { .. }, None) => Motion::ZoomIn,
            (Visual::Image { .. }, Some(m)) => match m {
                "none" | "still" => Motion::None,
                "zoom_in" => Motion::ZoomIn,
                "zoom_out" => Motion::ZoomOut,
                "pan_left" => Motion::PanLeft,
                "pan_right" => Motion::PanRight,
                "pan_up" => Motion::PanUp,
                "pan_down" => Motion::PanDown,
                "push_in" => Motion::PushIn,
                "pull_out" => Motion::PullOut,
                m => {
                    return Err(format!(
                        "clip {n}: motion {m:?} is not zoom_in, zoom_out, pan_left, pan_right, \
                         pan_up, pan_down, push_in, pull_out or none"
                    ));
                }
            },
            (_, Some(m)) if m != "none" => {
                return Err(format!("clip {n}: motion applies to images"));
            }
            _ => Motion::None,
        };

        let name = c.transition.as_deref().unwrap_or("cut");
        let xfade = if name == "cut" {
            None
        } else {
            Some(
                TRANSITIONS
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
                    .ok_or_else(|| {
                        let names: Vec<&str> = TRANSITIONS.iter().map(|(k, _)| *k).collect();
                        format!(
                            "clip {n}: transition {name:?} is not cut or {}",
                            names.join(", ")
                        )
                    })?,
            )
        };
        let wanted = c.transition_s.unwrap_or(0.5);
        let (start_s, transition) = match (clips.last(), xfade) {
            (_, None) => (clips.last().map_or(0.0, |p| p.start_s + p.dur_s), None),
            (None, Some(_)) => {
                // Nothing to cross into: the first clip fades in from black instead.
                fade_in_s = fade_in_s.max(wanted);
                (0.0, None)
            }
            (Some(p), Some(x)) => {
                // Each transition may use at most half of either clip, so a clip's incoming
                // and outgoing transitions never overlap.
                let max = p.dur_s.min(dur_s) / 2.0;
                let mut d = frames_of(wanted.max(1.0 / fps)) as f64 / fps;
                if d > max {
                    d = ((max * fps).floor().max(1.0)) / fps;
                    warnings.push(format!(
                        "clip {n}: the {name} transition was shortened to {d:.2} s to fit the clips"
                    ));
                }
                (p.start_s + p.dur_s - d, Some((x, d)))
            }
        };
        if let (Some(s), Visual::Video { .. }) = (info, &visual)
            && s.has_audio
            && !c.mute.unwrap_or(false)
        {
            clip_sounds.push((i, c, s));
        }
        clips.push(PlannedClip {
            asset: c.asset.clone(),
            visual,
            in_s,
            src_s,
            speed,
            start_s: round_frame(start_s, fps),
            dur_s,
            frames,
            transition,
            fit,
            crop_at,
            focus,
            motion,
        });
    }
    let last = clips.last().expect("non-empty");
    let total_s = round_frame(last.start_s + last.dur_s, fps);
    if total_s > MAX_TOTAL_S {
        return Err(format!(
            "the video would be {total_s:.0} s long; the limit is {MAX_TOTAL_S:.0} s"
        ));
    }
    let total_frames = (total_s * fps).round() as u64;
    if fade_in_s + fade_out_s > total_s {
        return Err("fade_in_s and fade_out_s are longer than the video".into());
    }

    let duck_db = t.duck_db.unwrap_or(12.0).clamp(0.0, 40.0);
    let level = |lufs: Option<f64>| lufs.map_or(0.0, |l| (LEVEL_LUFS - l).clamp(-20.0, 20.0));
    let mut audio = Vec::new();
    for (i, c, s) in clip_sounds {
        let pc = &clips[i];
        let fade_in = pc.transition.as_ref().map_or(0.01, |(_, d)| *d);
        let fade_out = clips
            .get(i + 1)
            .and_then(|n| n.transition.as_ref())
            .map_or(0.01, |(_, d)| *d);
        audio.push(PlannedAudio {
            asset: c.asset.clone().expect("video clip"),
            path: s.path.clone(),
            role: Role::Clip,
            start_s: pc.start_s,
            in_s: pc.in_s,
            src_s: pc.src_s,
            speed: pc.speed,
            dur_s: pc.dur_s,
            looped: false,
            gain_db: level(s.loudness_lufs) + c.volume_db.unwrap_or(0.0),
            fade_in_s: fade_in,
            fade_out_s: fade_out,
            ducked: true,
        });
    }
    for (i, a) in t.audio.iter().enumerate() {
        audio.push(plan_track(
            i + 1,
            a,
            src(&a.asset)?,
            total_s,
            &mut warnings,
            &level,
        )?);
    }

    // Spans of voice, merged across short pauses so music does not pump between sentences.
    let mut spans: Vec<(f64, f64)> = audio
        .iter()
        .filter(|a| a.role == Role::Voice)
        .map(|a| (a.start_s, a.start_s + a.dur_s))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut voice_spans: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match voice_spans.last_mut() {
            Some(last) if a - last.1 < 1.0 => last.1 = last.1.max(b),
            _ => voice_spans.push((a, b)),
        }
    }
    if voice_spans.is_empty() || duck_db == 0.0 {
        for a in &mut audio {
            a.ducked = false;
        }
    } else {
        for a in &mut audio {
            a.ducked = matches!(a.role, Role::Music | Role::Clip);
        }
    }

    Ok(Plan {
        width,
        height,
        fps,
        total_s,
        total_frames,
        clips,
        audio,
        voice_spans,
        duck_db,
        loudness_lufs: t.loudness_lufs.unwrap_or(-14.0).clamp(-30.0, -6.0),
        fade_in_s,
        fade_out_s,
        background,
        warnings,
    })
}

fn round_frame(t: f64, fps: f64) -> f64 {
    (t * fps).round() / fps
}

fn plan_track(
    n: usize,
    a: &AudioTrack,
    s: &SourceInfo,
    total_s: f64,
    warnings: &mut Vec<String>,
    level: &dyn Fn(Option<f64>) -> f64,
) -> Result<PlannedAudio, String> {
    let what = format!("audio {n} ({})", a.asset);
    if !(s.kind == "audio" || (s.kind == "video" && s.has_audio)) {
        return Err(format!("{what} has no sound"));
    }
    let role = match a.role.as_deref() {
        None if s.music => Role::Music,
        None => Role::Voice,
        Some("voice" | "voiceover" | "voice_over" | "dialogue") => Role::Voice,
        Some("music") => Role::Music,
        Some("sfx" | "effect" | "sound") => Role::Sfx,
        Some(r) => return Err(format!("{what}: role {r:?} is not voice, music or sfx")),
    };
    let len = s.duration_s.unwrap_or(0.0);
    let in_s = a.in_s.unwrap_or(0.0);
    let out = a.out_s.unwrap_or(len).min(len);
    if in_s < 0.0 || out - in_s < 0.05 {
        return Err(format!(
            "{what}: in_s/out_s leave nothing to play (the file is {len:.2} s)"
        ));
    }
    let start_s = a.start_s.unwrap_or(0.0);
    if start_s < 0.0 || start_s >= total_s {
        return Err(format!(
            "{what}: start_s {start_s} is outside the video (0-{total_s:.2} s)"
        ));
    }
    let src_s = out - in_s;
    let room = total_s - start_s;
    let looped = a.looped.unwrap_or(false);
    let dur_s = if looped { room } else { src_s.min(room) };
    let cut = !looped && src_s > room + 0.05;
    let mut fade_out = a.fade_out_s.unwrap_or(0.0);
    if cut {
        let over = src_s - room;
        if role == Role::Music {
            // Expected: longer music simply fades out with the picture.
            fade_out = fade_out.max(1.5_f64.min(dur_s / 2.0));
        } else {
            warnings.push(format!(
                "{what}: the {} runs {over:.1} s past the end of the video and is cut off; \
                 lengthen the clips or trim it",
                role.as_str()
            ));
        }
    }
    if !looped && role == Role::Music && src_s < room - 0.5 {
        warnings.push(format!(
            "{what}: the music ends {:.1} s before the video does (set loop, or make longer music)",
            room - src_s
        ));
    }
    let auto = if role == Role::Sfx {
        0.0
    } else {
        level(s.loudness_lufs)
    };
    Ok(PlannedAudio {
        asset: a.asset.clone(),
        path: s.path.clone(),
        role,
        start_s,
        in_s,
        src_s,
        speed: 1.0,
        dur_s,
        looped,
        gain_db: auto + a.volume_db.unwrap_or(0.0),
        fade_in_s: a.fade_in_s.unwrap_or(0.0).max(0.01).min(dur_s / 2.0),
        fade_out_s: fade_out.max(0.01).min(dur_s / 2.0),
        ducked: false,
    })
}

impl Plan {
    /// Where to find the words to caption: voice tracks, clips' own sound, or both.
    pub fn speech_sources(&self, from: &str) -> Vec<SpeechSource> {
        self.audio
            .iter()
            .filter(|a| match from {
                "voice" => a.role == Role::Voice,
                "clips" => a.role == Role::Clip,
                _ => matches!(a.role, Role::Voice | Role::Clip),
            })
            .map(|a| SpeechSource {
                asset: a.asset.clone(),
                start_s: a.start_s,
                in_s: a.in_s,
                src_s: a.src_s.min(a.dur_s * a.speed),
                speed: a.speed,
                end_s: a.start_s + a.dur_s,
            })
            .collect()
    }

    pub fn default_caption_source(&self) -> &'static str {
        if self.audio.iter().any(|a| a.role == Role::Voice) {
            "voice"
        } else {
            "clips"
        }
    }

    /// A short description for the asset and the result.
    pub fn summary(&self) -> serde_json::Value {
        use serde_json::json;
        let r2 = |x: f64| (x * 100.0).round() / 100.0;
        json!({
            "clips": self.clips.iter().map(|c| {
                let mut v = json!({
                    "start_s": r2(c.start_s),
                    "end_s": r2(c.start_s + c.dur_s),
                });
                match &c.visual {
                    Visual::Color(_) => v["color"] = json!(true),
                    _ => v["asset"] = json!(c.asset),
                }
                if let Some((t, d)) = &c.transition {
                    v["transition"] = json!(format!("{} {d:.2}s", transition_name(t)));
                }
                v
            }).collect::<Vec<_>>(),
            "audio": self.audio.iter().filter(|a| a.role != Role::Clip).map(|a| json!({
                "asset": a.asset,
                "role": a.role.as_str(),
                "start_s": r2(a.start_s),
                "end_s": r2(a.start_s + a.dur_s),
                "gain_db": (a.gain_db * 10.0).round() / 10.0,
                "ducked": a.ducked,
            })).collect::<Vec<_>>(),
            "voice_spans": self.voice_spans.iter().map(|(a, b)| [r2(*a), r2(*b)]).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::timeline::{AudioTrack, Clip, Timeline};

    fn sources() -> HashMap<String, SourceInfo> {
        let mut m = HashMap::new();
        m.insert(
            "v1".into(),
            SourceInfo {
                kind: "video".into(),
                path: "/v1.mp4".into(),
                duration_s: Some(5.0),
                width: Some(768),
                height: Some(1344),
                fps: Some(24.0),
                has_audio: true,
                loudness_lufs: Some(-24.0),
                music: false,
            },
        );
        m.insert(
            "img".into(),
            SourceInfo {
                kind: "image".into(),
                path: "/i.png".into(),
                width: Some(1024),
                height: Some(1024),
                ..Default::default()
            },
        );
        m.insert(
            "vo".into(),
            SourceInfo {
                kind: "audio".into(),
                path: "/vo.wav".into(),
                duration_s: Some(6.0),
                loudness_lufs: Some(-21.0),
                ..Default::default()
            },
        );
        m.insert(
            "mus".into(),
            SourceInfo {
                kind: "audio".into(),
                path: "/m.wav".into(),
                duration_s: Some(30.0),
                loudness_lufs: Some(-14.0),
                music: true,
                ..Default::default()
            },
        );
        m
    }

    fn clip(asset: &str) -> Clip {
        Clip {
            asset: Some(asset.into()),
            ..Default::default()
        }
    }

    #[test]
    fn sizes_from_aspect_or_first_clip() {
        assert_eq!(output_size(9.0 / 16.0, 1080), (1080, 1920));
        assert_eq!(output_size(16.0 / 9.0, 720), (1280, 720));
        assert_eq!(output_size(1.5, 1080), (1620, 1080));
        let t = Timeline {
            clips: vec![clip("v1")],
            ..Default::default()
        };
        let p = plan(&t, &sources()).unwrap();
        assert_eq!((p.width, p.height, p.fps), (1080, 1890, 24.0));
        assert!(parse_aspect("9:16").is_some() && parse_aspect("wide").is_none());
    }

    #[test]
    fn cuts_and_transitions_place_clips() {
        let mut second = clip("img");
        second.transition = Some("dissolve".into());
        second.transition_s = Some(0.5);
        second.duration_s = Some(2.0);
        let mut third = clip("v1");
        third.in_s = Some(1.0);
        third.out_s = Some(3.0);
        third.speed = Some(2.0);
        let t = Timeline {
            clips: vec![clip("v1"), second, third],
            aspect: Some("9:16".into()),
            fps: Some(30.0),
            ..Default::default()
        };
        let p = plan(&t, &sources()).unwrap();
        let c = &p.clips;
        assert_eq!((c[0].start_s, c[0].dur_s, c[0].frames), (0.0, 5.0, 150));
        assert_eq!(c[1].transition, Some(("fade".into(), 0.5)));
        assert_eq!(transition_name("fade"), "dissolve");
        assert_eq!(transition_name("fadeblack"), "fade");
        assert_eq!(parse_focus("top_left"), Some((0.0, 0.0)));
        assert_eq!(parse_focus("0.3, 0.6"), Some((0.3, 0.6)));
        assert_eq!(parse_focus("1.5,0"), None);
        // A 16:9 source in a 9:16 frame: a subject at 30% across is centred by the crop;
        // one at the far left leaves the crop at the edge and the subject left of centre.
        let (crop, f) = frame_subject(Fit::Cover, (0.3, 0.5), Some((1920, 1080)), (1080, 1920));
        assert!(
            (f.0 - 0.5).abs() < 1e-9 && crop.0 > 0.0 && crop.0 < 0.5,
            "{crop:?} {f:?}"
        );
        let (crop, f) = frame_subject(Fit::Cover, (0.05, 0.5), Some((1920, 1080)), (1080, 1920));
        assert_eq!(crop.0, 0.0);
        assert!(f.0 < 0.5);
        let (_, f) = frame_subject(Fit::Contain, (0.5, 0.5), Some((1920, 1080)), (1080, 1920));
        assert_eq!(f, (0.5, 0.5));
        assert!((c[1].start_s - 4.5).abs() < 1e-9);
        assert_eq!(c[1].motion, Motion::ZoomIn);
        // Cut after the image; 2 s of source at double speed is 1 s.
        assert!((c[2].start_s - 6.5).abs() < 1e-9 && (c[2].dur_s - 1.0).abs() < 1e-9);
        assert!((p.total_s - 7.5).abs() < 1e-9);
        assert_eq!(p.total_frames, 225);
        // Clip sound: both videos have audio; the second fades out under the dissolve.
        let sounds: Vec<_> = p.audio.iter().filter(|a| a.role == Role::Clip).collect();
        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0].fade_out_s, 0.5);
        assert_eq!(sounds[1].fade_in_s, 0.01);
        assert!(
            (sounds[0].gain_db - 8.0).abs() < 1e-9,
            "levelled from -24 to -16"
        );
    }

    #[test]
    fn long_transitions_are_shortened_and_first_becomes_fade_in() {
        let mut a = clip("img");
        a.duration_s = Some(1.0);
        a.transition = Some("fade".into());
        let mut b = clip("img");
        b.duration_s = Some(1.0);
        b.transition = Some("wipe_left".into());
        b.transition_s = Some(2.0);
        let t = Timeline {
            clips: vec![a, b],
            fps: Some(30.0),
            ..Default::default()
        };
        let p = plan(&t, &sources()).unwrap();
        assert_eq!(p.fade_in_s, 0.5);
        assert_eq!(p.clips[1].transition, Some(("wipeleft".into(), 0.5)));
        assert_eq!(p.warnings.len(), 1);
    }

    #[test]
    fn voice_ducks_music_and_overruns_are_reported() {
        let t = Timeline {
            clips: vec![clip("v1")],
            audio: vec![
                AudioTrack {
                    asset: "vo".into(),
                    start_s: Some(0.5),
                    ..Default::default()
                },
                AudioTrack {
                    asset: "mus".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let p = plan(&t, &sources()).unwrap();
        let vo = p.audio.iter().find(|a| a.role == Role::Voice).unwrap();
        let mus = p.audio.iter().find(|a| a.role == Role::Music).unwrap();
        assert!((vo.dur_s - 4.5).abs() < 1e-9, "cut at the video's end");
        assert!(mus.ducked && !vo.ducked);
        assert_eq!(mus.fade_out_s, 1.5);
        assert_eq!(p.voice_spans, vec![(0.5, 5.0)]);
        assert!((mus.gain_db + 2.0).abs() < 1e-9);
        assert!(
            p.warnings
                .iter()
                .any(|w| w.contains("voice runs 1.5 s past")),
            "{:?}",
            p.warnings
        );
        assert_eq!(p.warnings.len(), 1, "music running long just fades out");
        assert_eq!(p.default_caption_source(), "voice");
        let s = p.speech_sources("voice");
        assert_eq!((s[0].start_s, s[0].end_s), (0.5, 5.0));
    }

    #[test]
    fn rejects_bad_requests() {
        let s = sources();
        let bad = |t: Timeline| plan(&t, &s).unwrap_err();
        assert!(bad(Timeline::default()).contains("at least one clip"));
        assert!(
            bad(Timeline {
                clips: vec![clip("vo")],
                ..Default::default()
            })
            .contains("put sound in `audio`")
        );
        let mut c = clip("v1");
        c.in_s = Some(9.0);
        assert!(
            bad(Timeline {
                clips: vec![c],
                ..Default::default()
            })
            .contains("outside the video")
        );
        let mut c = clip("img");
        c.transition = Some("spin".into());
        let e = bad(Timeline {
            clips: vec![clip("img"), c],
            ..Default::default()
        });
        assert!(e.contains("dissolve"), "{e}");
        assert!(
            bad(Timeline {
                clips: vec![clip("img")],
                audio: vec![AudioTrack {
                    asset: "vo".into(),
                    start_s: Some(10.0),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .contains("outside the video")
        );
    }
}
