//! Bounded image processing shared by authenticated upload-completion handlers.

use std::{io::Cursor, time::Duration};

use bytes::Bytes;
use flow_like_storage::{
    Path,
    object_store::{Error as StoreError, GetResult, ObjectStore, ObjectStoreExt},
};
use flow_like_types::tokio::{self, sync::Semaphore};
use futures_util::StreamExt;
use image::{ImageDecoder, ImageFormat, ImageReader};

use crate::error::ApiError;

pub(crate) const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_IMAGE_EDGE: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WAIT_TIMEOUT: Duration = Duration::from_secs(30);
static PROCESSING: Semaphore = Semaphore::const_new(1);

#[derive(Clone, Copy)]
pub(crate) enum MediaImageMode {
    /// Keep a cloud worker's already converted image without a second lossy encode.
    ValidateWebp,
    Normalize,
}

/// Acquire capacity before downloading; cancellation cannot release the slot while
/// a blocking decoder still runs. Missing objects remain retryable upload states.
pub(crate) async fn load_webp(
    store: &dyn ObjectStore,
    path: &Path,
    mode: MediaImageMode,
) -> Result<Option<Bytes>, ApiError> {
    let permit = tokio::time::timeout(WAIT_TIMEOUT, PROCESSING.acquire())
        .await
        .map_err(|_| processing_busy())?
        .map_err(|_| processing_busy())?;
    let image = tokio::time::timeout(READ_TIMEOUT, async {
        let image = match store.get(path).await {
            Ok(image) => image,
            Err(StoreError::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(ApiError::from(error)),
        };
        read_image_bytes(image).await.map(Some)
    })
    .await
    .map_err(|_| {
        ApiError::coded(
            axum::http::StatusCode::GATEWAY_TIMEOUT,
            "MEDIA_READ_TIMEOUT",
            "Reading the uploaded image timed out. Please retry.",
        )
    })??;
    let Some(image) = image else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        normalize(image, mode)
    })
    .await
    .map_err(|error| ApiError::internal(format!("Image processor stopped: {error}")))?
    .map(Some)
}

async fn read_image_bytes(image: GetResult) -> Result<Bytes, ApiError> {
    check_byte_length(image.meta.size)?;
    let mut bytes = Vec::with_capacity(image.meta.size as usize);
    let mut stream = image.into_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if chunk.len() > MAX_IMAGE_BYTES as usize - bytes.len() {
            return Err(image_too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    check_byte_length(bytes.len() as u64)?;
    Ok(Bytes::from(bytes))
}

fn processing_busy() -> ApiError {
    ApiError::coded(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "MEDIA_PROCESSING_BUSY",
        "Image processing is busy. Please retry shortly.",
    )
}

fn image_too_large() -> ApiError {
    ApiError::bad_request("Image must contain data and be at most 20 MiB")
}

fn check_byte_length(length: u64) -> Result<(), ApiError> {
    if length == 0 || length > MAX_IMAGE_BYTES {
        return Err(image_too_large());
    }
    Ok(())
}

fn invalid_image() -> ApiError {
    ApiError::bad_request("The uploaded image could not be decoded within the image limits")
}

fn check_dimensions(width: u32, height: u32) -> Result<(), ApiError> {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_EDGE
        || height > MAX_IMAGE_EDGE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(ApiError::bad_request(
            "Images must be at most 8192 pixels on either edge and 16 megapixels in total",
        ));
    }
    Ok(())
}

fn little_u24(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16
}

// image's WebP decoder does not forward allocation limits to metadata reads.
// Check every advertised chunk against the actual upload before it can allocate
// from an EXIF length, including the image chunks inside animation frames.
fn validate_webp_container(bytes: &[u8]) -> Result<(), ApiError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(invalid_image());
    }
    let declared = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as u64 + 8;
    if declared != bytes.len() as u64 {
        return Err(invalid_image());
    }
    validate_webp_chunks(&bytes[12..], false)
}

