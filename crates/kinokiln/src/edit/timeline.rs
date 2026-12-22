//! The timeline a `video_assemble` request describes: clips played one after another,
//! audio laid over them, captions and text on top. Field docs become the MCP schema.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    /// The picture: clips (videos, images or colour cards) played one after another.
    pub clips: Vec<Clip>,
    /// Voice-overs, music and sound effects laid over the picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<AudioTrack>,
    /// Burned-in captions of what is said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captions: Option<Captions>,
    /// Titles, labels and calls to action on top of the picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<TextOverlay>,
    /// Output aspect ratio: 9:16, 16:9, 1:1, 4:5, ... Default: the first clip's shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<String>,
    /// Pixels on the short side (default 1080).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<u32>,
    /// Frames per second. Default: the first video clip's rate, else 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    /// Loudness of the final mix in LUFS (default -14, usual for social video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_lufs: Option<f64>,
    /// How far music (and clip sound) drops under voice-over, in dB (default 12; 0 = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck_db: Option<f64>,
    /// Fade in from black (picture and sound) at the start, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in_s: Option<f64>,
    /// Fade out to black (picture and sound) at the end, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out_s: Option<f64>,
    /// Colour behind `contain` clips (default black).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    /// A video or image: asset id or absolute path. Omit it for a colour card (`color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// A solid colour card instead of an asset: "#101820", "white".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Where to start in a video, in seconds (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_s: Option<f64>,
    /// Where to stop in a video, in seconds (default its end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_s: Option<f64>,
    /// How long it is on screen: images and colour cards default to 3 s; for a video it
    /// sets `out_s` from `in_s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    /// Playback speed of a video, 0.25-4 (default 1). Its sound keeps its pitch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// When the clip's shape differs from the output: cover (crop to fill, default),
    /// contain (whole clip with bars), blur (whole clip over a blurred copy of itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
    /// Where the subject is in the clip, so a cover crop keeps it: center (default), left,
    /// right, top, bottom, a corner (top_left, ...) or "x,y" from 0 to 1 ("0.3,0.4" = 30%
    /// across, 40% down). The crop centres it as far as the picture allows; zooms on
    /// images close in on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    /// Slow camera move over an image: zoom_in (default), zoom_out, pan_left, pan_right,
    /// pan_up, pan_down, push_in or pull_out (a stronger zoom, for a beat that matters) or
    /// none. Moves ease in and out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>,
    /// How this clip arrives after the previous one: cut (default), dissolve (cross-fade),
    /// fade (through black), fade_white, wipe_left, wipe_right, wipe_up, wipe_down,
    /// slide_left, slide_right, slide_up, slide_down, zoom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<String>,
    /// Transition length in seconds (default 0.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_s: Option<f64>,
    /// Level of the clip's own sound in dB, relative to the automatic level (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_db: Option<f64>,
    /// Drop the clip's own sound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioTrack {
    /// Audio, or a video whose sound to use: asset id or absolute path.
    pub asset: String,
    /// voice, music or sfx. Default: music for music_generate results, otherwise voice.
    /// Voice and music are levelled automatically and music ducks under voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// When it starts on the timeline, in seconds (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_s: Option<f64>,
    /// Where to start in the file, in seconds (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_s: Option<f64>,
    /// Where to stop in the file, in seconds (default its end).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_s: Option<f64>,
    /// Level in dB relative to the automatic level (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out_s: Option<f64>,
    /// Repeat it until the video ends (default false).
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looped: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Captions {
    /// Whose words: voice (the voice tracks; default when there are any), clips (the
    /// clips' own speech) or all. They are transcribed automatically when needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Captions written out instead of transcribed, with times on the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<CaptionLine>>,
    /// bold (big, outlined, the spoken word highlighted; default), clean (white with a
    /// soft shadow) or boxed (white on a dark box).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// bottom (default; above the app buttons on vertical video), center or top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    /// small, medium (default) or large.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// Most words on screen at once (default 3 for bold, 7 otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_words: Option<u32>,
    /// Colour of the word being spoken in the bold style (default yellow; "none" = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<String>,
    /// Text colour (default white).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// All capitals (default true for bold).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uppercase: Option<bool>,
    /// Corrections for misheard words, matched case-insensitively:
    /// {"blue lemon": "Lumen"}.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptionLine {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextOverlay {
    /// The text; "\n" breaks lines (long lines wrap by themselves).
    pub text: String,
    /// When it appears, in seconds (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_s: Option<f64>,
    /// When it disappears (default the end of the video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_s: Option<f64>,
    /// top, center (default), bottom, top_left, top_right, bottom_left or bottom_right.
    /// Top and bottom keep clear of the app buttons on vertical video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    /// small, medium (default), large or huge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// title (heavy, outlined; default), box (on a coloured box) or plain (soft shadow).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Text colour (default white).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Box colour for the box style (default black, slightly see-through).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_color: Option<String>,
}
