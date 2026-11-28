//! Composer attachments: `@path` tokens become image or file content blocks.

use std::path::{Path, PathBuf};

use aox_api::{ContentBlock, Message, MessageRole, MessageSource};
use aox_types::{supported_image_mime, MAX_IMAGE_BASE64_BYTES, MAX_MEDIA_PER_REQUEST};
use base64::Engine as _;

/// Builds the user message for the composer. Tokens shaped like `@path` that
/// resolve to a workspace file become an image (read and base64 encoded) or a
/// file reference block; other tokens stay in the text unchanged.
pub fn user_message(input: &str, workspace: &Path) -> Result<Message, String> {
    let mut blocks = vec![ContentBlock::text(input)];
    let mut attachments = 0usize;
    for token in input.split_whitespace() {
        let Some(raw) = token.strip_prefix('@') else {
            continue;
        };
        let raw = raw.trim_matches(|character| character == '"' || character == '\'');
        if raw.is_empty() {
            continue;
        }
        let path = resolve(workspace, raw);
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        match image_media_type(&path) {
            Some(media_type) => {
                let bytes =
                    std::fs::read(&path).map_err(|error| format!("cannot read {raw}: {error}"))?;
                let encoded_len = bytes.len().saturating_add(2) / 3 * 4;
                if encoded_len > MAX_IMAGE_BASE64_BYTES {
                    return Err(format!("{raw} exceeds the 5 MiB image attachment limit"));
                }
                blocks.push(ContentBlock::Image {
                    source: base64::engine::general_purpose::STANDARD.encode(&bytes),
                    media_type: media_type.to_string(),
                });
            }
            None => blocks.push(ContentBlock::File {
                path: raw.to_string(),
                media_type: None,
            }),
        }
        attachments += 1;
    }
    if attachments > MAX_MEDIA_PER_REQUEST {
        return Err(format!(
            "at most {MAX_MEDIA_PER_REQUEST} attachments are allowed per message"
        ));
    }
    Ok(Message::new(MessageRole::User, MessageSource::User, blocks))
}

fn resolve(workspace: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    }
}

fn image_media_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let media_type = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    supported_image_mime(media_type).then_some(media_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn image_and_file_tokens_become_blocks() {
        let temp = tempfile::TempDir::new().unwrap();
        write(&temp.path().join("shot.png"), b"\x89PNG\r\n\x1a\n");
        write(&temp.path().join("notes.txt"), b"notes");
        let message = user_message("@shot.png and @notes.txt", temp.path()).unwrap();
        assert_eq!(message.content.len(), 3);
        assert_eq!(
            message.content[0].as_text().unwrap(),
            "@shot.png and @notes.txt"
        );
        match &message.content[1] {
            ContentBlock::Image { source, media_type } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(
                    source,
                    &base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\n")
                );
            }
            other => panic!("expected an image block, got {other:?}"),
        }
        match &message.content[2] {
            ContentBlock::File { path, .. } => assert_eq!(path, "notes.txt"),
            other => panic!("expected a file block, got {other:?}"),
        }
    }

    #[test]
    fn missing_tokens_stay_text() {
        let temp = tempfile::TempDir::new().unwrap();
        let message = user_message("@missing.png please", temp.path()).unwrap();
        assert_eq!(message.content.len(), 1);
        assert_eq!(message.text(), "@missing.png please");
    }

    #[test]
    fn oversized_images_and_too_many_attachments_are_rejected() {
        let temp = tempfile::TempDir::new().unwrap();
        write(&temp.path().join("big.png"), &vec![0u8; 4_000_000]);
        let error = user_message("@big.png", temp.path()).unwrap_err();
        assert!(error.contains("5 MiB"), "{error}");
        for index in 0..=MAX_MEDIA_PER_REQUEST {
            write(&temp.path().join(format!("f{index}.txt")), b"x");
        }
        let tokens = (0..=MAX_MEDIA_PER_REQUEST)
            .map(|index| format!("@f{index}.txt"))
            .collect::<Vec<_>>()
            .join(" ");
        let error = user_message(&tokens, temp.path()).unwrap_err();
        assert!(error.contains("at most"), "{error}");
    }
}
