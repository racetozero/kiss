//! Scale images down to a size that every supported provider accepts.
//!
//! The Claude API rejects an image with a side over 3000 px when a request
//! holds more than 20 images, and those count images from earlier turns.
//! Amazon Bedrock refuses an image over 5 MB of base64. The read tool,
//! attachments, and MCP tool results scale images when they enter a
//! conversation. Anthropic and Bedrock requests scale any image that is
//! still too large, such as one from an SDK or ACP client or from a session
//! saved before this rule.

use base64::Engine as _;
use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, imageops::FilterType};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, LazyLock, Mutex};

/// The longest side of an image that kiss sends, as Claude Code does. It is
/// below the 3000 px limit of requests with more than 20 images.
pub const MAX_IMAGE_SIDE: u32 = 2000;

/// The largest image kiss sends. Its base64 form is 5 MB, the smallest
/// per-image limit of the supported providers: Amazon Bedrock counts 5 MB
/// of base64 per image, and the Claude API counts 10 MB.
pub const MAX_IMAGE_BYTES: usize = 5_000_000 / 4 * 3;

/// An image encoded again after it was scaled down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FittedImage {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
}

/// Scale an encoded PNG, JPEG, GIF or WebP image down when a side is over
/// `MAX_IMAGE_SIDE` or the file is over `MAX_IMAGE_BYTES`. Returns `None`
/// when the image already fits. Bytes that are too small to be over the
/// limits but cannot be read as an image are left to the provider.
pub fn fit_image(bytes: &[u8]) -> image::ImageResult<Option<FittedImage>> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let small = bytes.len() <= MAX_IMAGE_BYTES;
    match reader()?.into_dimensions() {
        Ok((width, height)) if small && width.max(height) <= MAX_IMAGE_SIDE => return Ok(None),
        Err(_) if small => return Ok(None),
        _ => {}
    }
    let reader = reader()?;
    let jpeg = reader.format() == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder()?;
    // The new file has no EXIF data, so turn the pixels as a phone photo
    // asks to be shown.
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    encode_fitted(image, jpeg).map(Some)
}

/// Encode pixels no longer than `MAX_IMAGE_SIDE` on a side and no larger
/// than `MAX_IMAGE_BYTES`, scaling them down as needed. Photos keep JPEG;
/// everything else becomes PNG.
pub fn encode_fitted(mut image: DynamicImage, jpeg: bool) -> image::ImageResult<FittedImage> {
    // Screenshots are opaque; three channels make a smaller PNG than four,
    // and JPEG has no alpha channel.
    if image.color().has_alpha() && (jpeg || image.to_rgba8().pixels().all(|p| p[3] == u8::MAX)) {
        image = DynamicImage::ImageRgb8(image.to_rgb8());
    }
    if image.width().max(image.height()) > MAX_IMAGE_SIDE {
        image = image.resize(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE, FilterType::Triangle);
    }
    loop {
        let mut bytes = Vec::new();
        let mut cursor = Cursor::new(&mut bytes);
        if jpeg {
            image.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut cursor,
                85,
            ))?;
        } else {
            image.write_to(&mut cursor, ImageFormat::Png)?;
        }
        if bytes.len() <= MAX_IMAGE_BYTES {
            let mime_type = if jpeg { "image/jpeg" } else { "image/png" };
            return Ok(FittedImage { bytes, mime_type });
        }
        // Each step keeps three quarters of each side, about half the pixels.
        let (width, height) = (image.width() * 3 / 4, image.height() * 3 / 4);
        image = image.resize(width.max(1), height.max(1), FilterType::Triangle);
    }
}

/// Base64 data and MIME type of an image that a provider request sends.
pub type Base64Image = Arc<(String, &'static str)>;

/// Scale base64 image data from a message down when it is over the limits.
/// Returns `None` when the image fits or cannot be read. A request sends
/// the whole history each turn, so scaled images are kept for later
/// requests, and the header check reads only the start of the data.
pub fn fit_base64_image(data: &str) -> Option<Base64Image> {
    static FITTED: LazyLock<Mutex<HashMap<u64, Base64Image>>> = LazyLock::new(Mutex::default);
    let engine = &base64::engine::general_purpose::STANDARD;
    if data.len() / 4 * 3 <= MAX_IMAGE_BYTES {
        // 256 KiB of base64 holds the header of a JPEG with large EXIF data.
        let prefix = &data.as_bytes()[..data.len().min(256 * 1024)];
        let header = engine.decode(prefix).ok();
        let dimensions = header.as_deref().and_then(|header| {
            ImageReader::new(Cursor::new(header))
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        });
        if let Some((width, height)) = dimensions
            && width.max(height) <= MAX_IMAGE_SIDE
        {
            return None;
        }
    }
    let key = xxhash_rust::xxh3::xxh3_64(data.as_bytes());
    if let Some(fitted) = FITTED.lock().unwrap().get(&key) {
        return Some(fitted.clone());
    }
    let fitted = fit_image(&engine.decode(data).ok()?).ok()??;
    let fitted: Base64Image = Arc::new((engine.encode(&fitted.bytes), fitted.mime_type));
    let mut cache = FITTED.lock().unwrap();
    // Old sessions hold few oversized images; the bound only stops growth.
    if cache.len() >= 256 {
        cache.clear();
    }
    cache.insert(key, fitted.clone());
    Some(fitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    #[test]
    fn oversized_photos_stay_jpeg_and_fit_the_side_limit() {
        let photo = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            4032,
            3024,
            image::Rgb([10, 120, 200]),
        ));
        let fitted = fit_image(&encode(&photo, ImageFormat::Jpeg))
            .unwrap()
            .unwrap();
        assert_eq!(fitted.mime_type, "image/jpeg");
        let decoded = image::load_from_memory(&fitted.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (2000, 1500));
    }

    #[test]
    fn images_that_fit_or_cannot_be_read_are_left_alone() {
        let small = DynamicImage::ImageRgb8(image::RgbImage::new(MAX_IMAGE_SIDE, 10));
        assert_eq!(fit_image(&encode(&small, ImageFormat::Png)).unwrap(), None);
        assert_eq!(fit_image(&[0x89, b'P', b'N', b'G', 1, 2, 3]).unwrap(), None);
        assert!(fit_image(&vec![0xFF; MAX_IMAGE_BYTES + 1]).is_err());
    }

    #[test]
    fn base64_images_are_scaled_only_when_over_the_limit() {
        let engine = &base64::engine::general_purpose::STANDARD;
        let wide = DynamicImage::ImageRgba8(image::RgbaImage::new(3001, 20));
        let wide = engine.encode(encode(&wide, ImageFormat::Png));
        let fitted = fit_base64_image(&wide).unwrap();
        assert_eq!(fitted.1, "image/png");
        let decoded = image::load_from_memory(&engine.decode(&fitted.0).unwrap()).unwrap();
        assert_eq!(decoded.width(), MAX_IMAGE_SIDE);
        assert!(Arc::ptr_eq(&fitted, &fit_base64_image(&wide).unwrap()));

        let small = DynamicImage::ImageRgb8(image::RgbImage::new(30, 20));
        assert_eq!(
            fit_base64_image(&engine.encode(encode(&small, ImageFormat::Gif))),
            None
        );
    }
}
