use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aox_api::{CoreHandle, CoreSettings, PermissionMode};
use aox_llm::{BlockType, FinishReason, LlmAdapter, LlmError, ModelRequest, StreamChunk};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::CancellationToken;
use aox_types::{ContentBlock, Message, MessageRole, MessageSource, TokenUsage};
use futures_core::stream::BoxStream;
use tempfile::TempDir;

fn settings(workspace: &Path) -> CoreSettings {
    CoreSettings {
        provider: "capture".to_string(),
        model: "capture-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::BypassPermissions,
        goal_round_driver: false,
        ..CoreSettings::default()
    }
}

struct CaptureAdapter {
    requests: Arc<Mutex<Vec<Vec<Message>>>>,
    calls: AtomicUsize,
}

impl LlmAdapter for CaptureAdapter {
    fn name(&self) -> &str {
        "capture"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.requests
            .lock()
            .unwrap()
            .push(request.messages.as_ref().clone());
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async_stream::stream! {
            yield Ok(StreamChunk::BlockStart { index: 0, block_type: BlockType::Text });
            yield Ok(StreamChunk::TextDelta { index: 0, text: "seen".to_string() });
            yield Ok(StreamChunk::Usage(TokenUsage::default()));
            yield Ok(StreamChunk::Finish { reason: FinishReason::Stop, replay_state: None });
        })
    }
}

#[tokio::test]
async fn attachments_are_logged_as_refs_and_projected_for_the_request() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let adapter = Arc::new(CaptureAdapter {
        requests: requests.clone(),
        calls: AtomicUsize::new(0),
    });
    let agent = aox_api::local_agent(adapter, &settings(&workspace)).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.set_goal_round_driver(false);

    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        8,
        8,
        image::Rgba([9, 8, 7, 255]),
    ))
    .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
    .unwrap();
    let image = core
        .attachments()
        .save_image(&png, Some("image/png"), Some("shot.png"))
        .unwrap();
    let file = core
        .attachments()
        .save_file(b"notes\n", "notes.txt")
        .unwrap();
    let message = Message::new(
        MessageRole::User,
        MessageSource::User,
        vec![
            ContentBlock::text("look"),
            ContentBlock::ImageRef {
                attachment: image.clone(),
            },
            ContentBlock::FileRef {
                attachment: file.clone(),
            },
        ],
    );
    core.submit_message(message).unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let requests = requests.lock().unwrap();
    let content = &requests[0].last().unwrap().content;
    assert!(content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { source, .. } if !source.is_empty())));
    assert!(!content
        .iter()
        .any(|block| matches!(block, ContentBlock::ImageRef { .. })));
    assert!(content.iter().any(|block| block
        .as_text()
        .is_some_and(|text| text.contains("[file: notes.txt]\nnotes"))));

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    let logged = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::UserMessage { message }
                if message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ImageRef { .. })) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("the attachment reference is logged");
    assert!(logged.content.iter().any(|block| matches!(
        block,
        ContentBlock::ImageRef { attachment } if attachment.attachment_id == image.attachment_id
    )));
    let json = serde_json::to_string(&logged.content).unwrap();
    assert!(
        !json.contains("\"type\":\"image\""),
        "no inline image bytes are logged"
    );
    assert!(json.contains("image_ref"));
    assert!(json.contains("file_ref"));
}
