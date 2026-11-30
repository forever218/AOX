use aox_tools::AttachmentSink;
use aox_types::{AttachmentError, FileAttachmentRef, ImageAttachmentRef};

use crate::AttachmentStore;

impl AttachmentSink for AttachmentStore {
    fn save_image(
        &self,
        data: &[u8],
        media_type: Option<&str>,
        name: Option<&str>,
    ) -> Result<ImageAttachmentRef, AttachmentError> {
        AttachmentStore::save_image(self, data, media_type, name)
    }

    fn save_file(&self, data: &[u8], name: &str) -> Result<FileAttachmentRef, AttachmentError> {
        AttachmentStore::save_file(self, data, name)
    }
}
