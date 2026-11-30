//! Composer attachments: `@path` tokens become content-addressed image or file
//! references. The session log never stores inline image bytes or local paths.

use std::path::{Path, PathBuf};

use aox_api::{ContentBlock, Message, MessageRole, MessageSource};
use aox_attachment::AttachmentStore;
use aox_types::MAX_MEDIA_PER_REQUEST;

/// Builds the user message for the composer. Tokens shaped like `@path` that
/// resolve to a workspace file are stored by content address and become an
/// image or file reference block; other tokens stay in the text unchanged.
pub fn user_message(
    input: &str,
    workspace: &Path,
    store: Option<&AttachmentStore>,
) -> Result<Message, String> {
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
        let Some(store) = store else {
            return Err("the attachment store is unavailable".to_string());
        };
        let bytes = std::fs::read(&path).map_err(|error| format!("cannot read {raw}: {error}"))?;
        let name = path.file_name().map_or_else(
            || raw.to_string(),
            |name| name.to_string_lossy().to_string(),
        );
        match image_media_type(&path) {
            Some(media_type) => {
                let attachment = store
                    .save_image(&bytes, Some(media_type), Some(&name))
                    .map_err(|error| format!("{raw}: {error}"))?;
                blocks.push(ContentBlock::ImageRef { attachment });
            }
            None => {
                let attachment = store
                    .save_file(&bytes, &name)
                    .map_err(|error| format!("{raw}: {error}"))?;
                blocks.push(ContentBlock::FileRef { attachment });
            }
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
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn image_and_file_tokens_become_content_addressed_refs() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path().join("attachments"));
        write(&temp.path().join("shot.png"), &png());
        write(&temp.path().join("notes.txt"), b"notes");
        let message = user_message("@shot.png and @notes.txt", temp.path(), Some(&store)).unwrap();
        assert_eq!(message.content.len(), 3);
        assert_eq!(
            message.content[0].as_text().unwrap(),
            "@shot.png and @notes.txt"
        );
        match &message.content[1] {
            ContentBlock::ImageRef { attachment } => {
                assert_eq!(attachment.media_type, "image/png");
                assert_eq!(attachment.name.as_deref(), Some("shot.png"));
                assert!(attachment.attachment_id.is_valid());
                assert!(!store.read_image(attachment).unwrap().is_empty());
            }
            other => panic!("expected an image reference, got {other:?}"),
        }
        match &message.content[2] {
            ContentBlock::FileRef { attachment } => {
                assert_eq!(attachment.name, "notes.txt");
                assert_eq!(store.read_file(attachment).unwrap(), b"notes");
            }
            other => panic!("expected a file reference, got {other:?}"),
        }
    }

    #[test]
    fn missing_tokens_stay_text() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path().join("attachments"));
        let message = user_message("@missing.png please", temp.path(), Some(&store)).unwrap();
        assert_eq!(message.content.len(), 1);
        assert_eq!(message.text(), "@missing.png please");
    }

    #[test]
    fn too_many_attachments_are_rejected_and_a_store_is_required() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path().join("attachments"));
        for index in 0..=MAX_MEDIA_PER_REQUEST {
            write(&temp.path().join(format!("f{index}.txt")), b"x");
        }
        let tokens = (0..=MAX_MEDIA_PER_REQUEST)
            .map(|index| format!("@f{index}.txt"))
            .collect::<Vec<_>>()
            .join(" ");
        let error = user_message(&tokens, temp.path(), Some(&store)).unwrap_err();
        assert!(error.contains("at most"), "{error}");
        write(&temp.path().join("file.txt"), b"x");
        let error = user_message("@file.txt", temp.path(), None).unwrap_err();
        assert!(error.contains("attachment store"), "{error}");
    }
}
