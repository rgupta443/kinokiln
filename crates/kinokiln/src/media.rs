//! Native media utilities: hashing, SIMD resize, thumbnails/previews, crop and resize.
//! Everything here runs in-process in the daemon (no model worker, no Python).

use std::fs::File;
use std::io::{BufReader, BufWriter, Read};
use std::path::Path;

use anyhow::{Context, bail};
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{IntoImageView, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageReader, RgbImage, RgbaImage};
use sha2::{Digest, Sha256};

pub const THUMB_MAX: u32 = 384;
pub const PREVIEW_MAX: u32 = 768;

pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// (kind, mime) from a file extension.
pub fn classify(path: &Path) -> Option<(&'static str, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "webp" => ("image", "image/webp"),
        "mp4" => ("video", "video/mp4"),
        "mov" => ("video", "video/quicktime"),
        "webm" => ("video", "video/webm"),
        "wav" => ("audio", "audio/wav"),
        "mp3" => ("audio", "audio/mpeg"),
        "flac" => ("audio", "audio/flac"),
        "m4a" => ("audio", "audio/mp4"),
        _ => return None,
    })
}

pub fn decode(path: &Path) -> anyhow::Result<DynamicImage> {
    ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("decoding {}", path.display()))
}

/// Resize to exactly `w`x`h` with fast_image_resize (Lanczos3, SIMD). Keeps alpha if present.
pub fn resize_exact(img: &DynamicImage, w: u32, h: u32) -> anyhow::Result<DynamicImage> {
    if w == 0 || h == 0 {
        bail!("target size must be non-zero");
    }
    let src = if img.color().has_alpha() {
        DynamicImage::ImageRgba8(img.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(img.to_rgb8())
    };
    let pixel_type = src
        .pixel_type()
        .context("unsupported pixel type for resize")?;
    let mut dst = FirImage::new(w, h, pixel_type);
    Resizer::new().resize(&src, &mut dst, None)?;
    let buf = dst.into_vec();
    Ok(if src.color().has_alpha() {
        DynamicImage::ImageRgba8(RgbaImage::from_raw(w, h, buf).context("resize buffer")?)
    } else {
        DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, buf).context("resize buffer")?)
    })
}

/// Fit within a `max`x`max` box, never upscaling.
pub fn fit_within(img: &DynamicImage, max: u32) -> anyhow::Result<DynamicImage> {
    let (w, h) = (img.width(), img.height());
    if w <= max && h <= max {
        return Ok(img.clone());
    }
    let scale = max as f64 / w.max(h) as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    resize_exact(img, nw, nh)
}

/// Write a JPEG that fits within `max`, flattening alpha onto white.
pub fn write_jpeg_fit(
    img: &DynamicImage,
    max: u32,
    quality: u8,
    dest: &Path,
) -> anyhow::Result<()> {
    let fitted = fit_within(img, max)?;
    let rgb = flatten_to_rgb(&fitted);
    let out = BufWriter::new(File::create(dest)?);
    JpegEncoder::new_with_quality(out, quality).encode_image(&rgb)?;
    Ok(())
}

fn flatten_to_rgb(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (dst, src) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = src[3] as u32;
        for c in 0..3 {
            dst[c] = ((src[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    rgb
}

/// Crop a rectangle. Coordinates are clamped to the image.
pub fn crop(img: &DynamicImage, x: u32, y: u32, w: u32, h: u32) -> anyhow::Result<DynamicImage> {
    if x >= img.width() || y >= img.height() {
        bail!(
            "crop origin ({x},{y}) is outside the {}x{} image",
            img.width(),
            img.height()
        );
    }
    let w = w.min(img.width() - x);
    let h = h.min(img.height() - y);
    if w == 0 || h == 0 {
        bail!("crop size must be non-zero");
    }
    Ok(img.crop_imm(x, y, w, h))
}

/// Resize given either an exact size, one side (aspect kept), or a scale factor.
pub fn resize_spec(
    img: &DynamicImage,
    width: Option<u32>,
    height: Option<u32>,
    scale: Option<f64>,
) -> anyhow::Result<DynamicImage> {
    let (w, h) = (img.width() as f64, img.height() as f64);
    let (nw, nh) = match (width, height, scale) {
        (Some(nw), Some(nh), _) => (nw as f64, nh as f64),
        (Some(nw), None, _) => (nw as f64, h * nw as f64 / w),
        (None, Some(nh), _) => (w * nh as f64 / h, nh as f64),
        (None, None, Some(s)) if s > 0.0 => (w * s, h * s),
        _ => bail!("resize needs width, height, or a positive scale"),
    };
    let (nw, nh) = (nw.round() as u32, nh.round() as u32);
    if nw > 16_384 || nh > 16_384 {
        bail!("{nw}x{nh} is too large (max 16384 per side)");
    }
    resize_exact(img, nw.max(1), nh.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32, alpha: bool) -> DynamicImage {
        if alpha {
            DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 100])
            }))
        } else {
            DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
                image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
            }))
        }
    }

    #[test]
    fn fit_within_keeps_aspect_and_never_upscales() {
        let img = gradient(1600, 900, false);
        let out = fit_within(&img, 768).unwrap();
        assert_eq!((out.width(), out.height()), (768, 432));
        let small = gradient(100, 50, false);
        assert_eq!(fit_within(&small, 768).unwrap().width(), 100);
    }

    #[test]
    fn resize_spec_variants() {
        let img = gradient(400, 200, true);
        let r = resize_spec(&img, Some(100), None, None).unwrap();
        assert_eq!((r.width(), r.height()), (100, 50));
        assert!(r.color().has_alpha());
        let r = resize_spec(&img, None, None, Some(0.5)).unwrap();
        assert_eq!((r.width(), r.height()), (200, 100));
        assert!(resize_spec(&img, None, None, None).is_err());
    }

    #[test]
    fn crop_clamps_and_rejects_outside() {
        let img = gradient(100, 100, false);
        let c = crop(&img, 50, 50, 500, 500).unwrap();
        assert_eq!((c.width(), c.height()), (50, 50));
        assert!(crop(&img, 100, 0, 10, 10).is_err());
    }

    #[test]
    fn jpeg_thumbnail_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jpg");
        write_jpeg_fit(&gradient(1000, 500, true), 384, 85, &p).unwrap();
        let back = decode(&p).unwrap();
        assert_eq!((back.width(), back.height()), (384, 192));
        let h1 = sha256_file(&p).unwrap();
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, sha256_file(&p).unwrap());
    }
}
