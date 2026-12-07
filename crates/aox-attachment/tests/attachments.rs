use std::io::Cursor;

use aox_attachment::{AttachmentLimits, AttachmentStore, ImageRequestTarget};
use aox_types::ErrorCode;
use image::{DynamicImage, ImageDecoder as _, ImageFormat, RgbaImage};

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
    });
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .unwrap();
    bytes
}

#[test]
fn images_are_normalized_content_addressed_and_deduplicated() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let source = png(1200, 800);
    let first = store
        .save_image(&source, Some("image/png"), Some(r"C:\secret\shot.png"))
        .unwrap();
    assert_eq!(first.media_type, "image/png");
    assert_eq!((first.width, first.height), (1200, 800));
    assert_eq!(first.name.as_deref(), Some("shot.png"));
    assert!(first.attachment_id.is_valid());
    assert!(first.bytes > 0);
    let bytes = store.read_image(&first).unwrap();
    assert_eq!(bytes.len() as u64, first.bytes);

    let second = store
        .save_image(&source, Some("image/png"), Some("again.png"))
        .unwrap();
    assert_eq!(second.attachment_id, first.attachment_id);
    let objects = std::fs::read_dir(temp.path().join("objects"))
        .unwrap()
        .flat_map(|entry| std::fs::read_dir(entry.unwrap().path()).unwrap())
        .count();
    assert_eq!(objects, 1);
}

#[test]
fn an_image_that_exceeds_the_normalized_bounds_is_downscaled() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let source = png(3000, 2000);
    let saved = store.save_image(&source, None, None).unwrap();
    assert!(saved.width <= 4096 && saved.height <= 4096);
    assert!(saved.bytes <= 3_500_000);
    assert_eq!(
        saved.original_dimensions,
        Some(aox_types::OriginalDimensions {
            width: 3000,
            height: 2000
        })
    );
}

#[test]
fn sixteen_bit_sources_are_normalized_to_eight_bit_frames() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let image: image::ImageBuffer<image::Rgba<u16>, Vec<u16>> =
        image::ImageBuffer::from_pixel(4, 4, image::Rgba([100, 200, 300, 65535]));
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba16(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .unwrap();
    let saved = store.save_image(&bytes, Some("image/png"), None).unwrap();
    let normalized = store.read_image(&saved).unwrap();
    let decoder = image::ImageReader::new(Cursor::new(normalized))
        .with_guessed_format()
        .unwrap()
        .into_decoder()
        .unwrap();
    assert!(!matches!(
        decoder.color_type(),
        image::ColorType::Rgb16
            | image::ColorType::Rgba16
            | image::ColorType::L16
            | image::ColorType::La16
    ));
}

#[test]
fn declared_type_mismatches_and_malformed_data_are_rejected() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let source = png(10, 10);
    let mismatch = store
        .save_image(&source, Some("image/jpeg"), None)
        .unwrap_err();
    assert_eq!(mismatch.code, ErrorCode::AttachmentInvalid);
    let malformed = store.save_image(b"not an image", None, None).unwrap_err();
    assert_eq!(malformed.code, ErrorCode::AttachmentUnsupported);
}

#[test]
fn a_tampered_object_fails_verification() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let saved = store.save_image(&png(20, 20), None, None).unwrap();
    let path = temp
        .path()
        .join("objects")
        .join(&saved.attachment_id.digest_hex()[..2])
        .join(saved.attachment_id.digest_hex());
    std::fs::write(&path, b"tampered").unwrap();
    let error = store.read_image(&saved).unwrap_err();
    assert_eq!(error.code, ErrorCode::AttachmentCorrupt);
}

#[test]
fn files_are_stored_byte_for_byte_and_deduplicated() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let data = b"line one\0line two\r\n";
    let first = store.save_file(data, "notes.txt").unwrap();
    assert_eq!(first.bytes, data.len() as u64);
    assert_eq!(first.name, "notes.txt");
    assert_eq!(store.read_file(&first).unwrap(), data);
    let second = store.save_file(data, "other.txt").unwrap();
    assert_eq!(second.attachment_id, first.attachment_id);
    assert_eq!(second.name, "other.txt");
}

#[test]
fn projection_fits_route_dimensions_and_bytes() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::new(temp.path());
    let saved = store.save_image(&png(2000, 1200), None, None).unwrap();
    let target = ImageRequestTarget {
        width: 100,
        height: 100,
        max_pixels: 100 * 100,
        max_bytes: 20_000,
    };
    let projected = store.project_image(&saved, &target).unwrap();
    assert!(projected.width <= 100 && projected.height <= 100);
    assert!(projected.data.len() <= target.max_bytes);
    assert!(matches!(
        projected.media_type.as_str(),
        "image/png" | "image/jpeg"
    ));
    let route = ImageRequestTarget::route("anthropic");
    assert_eq!(route.width, 1568);
}

#[test]
fn file_and_image_limits_are_enforced() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::with_limits(
        temp.path(),
        AttachmentLimits {
            max_source_image_bytes: 16,
            normalized_max_bytes: 16,
            max_file_bytes: 4,
            ..AttachmentLimits::default()
        },
    );
    assert_eq!(
        store.save_image(&png(10, 10), None, None).unwrap_err().code,
        ErrorCode::AttachmentTooLarge
    );
    assert_eq!(
        store.save_file(b"12345", "x.bin").unwrap_err().code,
        ErrorCode::AttachmentTooLarge
    );
}

#[test]
fn media_type_parameters_are_normalized_and_concurrent_publish_is_safe() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = std::sync::Arc::new(AttachmentStore::new(temp.path()));
    let source = png(32, 32);

    let normalized = store
        .save_image(&source, Some("IMAGE/PNG; charset=utf-8"), None)
        .unwrap();
    assert_eq!(normalized.media_type, "image/png");

    let mut handles = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        let data = source.clone();
        handles.push(std::thread::spawn(move || {
            store.save_image(&data, Some("image/png"), None).unwrap()
        }));
    }
    let refs: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    for item in &refs {
        assert_eq!(item.attachment_id, normalized.attachment_id);
    }
}

#[test]
fn noisy_alpha_png_over_limit_downscales_within_budget() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = AttachmentStore::with_limits(
        temp.path(),
        AttachmentLimits {
            normalized_max_bytes: 120_000,
            ..AttachmentLimits::default()
        },
    );
    // Deterministic pseudo-random RGBA pixels that resist PNG compression.
    let mut seed: u32 = 0x1234_5678;
    let image = RgbaImage::from_fn(420, 420, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let r = (seed >> 24) as u8;
        let g = (seed >> 16) as u8;
        let b = (seed >> 8) as u8;
        let a = if (seed & 1) == 0 { 200 } else { 255 };
        image::Rgba([r, g, b, a])
    });
    let mut source = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut source), ImageFormat::Png)
        .unwrap();
    assert!(source.len() > 120_000);
    let saved = store.save_image(&source, Some("image/png"), None).unwrap();
    assert!(saved.bytes <= 120_000);
    assert_eq!(saved.media_type, "image/png");
}
