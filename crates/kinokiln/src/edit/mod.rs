//! Assembling finished videos: a timeline of clips, sound, captions and text, rendered
//! with ffmpeg (hardware H.264 encoding). Text is drawn here, not by ffmpeg, so the
//! render works with any ffmpeg build.

pub mod captions;
pub mod ffmpeg;
pub mod overlay;
pub mod plan;
pub mod text;
pub mod timeline;

pub use timeline::Timeline;

/// "#rgb", "#rrggbb", "#rrggbbaa" or a colour name, as RGBA.
pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().to_ascii_lowercase();
    let named = match s.as_str() {
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "yellow" => Some([255, 222, 50, 255]),
        "red" => Some([235, 50, 50, 255]),
        "green" => Some([60, 200, 90, 255]),
        "blue" => Some([50, 110, 240, 255]),
        "orange" => Some([255, 150, 30, 255]),
        "pink" => Some([255, 105, 180, 255]),
        "purple" => Some([150, 80, 220, 255]),
        "cyan" => Some([40, 210, 230, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "transparent" | "none" => Some([0, 0, 0, 0]),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let hex = s.strip_prefix('#').or_else(|| s.strip_prefix("0x"))?;
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    let nib = |i: usize| {
        u8::from_str_radix(hex.get(i..i + 1)?, 16)
            .ok()
            .map(|v| v * 17)
    };
    match hex.len() {
        3 => Some([nib(0)?, nib(1)?, nib(2)?, 255]),
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(parse_color("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_color("#101820"), Some([16, 24, 32, 255]));
        assert_eq!(parse_color("#00000080"), Some([0, 0, 0, 128]));
        assert_eq!(parse_color("White"), Some([255, 255, 255, 255]));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("mauve"), None);
    }
}
