# aox-types

Core contracts shared by every AOX crate

`AttachmentId` is a canonical `sha256:<64 lowercase hex>` identity.
`ImageAttachmentRef` and `FileAttachmentRef` are durable references with no path
or inline bytes. `ContentBlock` keeps legacy `Image`/`File` variants for old
logs and adds `ImageRef`/`FileRef` for content-addressed attachments.
