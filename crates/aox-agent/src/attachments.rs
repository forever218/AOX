//! Request-time resolution of content-addressed attachments. The session log
//! keeps references; the model request receives route-sized inline images and
//! readable file text.

use aox_attachment::AttachmentStore;
use aox_types::{ContentBlock, Message};
use base64::Engine as _;

const MAX_INLINE_FILE_BYTES: usize = 64 * 1024;
const MAX_INLINE_FILE_CHARS: usize = 64 * 1024;

/// Replaces image references with inline base64 images projected for the
/// route, and file references with bounded text. References beyond the request
/// media cap become a text placeholder instead of being loaded.
pub(crate) fn needs_resolution(messages: &[Message]) -> bool {
    messages.iter().any(|message| {
        message.content.iter().any(|block| {
            matches!(
                block,
                ContentBlock::ImageRef { .. } | ContentBlock::FileRef { .. }
            )
        })
    })
}

pub(crate) fn resolve(store: Option<&AttachmentStore>, messages: &mut [Message], provider: &str) {
    if !needs_resolution(messages) {
        return;
    }
    let target = aox_attachment::ImageRequestTarget::route(provider);
    let omitted = aox_llm::excess_media(messages);
    for (message_index, message) in messages.iter_mut().enumerate() {
        if !message.content.iter().any(|block| {
            matches!(
                block,
                ContentBlock::ImageRef { .. } | ContentBlock::FileRef { .. }
            )
        }) {
            continue;
        }
        let omitted_blocks = omitted.get(&message_index);
        let mut content = Vec::with_capacity(message.content.len());
        for (block_index, block) in std::mem::take(&mut message.content).into_iter().enumerate() {
            match block {
                ContentBlock::ImageRef { attachment } => {
                    if omitted_blocks.is_some_and(|blocks| blocks.contains(&block_index)) {
                        content.push(ContentBlock::text(
                            "[image omitted: request media limit reached]",
                        ));
                        continue;
                    }
                    let Some(store) = store else {
                        content.push(ContentBlock::text(
                            "[image attachment unavailable: no attachment store]",
                        ));
                        continue;
                    };
                    match store.project_image(&attachment, &target) {
                        Ok(image) => content.push(ContentBlock::Image {
                            source: base64::engine::general_purpose::STANDARD.encode(image.data),
                            media_type: image.media_type,
                        }),
                        Err(error) => content.push(ContentBlock::text(format!(
                            "[image attachment unavailable: {}]",
                            error.message
                        ))),
                    }
                }
                ContentBlock::FileRef { attachment } => {
                    let name = attachment.name.clone();
                    if attachment.bytes > MAX_INLINE_FILE_BYTES as u64 {
                        content.push(ContentBlock::text(format!(
                            "[file {name} ({} bytes)]",
                            attachment.bytes
                        )));
                        continue;
                    }
                    match store.map(|store| store.read_file(&attachment)) {
                        Some(Ok(bytes)) => content.push(file_text(&name, &bytes)),
                        Some(Err(error)) => content.push(ContentBlock::text(format!(
                            "[file {name} unavailable: {}]",
                            error.message
                        ))),
                        None => content.push(ContentBlock::text(format!(
                            "[file {name} unavailable: no attachment store]"
                        ))),
                    }
                }
                other => content.push(other),
            }
        }
        message.content = content;
    }
}

fn file_text(name: &str, bytes: &[u8]) -> ContentBlock {
    if bytes.len() <= MAX_INLINE_FILE_BYTES {
        if let Ok(text) = std::str::from_utf8(bytes) {
            let text = text.chars().take(MAX_INLINE_FILE_CHARS).collect::<String>();
            return ContentBlock::text(format!("[file: {name}]\n{text}"));
        }
    }
    ContentBlock::text(format!("[file: {name} ({} bytes)]", bytes.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_attachment::ImageRequestTarget;
    use aox_types::{Message, MessageRole, MessageSource};

    #[test]
    fn image_refs_become_route_sized_inline_images() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path());
        let image = image::RgbaImage::from_pixel(400, 200, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let attachment = store.save_image(&bytes, None, Some("shot.png")).unwrap();
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageSource::User,
            vec![
                ContentBlock::text("look"),
                ContentBlock::ImageRef {
                    attachment: attachment.clone(),
                },
            ],
        )];
        resolve(Some(&store), &mut messages, "anthropic");
        match &messages[0].content[1] {
            ContentBlock::Image { source, media_type } => {
                assert_eq!(media_type, "image/png");
                assert!(!source.is_empty());
            }
            other => panic!("expected an inline image, got {other:?}"),
        }
        let target = ImageRequestTarget::route("anthropic");
        assert!(store.project_image(&attachment, &target).unwrap().width <= 1568);
    }

    #[test]
    fn file_refs_become_bounded_text_without_paths() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path());
        let attachment = store.save_file(b"hello\nworld\n", "notes.txt").unwrap();
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageSource::User,
            vec![ContentBlock::FileRef {
                attachment: attachment.clone(),
            }],
        )];
        resolve(Some(&store), &mut messages, "openai");
        assert_eq!(
            messages[0].content[0].as_text().unwrap(),
            "[file: notes.txt]\nhello\nworld\n"
        );
    }

    #[test]
    fn a_large_file_ref_is_a_placeholder_without_reading_the_store() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path());
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageSource::User,
            vec![ContentBlock::FileRef {
                attachment: aox_types::FileAttachmentRef {
                    attachment_id: aox_types::AttachmentId::from_digest_hex(&"1".repeat(64)),
                    name: "archive.bin".to_string(),
                    bytes: 70_000,
                },
            }],
        )];
        resolve(Some(&store), &mut messages, "anthropic");
        assert_eq!(
            messages[0].content[0].as_text().unwrap(),
            "[file archive.bin (70000 bytes)]"
        );
    }

    #[test]
    fn refs_beyond_the_media_cap_are_placeholders() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = AttachmentStore::new(temp.path());
        let mut content = Vec::new();
        for index in 0..=aox_types::MAX_MEDIA_PER_REQUEST {
            let label = format!("img-{index:02}.png");
            let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([index as u8, 0, 0, 255]));
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let mut attachment = store.save_image(&png, None, Some(&label)).unwrap();
            attachment.name = Some(label);
            content.push(ContentBlock::ImageRef { attachment });
        }
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageSource::User,
            content,
        )];
        resolve(Some(&store), &mut messages, "openai");
        // Oldest image (index 0) is omitted; newest 20 remain inline images.
        assert!(messages[0].content[0]
            .as_text()
            .is_some_and(|text| text.contains("media limit")));
        assert!(messages[0].content[1..]
            .iter()
            .all(|block| matches!(block, ContentBlock::Image { .. })));
    }
}
