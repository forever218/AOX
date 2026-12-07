//! Content-addressed attachment storage. Normalized images and verbatim files
//! are named by the SHA-256 digest of exactly the bytes on disk; every read
//! verifies that digest before returning data.
#![forbid(unsafe_code)]

mod control;

use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use aox_types::{
    AttachmentError, AttachmentId, ErrorCode, FileAttachmentRef, ImageAttachmentRef,
    OriginalDimensions, MAX_ATTACHMENT_FILE_BYTES,
};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};

static PUBLISH_NONCE: AtomicU64 = AtomicU64::new(0);

/// Admission and normalization limits for one store.
#[derive(Clone, Copy, Debug)]
pub struct AttachmentLimits {
    /// Largest encoded source image accepted for admission.
    pub max_source_image_bytes: u64,
    /// Largest decoded source or stored image, in pixels.
    pub max_image_pixels: u64,
    /// Largest source edge, in pixels.
    pub max_source_dimension: u32,
    /// Longest edge of a stored normalized image.
    pub normalized_dimension: u32,
    /// Largest encoded stored normalized image.
    pub normalized_max_bytes: usize,
    /// Largest verbatim file.
    pub max_file_bytes: u64,
}

impl Default for AttachmentLimits {
    fn default() -> Self {
        Self {
            max_source_image_bytes: 16 * 1024 * 1024,
            max_image_pixels: 40_000_000,
            max_source_dimension: 10_000,
            normalized_dimension: 4096,
            normalized_max_bytes: 3_500_000,
            max_file_bytes: MAX_ATTACHMENT_FILE_BYTES,
        }
    }
}

/// Route-selected request image bound. The projection never enlarges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageRequestTarget {
    pub width: u32,
    pub height: u32,
    pub max_pixels: u64,
    pub max_bytes: usize,
}

impl ImageRequestTarget {
    #[must_use]
    pub fn route(provider: &str) -> Self {
        match provider {
            "openai" => Self {
                width: 2048,
                height: 2048,
                max_pixels: 4_194_304,
                max_bytes: 20 * 1024 * 1024,
            },
            _ => Self {
                width: 1568,
                height: 1568,
                max_pixels: 1_568 * 1_568,
                max_bytes: 3_750_000,
            },
        }
    }
}

/// One projected request image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectedImage {
    pub data: Vec<u8>,
    pub media_type: String,
    pub width: u32,
    pub height: u32,
}

/// Filesystem-backed content-addressed store.
#[derive(Clone, Debug)]
pub struct AttachmentStore {
    root: PathBuf,
    limits: AttachmentLimits,
}