fn validate_webp_chunks(mut bytes: &[u8], inside_frame: bool) -> Result<(), ApiError> {
    if bytes.is_empty() {
        return Err(invalid_image());
    }
    while !bytes.is_empty() {
        if bytes.len() < 8 {
            return Err(invalid_image());
        }
        let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let padded = size.checked_add(size & 1).ok_or_else(invalid_image)?;
        if padded > bytes.len() - 8 {
            return Err(invalid_image());
        }
        let payload = &bytes[8..8 + size];
        if size & 1 != 0 && bytes[8 + size] != 0 {
            return Err(invalid_image());
        }
        match &bytes[..4] {
            b"VP8 " => {
                if payload.len() < 10 {
                    return Err(invalid_image());
                }
                let width = u16::from_le_bytes([payload[6], payload[7]]) & 0x3fff;
                let height = u16::from_le_bytes([payload[8], payload[9]]) & 0x3fff;
                check_dimensions(u32::from(width), u32::from(height))?;
            }
            b"VP8L" => {
                if payload.len() < 5 {
                    return Err(invalid_image());
                }
                let dimensions = u32::from_le_bytes(payload[1..5].try_into().unwrap());
                check_dimensions((dimensions & 0x3fff) + 1, ((dimensions >> 14) & 0x3fff) + 1)?;
            }
            b"VP8X" => {
                if inside_frame || payload.len() != 10 {
                    return Err(invalid_image());
                }
                check_dimensions(
                    little_u24(&payload[4..7]) + 1,
                    little_u24(&payload[7..10]) + 1,
                )?;
            }
            b"ANMF" => {
                if inside_frame || payload.len() < 24 {
                    return Err(invalid_image());
                }
                check_dimensions(
                    little_u24(&payload[6..9]) + 1,
                    little_u24(&payload[9..12]) + 1,
                )?;
                validate_webp_chunks(&payload[16..], true)?;
            }
            _ => {}
        }
        bytes = &bytes[8 + padded..];
    }
    Ok(())
}

fn normalize(bytes: Bytes, mode: MediaImageMode) -> Result<Bytes, ApiError> {
    check_byte_length(bytes.len() as u64)?;
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| invalid_image())?;
    let format = reader.format().ok_or_else(invalid_image)?;
    if format == ImageFormat::Avif {
        return Err(ApiError::bad_request(
            "AVIF conversion is unavailable in this upload path. Use PNG, JPEG or WebP.",
        ));
    }
    // ICO and TIFF parse metadata before these allocation limits take effect.
    if !matches!(
        format,
        ImageFormat::Jpeg
            | ImageFormat::Png
            | ImageFormat::Gif
            | ImageFormat::WebP
            | ImageFormat::Bmp
    ) {
        return Err(ApiError::bad_request(
            "Use PNG, JPEG, WebP, GIF or BMP. Other image formats cannot be converted by this upload path.",
        ));
    }
    if matches!(mode, MediaImageMode::ValidateWebp) && format != ImageFormat::WebP {
        return Err(invalid_image());
    }
    if format == ImageFormat::WebP {
        validate_webp_container(&bytes)?;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| invalid_image())?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return Err(invalid_image());
    }
    let orientation = match mode {
        MediaImageMode::Normalize => decoder.orientation().map_err(|_| invalid_image())?,
        MediaImageMode::ValidateWebp => image::metadata::Orientation::NoTransforms,
    };
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|_| invalid_image())?;
    if matches!(mode, MediaImageMode::ValidateWebp) {
        return Ok(bytes);
    }
    image.apply_orientation(orientation);
    let resized = resize_artwork(image);
    let encoded = if resized.color().has_alpha() {
        let rgba = resized.to_rgba8();
        webp::Encoder::from_rgba(&rgba, rgba.width(), rgba.height())
            .encode(flow_like_types::images::MEDIA_WEBP_QUALITY)
    } else {
        let rgb = resized.to_rgb8();
        webp::Encoder::from_rgb(&rgb, rgb.width(), rgb.height())
            .encode(flow_like_types::images::MEDIA_WEBP_QUALITY)
    };
    check_byte_length(encoded.len() as u64)?;
    Ok(Bytes::copy_from_slice(&encoded))
}

