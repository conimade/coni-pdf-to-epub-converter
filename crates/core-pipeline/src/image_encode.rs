//! EPUB image compression helpers.
//!
//! All images embedded into the EPUB (covers, title pages, illustrations and
//! OCR page images) are encoded as JPEG using `mozjpeg-rs` with the maximum
//! compression preset, 4:2:0 chroma subsampling and quality 80: the sweet
//! spot between file size and clarity for reflowable e-books.

use image::RgbaImage;
use mozjpeg_rs::{Encoder, Subsampling};

use crate::error::{PipelineError, Result};

/// JPEG quality used for all EPUB illustration/page images.
pub const EPUB_IMAGE_QUALITY: u8 = 80;

/// Compress tightly packed RGB pixels into a JPEG byte buffer.
pub fn compress_rgb_for_epub(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    Encoder::max_compression()
        .quality(EPUB_IMAGE_QUALITY)
        .subsampling(Subsampling::S420)
        .encode_rgb(rgb, width, height)
        .map_err(|e| PipelineError::Epub(format!("JPEG 压缩失败: {e}")))
}

/// Flatten an RGBA image onto a white background and compress it to JPEG.
pub fn compress_rgba_for_epub(img: &RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = img.dimensions();
    let pixels = width as usize * height as usize;
    let mut rgb = Vec::with_capacity(pixels * 3);
    let raw = img.as_raw();
    for i in 0..pixels {
        let px = &raw[i * 4..i * 4 + 4];
        let a = px[3] as u16;
        let inv = 255 - a;
        for ch in &px[..3] {
            let blended = (u16::from(*ch) * a + 255 * inv + 127) / 255;
            rgb.push(blended as u8);
        }
    }
    compress_rgb_for_epub(&rgb, width, height)
}

/// Compress any decoded image to JPEG for EPUB embedding.
pub fn compress_image_for_epub(img: &image::DynamicImage) -> Result<Vec<u8>> {
    let rgb = img.to_rgb8();
    compress_rgb_for_epub(rgb.as_raw(), rgb.width(), rgb.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_rgb_to_valid_jpeg() {
        let rgb = vec![128u8; 64 * 48 * 3];
        let jpeg = compress_rgb_for_epub(&rgb, 64, 48).unwrap();
        assert!(jpeg.len() > 4);
        assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF], "JPEG SOI marker");
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9], "JPEG EOI marker");
        // Decodes back through the image crate.
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 48));
    }

    #[test]
    fn compresses_rgba_with_transparency_to_jpeg() {
        let img = RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
        let jpeg = compress_rgba_for_epub(&img).unwrap();
        assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
        let decoded = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        // Transparent black is flattened onto white.
        let p = decoded.get_pixel(0, 0);
        assert!(p[0] > 240 && p[1] > 240 && p[2] > 240, "{p:?}");
    }
}
