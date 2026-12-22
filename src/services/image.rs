//! Decodes image response bodies into RGBA pixels for the inline preview.

use std::io::Cursor;

use iced::widget::image::Handle;
use image::{ImageFormat, ImageReader, Limits};

/// Largest image side we decode, in pixels. A decompression bomb can claim
/// huge dimensions from a tiny file; anything past this falls back to the
/// binary-response card with Save.
pub const MAX_DIMENSION: u32 = 8192;

/// Cap on temporary allocations the image decoders may make while decoding.
/// 8192 × 8192 RGBA is 256 MB, so this rejects the worst square while still
/// admitting normal camera and screenshot sizes.
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;

/// An image decoded once on a blocking worker, ready to hand to iced without
/// decoding its bytes again on the render thread.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
}

/// Decode encoded image bytes for preview. The error is worded for the UI.
pub fn decode_preview(bytes: &[u8]) -> Result<DecodedImage, String> {
    let format = image::guess_format(bytes)
        .map_err(|_| "The response isn't a supported image format.".to_owned())?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|error| match error {
        image::ImageError::Limits(limit) => {
            format!("This image is too large to preview in the app ({limit}).")
        }
        other => format!("Couldn't decode this image: {other}"),
    })?;
    let rgba = decoded.into_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    let handle = Handle::from_rgba(width, height, rgba.into_raw());
    Ok(DecodedImage {
        handle,
        width,
        height,
        format: format_label(format),
    })
}

fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Avif => "AVIF",
        _ => "Image",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([12, 34, 56, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, format)
            .expect("encode test image");
        bytes.into_inner()
    }

    #[test]
    fn decodes_a_png_into_dimensions_and_a_handle() {
        let bytes = encoded(3, 2, ImageFormat::Png);
        let image = decode_preview(&bytes).expect("valid png");
        assert_eq!((image.width, image.height), (3, 2));
        assert_eq!(image.format, "PNG");
    }

    #[test]
    fn decodes_other_common_formats() {
        let jpeg = encoded(2, 2, ImageFormat::Jpeg);
        assert_eq!(decode_preview(&jpeg).expect("valid jpeg").format, "JPEG");
    }

    #[test]
    fn rejects_bytes_that_are_not_an_image() {
        let error = decode_preview(b"%PDF-1.7 not an image").err().expect("not an image");
        assert!(error.contains("supported image format"), "{error}");
    }

    #[test]
    fn rejects_images_past_the_dimension_cap() {
        let bytes = encoded(MAX_DIMENSION + 1, 1, ImageFormat::Png);
        let error = decode_preview(&bytes).err().expect("too wide");
        assert!(error.contains("too large"), "{error}");
    }
}