fn resize_artwork(image: image::DynamicImage) -> image::DynamicImage {
    use image::imageops::FilterType;
    let (width, height) = (image.width(), image.height());
    if width == height {
        return image.resize_exact(1024, 1024, FilterType::Lanczos3);
    }
    if width < height {
        return image.resize(1280, 1280, FilterType::Lanczos3);
    }
    // Crop before resizing. resize_to_fill first expands the entire panorama,
    // which can allocate billions of pixels for a valid wide, one-pixel image.
    let (crop_width, crop_height) = if u64::from(width) * 720 > u64::from(height) * 1280 {
        ((u64::from(height) * 1280 / 720).max(1) as u32, height)
    } else {
        (width, (u64::from(width) * 720 / 1280).max(1) as u32)
    };
    image
        .crop_imm(
            (width - crop_width) / 2,
            (height - crop_height) / 2,
            crop_width,
            crop_height,
        )
        .resize_exact(1280, 720, FilterType::Lanczos3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_storage::object_store::memory::InMemory;
    use image::GenericImageView;

    fn image_bytes(width: u32, height: u32, format: ImageFormat) -> Bytes {
        let mut output = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(width, height)
            .to_rgb8()
            .write_to(&mut output, format)
            .unwrap();
        Bytes::from(output.into_inner())
    }

    #[test]
    fn jpeg_and_png_become_the_same_geometry_as_cloud_artwork() {
        for (format, source, expected) in [
            (ImageFormat::Jpeg, (100, 100), (1024, 1024)),
            (ImageFormat::Png, (300, 100), (1280, 720)),
            (ImageFormat::Png, (100, 300), (427, 1280)),
        ] {
            let result = normalize(
                image_bytes(source.0, source.1, format),
                MediaImageMode::Normalize,
            )
            .unwrap();
            assert_eq!(image::guess_format(&result).unwrap(), ImageFormat::WebP);
            assert_eq!(
                image::load_from_memory(&result).unwrap().dimensions(),
                expected
            );
        }
    }

    #[test]
    fn transparency_survives_conversion_and_existing_cloud_webp_is_not_reencoded() {
        let source = image::DynamicImage::new_rgba8(8, 8);
        let mut output = Cursor::new(Vec::new());
        source.write_to(&mut output, ImageFormat::Png).unwrap();
        let normalized =
            normalize(Bytes::from(output.into_inner()), MediaImageMode::Normalize).unwrap();
        let decoded = image::load_from_memory(&normalized).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0[3], 0);
        assert_eq!(
            normalize(normalized.clone(), MediaImageMode::ValidateWebp).unwrap(),
            normalized
        );
    }

    #[test]
    fn camera_orientation_is_applied_before_choosing_the_resize_geometry() {
        let jpeg = image_bytes(120, 40, ImageFormat::Jpeg);
        // A little-endian EXIF IFD containing only Orientation=6 (rotate 90 CW).
        let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut rotated = jpeg[..2].to_vec();
        rotated.extend_from_slice(&[0xff, 0xe1]);
        rotated.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        rotated.extend_from_slice(exif);
        rotated.extend_from_slice(&jpeg[2..]);
        let result = normalize(Bytes::from(rotated), MediaImageMode::Normalize).unwrap();
        assert_eq!(
            image::load_from_memory(&result).unwrap().dimensions(),
            (427, 1280)
        );
    }

    #[test]
    fn narrow_panorama_has_a_bounded_cover_crop() {
        let result = normalize(
            image_bytes(8192, 1, ImageFormat::Png),
            MediaImageMode::Normalize,
        )
        .unwrap();
        assert_eq!(
            image::load_from_memory(&result).unwrap().dimensions(),
            (1280, 720)
        );
    }

    fn riff(chunks: &[u8]) -> Bytes {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&(chunks.len() as u32 + 4).to_le_bytes());
        bytes.extend_from_slice(b"WEBP");
        bytes.extend_from_slice(chunks);
        Bytes::from(bytes)
    }

    fn chunk(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = kind.to_vec();
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        if payload.len() & 1 != 0 {
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn forged_webp_chunk_lengths_are_rejected_before_decoder_allocation() {
        let mut chunks = chunk(b"VP8X", &[8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        chunks.extend_from_slice(b"EXIF");
        chunks.extend_from_slice(&u32::MAX.to_le_bytes());
        let forged_exif = riff(&chunks);
        assert!(normalize(forged_exif, MediaImageMode::Normalize).is_err());

        let mut frame = vec![0; 16];
        frame.extend_from_slice(b"VP8L");
        frame.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(normalize(riff(&chunk(b"ANMF", &frame)), MediaImageMode::Normalize).is_err());

        let mut truncated = riff(&chunk(b"EXIF", &[1])).to_vec();
        truncated.pop();
        assert!(normalize(Bytes::from(truncated), MediaImageMode::Normalize).is_err());

        // A small canvas must not hide an oversized compressed frame header.
        let mut oversized = vec![0; 16];
        let packed_dimensions = (16383_u32 << 14) | 16383;
        let mut vp8l = vec![0x2f];
        vp8l.extend_from_slice(&packed_dimensions.to_le_bytes());
        oversized.extend_from_slice(&chunk(b"VP8L", &vp8l));
        assert!(normalize(riff(&chunk(b"ANMF", &oversized)), MediaImageMode::Normalize).is_err());
    }

    #[test]
    fn valid_animated_webp_is_reduced_to_a_still_image() {
        let source = image_bytes(8, 8, ImageFormat::WebP);
        let mut chunks = chunk(b"VP8X", &[2, 0, 0, 0, 7, 0, 0, 7, 0, 0]);
        chunks.extend_from_slice(&chunk(b"ANIM", &[0; 6]));
        let mut frame = vec![0, 0, 0, 0, 0, 0, 7, 0, 0, 7, 0, 0, 100, 0, 0, 0];
        frame.extend_from_slice(&source[12..]);
        chunks.extend_from_slice(&chunk(b"ANMF", &frame));
        let result = normalize(riff(&chunks), MediaImageMode::Normalize).unwrap();
        assert_eq!(
            image::load_from_memory(&result).unwrap().dimensions(),
            (1024, 1024)
        );
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(result)).unwrap();
        assert!(!decoder.has_animation());
    }

    #[test]
    fn invalid_and_oversized_images_are_rejected_before_publication() {
        for bytes in [
            Bytes::new(),
            Bytes::from_static(b"<svg></svg>"),
            Bytes::from_static(b"not an image"),
            Bytes::from(vec![0; MAX_IMAGE_BYTES as usize + 1]),
        ] {
            assert!(normalize(bytes, MediaImageMode::Normalize).is_err());
        }
        assert!(
            normalize(
                image_bytes(8193, 1, ImageFormat::Png),
                MediaImageMode::Normalize
            )
            .is_err()
        );
        assert!(
            normalize(
                image_bytes(4097, 4096, ImageFormat::Png),
                MediaImageMode::Normalize
            )
            .is_err()
        );
        assert!(
            normalize(
                image_bytes(10, 10, ImageFormat::Png),
                MediaImageMode::ValidateWebp
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn stored_images_are_read_without_deleting_the_source_and_missing_is_pending() {
        let store = InMemory::new();
        let path = Path::from("private-stage/example.png");
        assert!(
            load_webp(&store, &path, MediaImageMode::Normalize)
                .await
                .unwrap()
                .is_none()
        );
        let original = image_bytes(32, 32, ImageFormat::Png);
        store.put(&path, original.clone().into()).await.unwrap();
        let webp = load_webp(&store, &path, MediaImageMode::Normalize)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(image::guess_format(&webp).unwrap(), ImageFormat::WebP);
        assert_eq!(
            store.get(&path).await.unwrap().bytes().await.unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn streamed_body_limit_does_not_trust_reported_object_size() {
        let store = InMemory::new();
        let path = Path::from("private-stage/oversized.png");
        store
            .put(&path, vec![0; MAX_IMAGE_BYTES as usize + 1].into())
            .await
            .unwrap();
        let mut result = store.get(&path).await.unwrap();
        result.meta.size = 1;
        assert_eq!(
            read_image_bytes(result).await.unwrap_err().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
    }
}
