//! # Forge Layer
//!
//! The forge layer provides concrete implementations of rendering backends.
//! It translates the intermediate representation (`ZplInstruction`) into
//! specific output formats like images or documents.

pub(crate) mod barcodes;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) mod layout;
#[cfg(feature = "pdf")]
pub mod pdf_native;
#[cfg(feature = "png")]
pub mod png;
pub mod zpl;

pub(crate) use crate::limits::parse_hex_color;

#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) use crate::limits::{
    MAX_RASTER_DIM as MAX_IMAGE_DIMENSION, bitmap_size, validate_raster_dimensions,
};

#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) fn decode_color_image(data: &str) -> crate::ZplResult<image::RgbImage> {
    use base64::{Engine as _, engine::general_purpose};

    let data = data.trim();
    if data.len() > crate::tools::MAX_DECODED_SIZE.div_ceil(3) * 4 {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image exceeds 10 MiB of binary data".into(),
        ));
    }
    let bytes = general_purpose::STANDARD.decode(data).map_err(|error| {
        crate::ZplError::ImageError(format!("Failed to decode base64: {error}"))
    })?;
    if bytes.len() > crate::tools::MAX_DECODED_SIZE {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image binary data exceeds 10 MiB".into(),
        ));
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| {
            crate::ZplError::ImageError(format!("Failed to identify image: {error}"))
        })?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(u64::from(MAX_IMAGE_DIMENSION).pow(2) * 4);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| crate::ZplError::ImageError(format!("Failed to decode image: {error}")))?;
    validate_raster_dimensions(image.width(), image.height())?;
    Ok(image.to_rgb8())
}

/// Fixed vertical offset, in dots, applied to `^BQ` QR symbols.
///
/// Zebra places the QR matrix 10 dots below the field origin instead of at it.
/// Measured constant across magnifications 3, 6 and 10 against Labelary, so it
/// is an offset rather than a magnification-scaled quiet zone.
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const QR_ORIGIN_Y_OFFSET: u32 = 10;
