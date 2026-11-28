//! Shared media attachment policy.

/// Base64 payload bytes accepted per image attachment.
pub const MAX_IMAGE_BASE64_BYTES: usize = 5 * 1024 * 1024;

/// Image blocks retained in one provider request. Older images become a text
/// placeholder instead of being dropped silently.
pub const MAX_MEDIA_PER_REQUEST: usize = 20;

#[must_use]
pub fn supported_image_mime(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}
