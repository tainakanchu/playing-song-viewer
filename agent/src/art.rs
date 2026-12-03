//! Artwork extraction (embedded picture via lofty, or folder image) + JPEG shrink.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::DynamicImage;
use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use lofty::probe::Probe;
use std::path::Path;

pub enum ArtResult {
    Found(String, Vec<u8>),
    /// Definitive: files checked, no picture anywhere. Safe to cache.
    NotFound,
    /// Something failed (read / decode error). Don't cache; may work next time.
    Error(String),
}

/// Try candidate track paths in order.
pub fn load_art(paths: &[String], max_px: u32, max_bytes: usize) -> ArtResult {
    let mut err: Option<String> = None;
    for p in paths {
        if p.is_empty() {
            continue;
        }
        let path = Path::new(p);
        if !path.is_file() {
            continue;
        }
        match embedded_picture(path) {
            Ok(Some(raw)) => match shrink(&raw, max_px, max_bytes) {
                Ok(j) => return ArtResult::Found("embedded".into(), j),
                Err(e) => {
                    crate::log(&format!("art: decode embedded failed ({e}): {p}"));
                    err = Some(e);
                }
            },
            Ok(None) => {}
            Err(e) => {
                crate::log(&format!("art: tag read failed ({e}): {p}"));
                err = Some(e);
            }
        }
        if let Some(dir) = path.parent() {
            for name in ["cover.jpg", "folder.jpg", "front.jpg", "cover.png", "folder.png", "Cover.jpg", "Folder.jpg"] {
                let f = dir.join(name);
                if !f.is_file() {
                    continue;
                }
                match std::fs::read(&f).map_err(|e| e.to_string()).and_then(|raw| shrink(&raw, max_px, max_bytes)) {
                    Ok(j) => return ArtResult::Found(name.to_string(), j),
                    Err(e) => err = Some(format!("{name}: {e}")),
                }
            }
        }
    }
    match err {
        Some(e) => ArtResult::Error(e),
        None => ArtResult::NotFound,
    }
}

fn embedded_picture(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let tagged = (|| -> lofty::error::Result<lofty::file::TaggedFile> {
        let probe = Probe::open(path)?.options(ParseOptions::new().read_properties(false));
        probe.guess_file_type()?.read()
    })()
    .map_err(|e| e.to_string())?;
    let mut first: Option<Vec<u8>> = None;
    for tag in tagged.tags() {
        for pic in tag.pictures() {
            if pic.pic_type() == PictureType::CoverFront && !pic.data().is_empty() {
                return Ok(Some(pic.data().to_vec()));
            }
            if first.is_none() && !pic.data().is_empty() {
                first = Some(pic.data().to_vec());
            }
        }
    }
    Ok(first)
}

fn decode_limited(raw: &[u8]) -> Result<DynamicImage, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8000);
    limits.max_image_height = Some(8000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut r = image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format().map_err(|e| e.to_string())?;
    r.limits(limits);
    r.decode().map_err(|e| e.to_string())
}

/// Lower the current thread's priority (art worker) so it never competes with Traktor.
pub fn lower_thread_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Background mode for the current thread (low CPU *and* I/O priority on Windows), for
/// the music folder scan.
pub fn background_thread_mode() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

/// JPEG qualities tried (in order) at each size before shrinking the pixel size.
/// Quality is reduced first (down to q55, still clean at phone size); only then
/// is the image made smaller.
const QUALITIES: [u8; 6] = [82, 76, 70, 65, 60, 55];

/// Decode, fit into max_px square, encode JPEG and search quality/size until <= max_bytes.
pub fn shrink(raw: &[u8], max_px: u32, max_bytes: usize) -> Result<Vec<u8>, String> {
    let img = decode_limited(raw)?;
    let mut size = max_px.max(32);
    loop {
        let scaled = if img.width() > size || img.height() > size {
            img.resize(size, size, FilterType::Triangle)
        } else {
            img.clone()
        };
        let rgb = DynamicImage::ImageRgb8(scaled.to_rgb8());
        let last_q = QUALITIES[QUALITIES.len() - 1];
        for q in QUALITIES {
            let mut out = Vec::with_capacity(max_bytes + 4096);
            JpegEncoder::new_with_quality(&mut out, q).encode_image(&rgb).map_err(|e| e.to_string())?;
            if out.len() <= max_bytes || (size <= 64 && q == last_q) {
                return Ok(out);
            }
        }
        if size <= 64 {
            return Err("cannot fit size limit".into());
        }
        // ~15% smaller per step (360 -> 306 -> 260 -> 221 -> ...)
        size = (size * 85 / 100).max(64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy_png(w: u32, h: u32) -> Vec<u8> {
        let mut seed = 12345u32;
        let img = image::RgbImage::from_fn(w, h, |_, _| {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            image::Rgb([(seed >> 16) as u8, (seed >> 8) as u8, seed as u8])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn shrink_respects_limits() {
        let png = noisy_png(1200, 900);
        let j = shrink(&png, 360, 24 * 1024).unwrap();
        assert!(j.len() <= 24 * 1024, "{}", j.len());
        let d = image::load_from_memory(&j).unwrap();
        assert!(d.width() <= 360 && d.height() <= 360);
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn small_image_kept() {
        let png = noisy_png(100, 100);
        let j = shrink(&png, 360, 24 * 1024).unwrap();
        assert_eq!(image::load_from_memory(&j).unwrap().width(), 100);
    }

    fn smooth_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, ((x + y) % 256) as u8]));
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn typical_art_keeps_full_size() {
        // smooth content fits 24KB at full 360px without shrinking the pixel size
        let j = shrink(&smooth_png(1000, 1000), 360, 24 * 1024).unwrap();
        assert!(j.len() <= 24 * 1024, "{}", j.len());
        assert_eq!(image::load_from_memory(&j).unwrap().width(), 360);
    }
}
