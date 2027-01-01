//! Multimodal image decoding, resolution scaling, and PNG/base64 encoding for vision models.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};

/// Maximum width or height enforced before sending an image to a vision model.
pub const MAX_IMAGE_DIM: u32 = 1568;
/// Maximum raw input file size accepted for local image reading (`20 MiB`).
pub const MAX_IMAGE_RAW_BYTES: usize = 20 * 1024 * 1024;
/// Maximum raw payload threshold below which already-valid small images keep original encoding.
const PASS_THROUGH_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Hard decode-time dimension cap (guards against decompression bombs before pixels allocate).
const MAX_DECODE_DIM: u32 = 16_384;
/// Hard decode-time allocation cap (matches the image crate's documented 512 MiB default).
const MAX_DECODE_ALLOC_BYTES: u64 = 512 * 1024 * 1024;

/// Normalized multimodal image ready for wire transmission & session storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    pub media_type: String,
    pub data_base64: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub encoded_bytes: usize,
}

/// Returns `true` when `path` ends in a supported vision image extension.
pub fn is_image_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif"
    )
}

/// Reads and normalizes a local image file (`PNG`, `JPEG`, `WebP`, `GIF`), downscaling if > 1568px.
pub fn encode_image_file(path: &Path) -> Result<EncodedImage, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    if meta.len() as usize > MAX_IMAGE_RAW_BYTES {
        return Err(format!(
            "image `{}` exceeds {} MiB limit ({} bytes)",
            path.display(),
            MAX_IMAGE_RAW_BYTES / (1024 * 1024),
            meta.len()
        ));
    }

    let raw = fs::read(path).map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    let label = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image");
    encode_image_bytes(&raw, label)
}

/// Decodes and normalizes raw `PNG`, `JPEG`, `WebP`, or `GIF` bytes into an [`EncodedImage`],
/// downscaling if width or height exceeds [`MAX_IMAGE_DIM`] (`1568px`).
pub fn encode_image_bytes(raw: &[u8], label: &str) -> Result<EncodedImage, String> {
    if raw.len() > MAX_IMAGE_RAW_BYTES {
        return Err(format!(
            "image `{label}` exceeds {} MiB limit ({} bytes)",
            MAX_IMAGE_RAW_BYTES / (1024 * 1024),
            raw.len()
        ));
    }

    let fmt = image::guess_format(raw).map_err(|e| format!("unsupported image format: {e}"))?;
    let mime = match fmt {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Gif => "image/gif",
        other => {
            return Err(format!(
                "unsupported image format `{other:?}` (supported: PNG, JPEG, WebP, GIF)"
            ));
        }
    };

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    let mut reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|e| format!("unsupported image format: {e}"))?;
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| format!("failed decoding image (size limits {MAX_DECODE_DIM}px/{MAX_DECODE_DIM}px): {e}"))?;
    let (w, h) = decoded.dimensions();

    if w <= MAX_IMAGE_DIM && h <= MAX_IMAGE_DIM && raw.len() <= PASS_THROUGH_MAX_BYTES {
        return Ok(EncodedImage {
            media_type: mime.to_string(),
            data_base64: BASE64_STANDARD.encode(raw),
            label: label.to_string(),
            width: w,
            height: h,
            encoded_bytes: raw.len(),
        });
    }

    encode_dynamic_image_png(decoded, label.to_string())
}

/// Encodes raw RGBA clipboard pixels (from `arboard`) into a normalized PNG [`EncodedImage`].
pub fn encode_rgba_clipboard(
    width: usize,
    height: usize,
    rgba_bytes: &[u8],
    label: &str,
) -> Result<EncodedImage, String> {
    if width == 0 || height == 0 {
        return Err("clipboard image has zero dimensions".into());
    }
    let rgba = RgbaImage::from_raw(width as u32, height as u32, rgba_bytes.to_vec())
        .ok_or_else(|| "clipboard pixel buffer size mismatch".to_string())?;
    encode_dynamic_image_png(DynamicImage::ImageRgba8(rgba), label.to_string())
}

fn encode_dynamic_image_png(img: DynamicImage, label: String) -> Result<EncodedImage, String> {
    let (w, h) = img.dimensions();
    let resized = if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        img.resize(MAX_IMAGE_DIM, MAX_IMAGE_DIM, FilterType::Lanczos3)
    } else {
        img
    };
    let (nw, nh) = resized.dimensions();
    let mut png_bytes = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| format!("failed encoding PNG: {e}"))?;

    Ok(EncodedImage {
        media_type: "image/png".to_string(),
        data_base64: BASE64_STANDARD.encode(&png_bytes),
        label,
        width: nw,
        height: nh,
        encoded_bytes: png_bytes.len(),
    })
}

/// Strips surrounding quotes from pasted/dragged file paths cleanly.
pub fn unquote_dragged_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn encodes_clipboard_rgba_and_downscales_oversized_image_file() {
        let pixels = vec![255u8; 4 * 4 * 4]; // 4x4 white RGBA
        let clip = encode_rgba_clipboard(4, 4, &pixels, "clipboard-1.png").unwrap();
        assert_eq!(clip.media_type, "image/png");
        assert_eq!((clip.width, clip.height), (4, 4));
        assert!(!clip.data_base64.is_empty());

        // Oversized 1800x900 file downscales to <= 1568px
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let img_path = std::env::temp_dir().join(format!("g_code_big_{nanos}.png"));
        let big = RgbaImage::from_pixel(1800, 900, Rgba([10, 120, 220, 255]));
        big.save(&img_path).unwrap();

        assert!(is_image_extension(&img_path));
        let encoded = encode_image_file(&img_path).unwrap();
        assert_eq!(encoded.width, 1568);
        assert!(encoded.height <= 1568);
        assert_eq!(encoded.media_type, "image/png");

        let _ = fs::remove_file(&img_path);
    }
}