impl AttachmentStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            limits: AttachmentLimits::default(),
        }
    }

    #[must_use]
    pub fn with_limits(root: impl Into<PathBuf>, limits: AttachmentLimits) -> Self {
        Self {
            root: root.into(),
            limits,
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn limits(&self) -> AttachmentLimits {
        self.limits
    }

    /// Normalizes one image to an 8-bit sRGB single frame with EXIF orientation
    /// applied, strips metadata, bounds its dimensions and bytes, and publishes
    /// it under its digest. Re-saving identical normalized bytes deduplicates.
    pub fn save_image(
        &self,
        data: &[u8],
        declared_media_type: Option<&str>,
        name: Option<&str>,
    ) -> Result<ImageAttachmentRef, AttachmentError> {
        if data.is_empty() {
            return Err(invalid("image is empty"));
        }
        if data.len() as u64 > self.limits.max_source_image_bytes {
            return Err(too_large("image exceeds the source byte limit"));
        }
        let format = image::guess_format(data)
            .map_err(|_| unsupported("unsupported or malformed image data"))?;
        let media_type = media_type(format)?;
        if let Some(declared) = declared_media_type {
            let normalized = normalize_media_type(declared);
            if normalized != media_type {
                return Err(invalid(format!(
                    "declared image type {declared} does not match {media_type}"
                )));
            }
        }
        let reader = ImageReader::new(Cursor::new(data))
            .with_guessed_format()
            .map_err(|_| invalid("cannot read image data"))?;
        let mut decoder = reader
            .into_decoder()
            .map_err(|_| invalid("cannot decode image data"))?;
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > self.limits.max_image_pixels {
            return Err(too_large("image exceeds the decoded-pixel limit"));
        }
        if width.max(height) > self.limits.max_source_dimension {
            return Err(too_large("image exceeds the per-side pixel limit"));
        }
        let mut image = DynamicImage::from_decoder(decoder)
            .map_err(|_| invalid("image pixels could not be decoded"))?;
        image.apply_orientation(orientation);
        let has_alpha = image.color().has_alpha();
        image = if has_alpha {
            DynamicImage::ImageRgba8(image.to_rgba8())
        } else {
            DynamicImage::ImageRgb8(image.to_rgb8())
        };
        let oriented = image.dimensions();
        let (target_width, target_height) = fit(
            oriented.0,
            oriented.1,
            self.limits.normalized_dimension,
            u64::from(u32::MAX),
        );
        if (target_width, target_height) != oriented {
            image = image.resize_exact(
                target_width,
                target_height,
                image::imageops::FilterType::Lanczos3,
            );
        }
        let has_alpha = image.color().has_alpha();
        let (bytes, media_type) =
            encode_within(&image, has_alpha, self.limits.normalized_max_bytes)?;
        let (width, height) = encoded_dimensions(&bytes)?;
        let id = self.publish(&bytes)?;
        let original =
            (oriented.0 != width || oriented.1 != height).then_some(OriginalDimensions {
                width: oriented.0,
                height: oriented.1,
            });
        Ok(ImageAttachmentRef {
            attachment_id: id,
            media_type,
            bytes: bytes.len() as u64,
            width,
            height,
            name: name.map(clean_name).filter(|name| !name.is_empty()),
            original_dimensions: original,
        })
    }

    /// Stores one file byte-for-byte. The digest names exactly the submitted
    /// bytes; no normalization or metadata stripping occurs.
    pub fn save_file(&self, data: &[u8], name: &str) -> Result<FileAttachmentRef, AttachmentError> {
        if data.len() as u64 > self.limits.max_file_bytes {
            return Err(too_large("file exceeds the attachment byte limit"));
        }
        let name = clean_name(name);
        if name.is_empty() {
            return Err(invalid("file attachment needs a display name"));
        }
        let id = self.publish(data)?;
        Ok(FileAttachmentRef {
            attachment_id: id,
            name,
            bytes: data.len() as u64,
        })
    }

    /// Reads a stored image and verifies its digest, length, format, and
    /// dimensions against the reference.
    pub fn read_image(&self, attachment: &ImageAttachmentRef) -> Result<Vec<u8>, AttachmentError> {
        let bytes = self.read_verified(&attachment.attachment_id, attachment.bytes)?;
        let format = image::guess_format(&bytes)
            .map_err(|_| corrupt("stored image has an unknown format"))?;
        if normalize_media_type(&attachment.media_type) != media_type(format)? {
            return Err(corrupt("stored image type does not match its reference"));
        }
        let dimensions = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| corrupt("stored image header is unreadable"))?
            .into_dimensions()
            .map_err(|_| corrupt("stored image dimensions are unreadable"))?;
        if dimensions != (attachment.width, attachment.height) {
            return Err(corrupt(
                "stored image dimensions do not match its reference",
            ));
        }
        Ok(bytes)
    }

    /// Reads a stored file and verifies its digest and length.
    pub fn read_file(&self, attachment: &FileAttachmentRef) -> Result<Vec<u8>, AttachmentError> {
        self.read_verified(&attachment.attachment_id, attachment.bytes)
    }

    /// Derives a route-sized request image from verified stored bytes. The
    /// result is never enlarged and always fits the target byte limit.
    pub fn project_image(
        &self,
        attachment: &ImageAttachmentRef,
        target: &ImageRequestTarget,
    ) -> Result<ProjectedImage, AttachmentError> {
        let bytes = self.read_image(attachment)?;
        let image = image::load_from_memory(&bytes)
            .map_err(|_| corrupt("stored image cannot be decoded"))?;
        let (width, height) = image.dimensions();
        let (fit_width, fit_height) = fit_box(
            width,
            height,
            target.width,
            target.height,
            target.max_pixels,
        );
        let unchanged = (fit_width, fit_height) == (width, height);
        let fits_bytes = bytes.len() <= target.max_bytes;
        if unchanged && fits_bytes {
            return Ok(ProjectedImage {
                data: bytes,
                media_type: attachment.media_type.clone(),
                width,
                height,
            });
        }
        let resized = if unchanged {
            image
        } else {
            image.resize_exact(fit_width, fit_height, image::imageops::FilterType::Lanczos3)
        };
        let has_alpha = resized.color().has_alpha();
        let (data, media_type) = encode_within(&resized, has_alpha, target.max_bytes)?;
        let (width, height) = encoded_dimensions(&data)?;
        Ok(ProjectedImage {
            data,
            media_type,
            width,
            height,
        })
    }

    fn object_path(&self, id: &AttachmentId) -> Result<PathBuf, AttachmentError> {
        let hex = id.digest_hex();
        if !id.is_valid() || hex.len() != 64 {
            return Err(invalid("attachment id is not a canonical sha256 digest"));
        }
        Ok(self.root.join("objects").join(&hex[..2]).join(hex))
    }

    fn publish(&self, data: &[u8]) -> Result<AttachmentId, AttachmentError> {
        let digest = digest_hex(data);
        let id = AttachmentId::from_digest_hex(&digest);
        let path = self.object_path(&id)?;
        if path.exists() {
            let existing = std::fs::read(&path)
                .map_err(|error| unavailable(format!("cannot read stored attachment: {error}")))?;
            if digest_hex(&existing) != digest {
                return Err(corrupt("a stored object does not match its digest"));
            }
            return Ok(id);
        }
        let parent = path
            .parent()
            .ok_or_else(|| unavailable("attachment root is invalid"))?;
        std::fs::create_dir_all(parent)
            .map_err(|error| unavailable(format!("cannot create the attachment store: {error}")))?;
        let nonce = PUBLISH_NONCE.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!("{digest}.{}.{nonce}.tmp", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            file.write_all(data)?;
            file.sync_all()
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&temporary);
            return Err(unavailable(format!("cannot write an attachment: {error}")));
        }
        if let Err(error) = std::fs::rename(&temporary, &path) {
            let _ = std::fs::remove_file(&temporary);
            if !path.exists() {
                return Err(unavailable(format!(
                    "cannot publish an attachment: {error}"
                )));
            }
        }
        let stored = std::fs::read(&path)
            .map_err(|error| unavailable(format!("cannot verify an attachment: {error}")))?;
        if digest_hex(&stored) != digest {
            return Err(corrupt("published attachment does not match its digest"));
        }
        Ok(id)
    }

    fn read_verified(&self, id: &AttachmentId, bytes: u64) -> Result<Vec<u8>, AttachmentError> {
        let path = self.object_path(id)?;
        let data = std::fs::read(&path)
            .map_err(|error| unavailable(format!("cannot read attachment {id}: {error}")))?;
        if data.len() as u64 != bytes {
            return Err(corrupt(
                "stored attachment length does not match its reference",
            ));
        }
        if digest_hex(&data) != id.digest_hex() {
            return Err(corrupt(
                "stored attachment digest does not match its reference",
            ));
        }
        Ok(data)
    }
}

