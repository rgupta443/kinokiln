//! ffmpeg command lines for a plan, in two passes:
//! 1. the sound: every source trimmed, levelled, faded, ducked under voice and mixed to
//!    a float WAV, which is then measured so the final mix can be set to a loudness;
//! 2. the picture: every clip fitted to the frame, joined with cuts or transitions, the
//!    text layer laid on top, encoded with the mixed sound.
//!
//! Pure string building, so the graphs are unit tested; `render` runs them.

use std::fmt::Write as _;
use std::path::Path;

use super::plan::{Fit, Motion, Plan, PlannedAudio, Visual};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    /// Apple's hardware H.264 encoder.
    VideoToolbox,
    /// Software fallback.
    X264,
}

fn num(x: f64) -> String {
    let s = format!("{x:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

fn hex(c: [u8; 4]) -> String {
    format!("0x{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn atempo(speed: f64) -> String {
    let mut parts = Vec::new();
    let mut s = speed;
    while s > 2.0 {
        parts.push("atempo=2".to_string());
        s /= 2.0;
    }
    while s < 0.5 {
        parts.push("atempo=0.5".to_string());
        s /= 0.5;
    }
    if (s - 1.0).abs() > 1e-6 {
        parts.push(format!("atempo={}", num(s)));
    }
    parts.join(",")
}

/// Gain curve that lowers a track by `duck_db` while voice plays: ramps down 0.3 s before
/// each voice span and back up over 0.5 s after it. `t` is the track's own time.
fn duck_expr(spans: &[(f64, f64)], start: f64, dur: f64, duck_db: f64) -> Option<String> {
    let terms: Vec<String> = spans
        .iter()
        .map(|(a, b)| (a - start, b - start))
        .filter(|(a, b)| *b + 0.5 > 0.0 && *a - 0.3 < dur)
        .map(|(a, b)| {
            format!(
                "min(clip((t-{})/0.3,0,1),clip(({}-t)/0.5,0,1))",
                num(a - 0.3),
                num(b + 0.5)
            )
        })
        .collect();
    let mut expr = terms.first()?.clone();
    for t in &terms[1..] {
        expr = format!("max({expr},{t})");
    }
    Some(format!(
        "volume=volume='pow(10,-{}*{expr}/20)':eval=frame",
        num(duck_db)
    ))
}

fn audio_chain(a: &PlannedAudio, input: usize, label: &str, plan: &Plan) -> String {
    let mut f = vec![
        format!("[{input}:a]aresample=48000"),
        "aformat=sample_fmts=fltp:channel_layouts=stereo".into(),
        format!("atrim=start={}:duration={}", num(a.in_s), num(a.src_s)),
        "asetpts=PTS-STARTPTS".into(),
    ];
    let tempo = atempo(a.speed);
    if !tempo.is_empty() {
        f.push(tempo);
    }
    if a.looped {
        let samples = (a.src_s / a.speed * 48000.0).round().max(1.0) as u64;
        f.push(format!("aloop=loop=-1:size={samples}"));
        f.push("asetpts=N/SR/TB".into());
    }
    f.push(format!("atrim=duration={}", num(a.dur_s)));
    f.push(format!(
        "volume={}dB",
        num((a.gain_db * 100.0).round() / 100.0)
    ));
    f.push(format!("afade=t=in:d={}", num(a.fade_in_s)));
    f.push(format!(
        "afade=t=out:st={}:d={}",
        num((a.dur_s - a.fade_out_s).max(0.0)),
        num(a.fade_out_s)
    ));
    if a.ducked
        && let Some(d) = duck_expr(&plan.voice_spans, a.start_s, a.dur_s, plan.duck_db)
    {
        f.push(d);
    }
    f.push(format!(
        "adelay=delays={}:all=1{label}",
        (a.start_s * 1000.0).round() as u64
    ));
    f.join(",")
}

/// Pass 1: mix every sound into a 48 kHz float WAV exactly as long as the video.
pub fn audio_mix_args(plan: &Plan, out: &Path) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error", "-y"]
        .map(String::from)
        .to_vec();
    args.extend([
        "-f".into(),
        "lavfi".into(),
        "-t".into(),
        num(plan.total_s),
        "-i".into(),
        "anullsrc=r=48000:cl=stereo".into(),
    ]);
    let mut graph = String::new();
    let mut labels = vec!["[0:a]".to_string()];
    for (k, a) in plan.audio.iter().enumerate() {
        args.extend(["-vn".into(), "-i".into(), a.path.clone()]);
        let label = format!("[s{k}]");
        let _ = write!(graph, "{};", audio_chain(a, k + 1, &label, plan));
        labels.push(label);
    }
    let _ = write!(
        graph,
        "{}amix=inputs={}:normalize=0:dropout_transition=0:duration=first",
        labels.concat(),
        labels.len()
    );
    if plan.fade_in_s > 0.0 {
        let _ = write!(graph, ",afade=t=in:d={}", num(plan.fade_in_s));
    }
    if plan.fade_out_s > 0.0 {
        let _ = write!(
            graph,
            ",afade=t=out:st={}:d={}",
            num(plan.total_s - plan.fade_out_s),
            num(plan.fade_out_s)
        );
    }
    let _ = write!(graph, ",atrim=duration={}[mix]", num(plan.total_s));
    args.extend([
        "-filter_complex".into(),
        graph,
        "-map".into(),
        "[mix]".into(),
        "-c:a".into(),
        "pcm_f32le".into(),
        out.to_string_lossy().into_owned(),
    ]);
    args
}

#[allow(clippy::too_many_arguments)]
fn fit(
    src: &str,
    dst: &str,
    w: u32,
    h: u32,
    fit: Fit,
    crop_at: (f64, f64),
    bg: [u8; 4],
    tag: &str,
) -> String {
    let cover = format!(
        "scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,\
         crop={w}:{h}:(iw-{w})*{}:(ih-{h})*{}",
        num(crop_at.0),
        num(crop_at.1)
    );
    let inside = format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
    );
    match fit {
        Fit::Cover => format!("{src}{cover}{dst}"),
        Fit::Contain => format!(
            "{src}{inside},pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color={}{dst}",
            hex(bg)
        ),
        Fit::Blur => {
            let r = (w.min(h) / 30).max(4);
            format!(
                "{src}split[{tag}a][{tag}b];[{tag}a]{cover},boxblur={r}:2,eq=brightness=-0.06[{tag}bg];\
                 [{tag}b]{inside}[{tag}fg];[{tag}bg][{tag}fg]overlay=(W-w)/2:(H-h)/2{dst}"
            )
        }
    }
}

fn zoompan(m: Motion, frames: u64, focus: (f64, f64)) -> String {
    let n = num((frames.max(2) - 1) as f64);
    // Eased at both ends (half a cosine), so a move starts and lands softly.
    let p = format!("(0.5-0.5*cos(PI*on/{n}))");
    // Zooms close in on the focus point; pans move along one axis and keep it on the other.
    let fx = format!("max(0,min(iw-iw/zoom,iw*{}-iw/zoom/2))", num(focus.0));
    let fy = format!("max(0,min(ih-ih/zoom,ih*{}-ih/zoom/2))", num(focus.1));
    let (z, x, y) = match m {
        Motion::None => ("1".to_string(), "0".to_string(), "0".to_string()),
        Motion::ZoomIn => (format!("1+0.12*{p}"), fx, fy),
        Motion::ZoomOut => (format!("1.12-0.12*{p}"), fx, fy),
        Motion::PushIn => (format!("1+0.35*{p}"), fx, fy),
        Motion::PullOut => (format!("1.35-0.35*{p}"), fx, fy),
        Motion::PanLeft => ("1.12".into(), format!("(iw-iw/zoom)*(1-{p})"), fy),
        Motion::PanRight => ("1.12".into(), format!("(iw-iw/zoom)*{p}"), fy),
        Motion::PanUp => ("1.12".into(), fx, format!("(ih-ih/zoom)*(1-{p})")),
        Motion::PanDown => ("1.12".into(), fx, format!("(ih-ih/zoom)*{p}")),
    };
    format!("zoompan=z='{z}':x='{x}':y='{y}':d={frames}")
}

fn bitrate(plan: &Plan) -> u64 {
    let bits = plan.width as f64 * plan.height as f64 * plan.fps * 0.15;
    (bits as u64).clamp(2_000_000, 40_000_000)
}

/// Pass 2: the picture, the text layer and the mixed sound (raised or lowered by
/// `gain_db` and limited to -2 dBFS, leaving room for AAC overshoot on sharp consonants), encoded to MP4.
pub fn video_args(
    plan: &Plan,
    mix: &Path,
    text: Option<&Path>,
    gain_db: f64,
    out: &Path,
    encoder: Encoder,
) -> Vec<String> {
    let (w, h, fps) = (plan.width, plan.height, num(plan.fps));
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error", "-y"]
        .map(String::from)
        .to_vec();
    let mut g = String::new();
    let norm = format!("fps={fps},settb=AVTB");
    for (i, c) in plan.clips.iter().enumerate() {
        let tag = format!("c{i}");
        match &c.visual {
            Visual::Video { path } => {
                args.extend([
                    "-ss".into(),
                    num(c.in_s),
                    "-t".into(),
                    num(c.src_s + 0.5),
                    "-an".into(),
                    "-i".into(),
                    path.clone(),
                ]);
                let _ = write!(
                    g,
                    "[{i}:v]setpts=(PTS-STARTPTS)/{},fps={fps}[{tag}in];",
                    num(c.speed)
                );
                let _ = write!(
                    g,
                    "{};",
                    fit(
                        &format!("[{tag}in]"),
                        &format!("[{tag}fit]"),
                        w,
                        h,
                        c.fit,
                        c.crop_at,
                        plan.background,
                        &tag
                    )
                );
                let _ = write!(
                    g,
                    "[{tag}fit]setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=2,\
                     trim=end_frame={},setpts=PTS-STARTPTS,{norm}[v{i}];",
                    c.frames
                );
            }
            Visual::Image { path } => {
                args.extend(["-i".into(), path.clone()]);
                // Fit at 3x so the slow move is sub-pixel smooth.
                let k = if c.motion == Motion::None { 1 } else { 3 };
                let _ = write!(
                    g,
                    "{};",
                    fit(
                        &format!("[{i}:v]"),
                        &format!("[{tag}fit]"),
                        w * k,
                        h * k,
                        c.fit,
                        c.crop_at,
                        plan.background,
                        &tag
                    )
                );
                let _ = write!(
                    g,
                    "[{tag}fit]{}:s={w}x{h}:fps={fps},setsar=1,format=yuv420p,\
                     trim=end_frame={},setpts=PTS-STARTPTS,{norm}[v{i}];",
                    zoompan(c.motion, c.frames, c.focus),
                    c.frames
                );
            }
            Visual::Color(col) => {
                args.extend([
                    "-f".into(),
                    "lavfi".into(),
                    "-i".into(),
                    format!(
                        "color=c={}:s={w}x{h}:r={fps}:d={}",
                        hex(*col),
                        num(c.dur_s + 0.5)
                    ),
                ]);
                let _ = write!(
                    g,
                    "[{i}:v]format=yuv420p,setsar=1,trim=end_frame={},setpts=PTS-STARTPTS,{norm}[v{i}];",
                    c.frames
                );
            }
        }
    }
    let mut acc = "v0".to_string();
    for (i, c) in plan.clips.iter().enumerate().skip(1) {
        let join = match &c.transition {
            None => "concat=n=2:v=1:a=0".to_string(),
            Some((t, d)) => format!(
                "xfade=transition={t}:duration={}:offset={}",
                num(*d),
                num(c.start_s)
            ),
        };
        let _ = write!(g, "[{acc}][v{i}]{join},{norm}[j{i}];");
        acc = format!("j{i}");
    }
    let mut tail = Vec::new();
    if plan.fade_in_s > 0.0 {
        tail.push(format!("fade=t=in:st=0:d={}", num(plan.fade_in_s)));
    }
    if plan.fade_out_s > 0.0 {
        tail.push(format!(
            "fade=t=out:st={}:d={}",
            num(plan.total_s - plan.fade_out_s),
            num(plan.fade_out_s)
        ));
    }
    let mut next_input = plan.clips.len();
    if let Some(list) = text {
        args.extend([
            "-f".into(),
            "concat".into(),
            "-safe".into(),
            "0".into(),
            "-i".into(),
            list.to_string_lossy().into_owned(),
        ]);
        let pre = if tail.is_empty() {
            String::new()
        } else {
            format!(",{}", tail.join(","))
        };
        let _ = write!(
            g,
            "[{acc}]null{pre}[pre];[{next_input}:v]format=rgba,settb=AVTB[txt];\
             [pre][txt]overlay=0:0:eof_action=pass:format=auto[ov];"
        );
        acc = "ov".into();
        tail.clear();
        next_input += 1;
    }
    tail.push("format=yuv420p".into());
    tail.push(format!("trim=end_frame={}", plan.total_frames));
    tail.push("setpts=PTS-STARTPTS".into());
    let _ = write!(g, "[{acc}]{}[vout];", tail.join(","));

    args.extend(["-i".into(), mix.to_string_lossy().into_owned()]);
    let _ = write!(
        g,
        "[{next_input}:a]volume={}dB,alimiter=limit=0.79:level=0:latency=1,atrim=duration={}[aout]",
        num((gain_db * 100.0).round() / 100.0),
        num(plan.total_s)
    );

    args.extend([
        "-filter_complex".into(),
        g,
        "-map".into(),
        "[vout]".into(),
        "-map".into(),
        "[aout]".into(),
    ]);
    let br = bitrate(plan);
    match encoder {
        Encoder::VideoToolbox => args.extend([
            "-c:v".into(),
            "h264_videotoolbox".into(),
            "-b:v".into(),
            br.to_string(),
            "-maxrate".into(),
            (br * 3 / 2).to_string(),
            "-bufsize".into(),
            (br * 2).to_string(),
            "-profile:v".into(),
            "high".into(),
        ]),
        Encoder::X264 => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "18"].map(String::from))
        }
    }
    args.extend(
        [
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-ar",
            "48000",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:1",
            "-nostats",
        ]
        .map(String::from),
    );
    args.extend([
        "-t".into(),
        num(plan.total_s),
        out.to_string_lossy().into_owned(),
    ]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::plan::{PlannedClip, Role};

    fn plan() -> Plan {
        let clip = |visual, start_s: f64, transition| PlannedClip {
            asset: Some("a".into()),
            visual,
            in_s: 0.5,
            src_s: 2.0,
            speed: 1.0,
            start_s,
            dur_s: 2.0,
            frames: 60,
            transition,
            fit: Fit::Blur,
            crop_at: (0.5, 0.5),
            focus: (0.5, 0.5),
            motion: Motion::None,
        };
        Plan {
            width: 1080,
            height: 1920,
            fps: 30.0,
            total_s: 5.5,
            total_frames: 165,
            clips: vec![
                clip(
                    Visual::Video {
                        path: "/v.mp4".into(),
                    },
                    0.0,
                    None,
                ),
                PlannedClip {
                    motion: Motion::ZoomIn,
                    fit: Fit::Cover,
                    ..clip(
                        Visual::Image {
                            path: "/i.png".into(),
                        },
                        1.5,
                        Some(("fade".into(), 0.5)),
                    )
                },
                clip(Visual::Color([16, 24, 32, 255]), 3.5, None),
            ],
            audio: vec![PlannedAudio {
                asset: "m".into(),
                path: "/m.wav".into(),
                role: Role::Music,
                start_s: 0.0,
                in_s: 0.0,
                src_s: 4.0,
                speed: 1.0,
                dur_s: 5.5,
                looped: true,
                gain_db: -2.0,
                fade_in_s: 0.01,
                fade_out_s: 1.5,
                ducked: true,
            }],
            voice_spans: vec![(1.0, 3.0)],
            duck_db: 12.0,
            loudness_lufs: -14.0,
            fade_in_s: 0.0,
            fade_out_s: 0.5,
            background: [0, 0, 0, 255],
            warnings: vec![],
        }
    }

    #[test]
    fn numbers_and_tempo() {
        assert_eq!(num(2.0), "2");
        assert_eq!(num(0.125), "0.125");
        assert_eq!(num(-0.0), "0");
        assert_eq!(atempo(1.0), "");
        assert_eq!(atempo(4.0), "atempo=2,atempo=2");
        assert_eq!(atempo(0.25), "atempo=0.5,atempo=0.5");
    }

    #[test]
    fn audio_graph_levels_loops_and_ducks() {
        let args = audio_mix_args(&plan(), Path::new("/tmp/mix.wav"));
        let g = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(g.contains("aloop=loop=-1:size=192000"), "{g}");
        assert!(g.contains("volume=-2dB"));
        assert!(g.contains("afade=t=out:st=4:d=1.5"));
        assert!(
            g.contains("min(clip((t-0.7)/0.3,0,1),clip((3.5-t)/0.5,0,1))"),
            "{g}"
        );
        assert!(g.contains("amix=inputs=2:normalize=0"));
        assert!(g.contains("afade=t=out:st=5:d=0.5"));
        assert!(args.ends_with(&["pcm_f32le".into(), "/tmp/mix.wav".into()]));
    }

    #[test]
    fn video_graph_fits_moves_joins_and_overlays() {
        let args = video_args(
            &plan(),
            Path::new("/m.wav"),
            Some(Path::new("/t/text.ffconcat")),
            3.5,
            Path::new("/o.mp4"),
            Encoder::VideoToolbox,
        );
        let g = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(g.contains("boxblur=36:2"), "blur fit on the video");
        assert!(
            g.contains("scale=3240:5760"),
            "image fitted at 3x for the move"
        );
        assert!(
            g.contains("zoompan=z='1+0.12*(0.5-0.5*cos(PI*on/59))':x='max(0,min(iw-iw/zoom,iw*0.5-iw/zoom/2))'"),
            "{g}"
        );
        assert!(g.contains("crop=3240:5760:(iw-3240)*0.5:(ih-5760)*0.5"));
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=1.5"));
        assert!(g.contains("[j1][v2]concat=n=2"));
        assert!(g.contains("fade=t=out:st=5:d=0.5"));
        assert!(g.contains("[3:v]format=rgba"), "text layer is input 3");
        assert!(g.contains("[4:a]volume=3.5dB,alimiter"));
        assert!(g.contains("trim=end_frame=165"));
        let i = args.iter().position(|a| a == "-ss").unwrap();
        assert_eq!(args[i + 1], "0.5");
        assert!(args.contains(&"h264_videotoolbox".to_string()));
        assert!(args.contains(&"color=c=0x101820:s=1080x1920:r=30:d=2.5".to_string()));
    }
}