fn normalize_media_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn media_type(format: ImageFormat) -> Result<&'static str, AttachmentError> {
    match format {
        ImageFormat::Png => Ok("image/png"),
        ImageFormat::Jpeg => Ok("image/jpeg"),
        ImageFormat::WebP => Ok("image/webp"),
        ImageFormat::Gif => Ok("image/gif"),
        _ => Err(unsupported("unsupported image format")),
    }
}

fn encode_within(
    image: &DynamicImage,
    has_alpha: bool,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), AttachmentError> {
    let mut scale = 1.0f32;
    let mut smallest: Option<(Vec<u8>, String)> = None;
    for _ in 0..16 {
        let (width, height) = if scale < 1.0 {
            let width = ((image.width() as f32 * scale).round() as u32).max(1);
            let height = ((image.height() as f32 * scale).round() as u32).max(1);
            (width, height)
        } else {
            image.dimensions()
        };
        let scaled = if (width, height) != image.dimensions() {
            image.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
        } else {
            image.clone()
        };
        let mut last_len = usize::MAX;
        if has_alpha {
            let bytes = encode_png(&scaled)?;
            last_len = bytes.len();
            if bytes.len() <= max_bytes {
                return Ok((bytes, "image/png".to_string()));
            }
            if smallest
                .as_ref()
                .is_none_or(|(current, _)| bytes.len() < current.len())
            {
                smallest = Some((bytes, "image/png".to_string()));
            }
        } else {
            for quality in [90u8, 75, 60] {
                let bytes = encode_jpeg(&scaled, quality)?;
                last_len = last_len.min(bytes.len());
                if bytes.len() <= max_bytes {
                    return Ok((bytes, "image/jpeg".to_string()));
                }
                if smallest
                    .as_ref()
                    .is_none_or(|(current, _)| bytes.len() < current.len())
                {
                    smallest = Some((bytes, "image/jpeg".to_string()));
                }
            }
        }
        if width == 1 && height == 1 {
            break;
        }
        let ratio = if last_len > max_bytes && max_bytes > 0 {
            (max_bytes as f32 / last_len as f32)
                .sqrt()
                .clamp(0.45, 0.80)
        } else {
            0.78
        };
        scale *= ratio;
    }
    smallest
        .filter(|(bytes, _)| bytes.len() <= max_bytes)
        .ok_or_else(|| too_large("image cannot be encoded within the byte limit"))
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, AttachmentError> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|_| invalid("image could not be encoded as PNG"))?;
    Ok(bytes)
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, AttachmentError> {
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .encode_image(image)
        .map_err(|_| invalid("image could not be encoded as JPEG"))?;
    Ok(bytes)
}

fn fit(width: u32, height: u32, max_dimension: u32, max_pixels: u64) -> (u32, u32) {
    fit_box(width, height, max_dimension, max_dimension, max_pixels)
}

fn fit_box(
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
    max_pixels: u64,
) -> (u32, u32) {
    let width = width.max(1);
    let height = height.max(1);
    let scale = (f64::from(max_width.max(1)) / f64::from(width))
        .min(f64::from(max_height.max(1)) / f64::from(height))
        .min((max_pixels.max(1) as f64 / (f64::from(width) * f64::from(height))).sqrt())
        .min(1.0);
    if scale >= 1.0 {
        return (width, height);
    }
    (
        (f64::from(width) * scale).round().max(1.0) as u32,
        (f64::from(height) * scale).round().max(1.0) as u32,
    )
}

fn encoded_dimensions(bytes: &[u8]) -> Result<(u32, u32), AttachmentError> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid("encoded image header is unreadable"))?
        .into_dimensions()
        .map_err(|_| invalid("encoded image dimensions are unreadable"))
}

fn digest_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn clean_name(value: &str) -> String {
    let leaf = value
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(value)
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    leaf.trim().chars().take(255).collect()
}

fn invalid(message: impl Into<String>) -> AttachmentError {
    AttachmentError::new(ErrorCode::AttachmentInvalid, message)
}

fn unsupported(message: impl Into<String>) -> AttachmentError {
    AttachmentError::new(ErrorCode::AttachmentUnsupported, message)
}

fn too_large(message: impl Into<String>) -> AttachmentError {
    AttachmentError::new(ErrorCode::AttachmentTooLarge, message)
}

fn corrupt(message: impl Into<String>) -> AttachmentError {
    AttachmentError::new(ErrorCode::AttachmentCorrupt, message)
}

fn unavailable(message: impl Into<String>) -> AttachmentError {
    AttachmentError::new(ErrorCode::AttachmentUnavailable, message)
}
