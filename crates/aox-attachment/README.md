# aox-attachment

Content-addressed attachment storage. Every object is named by the SHA-256 of
exactly the bytes on disk; reads re-verify the digest, and identical bytes
deduplicate through an atomic publish.

Images are fully decoded, EXIF-oriented, converted to a single 8-bit sRGB
frame, stripped of metadata, bounded by dimension and byte limits, and encoded
as PNG (alpha) or JPEG. Files are stored verbatim with no normalization. The
store also derives route-sized request images: it never enlarges, and the
encoded result always fits the route byte limit. `ImageRequestTarget::route`
selects the Anthropic, OpenAI, or default bounds.

The crate exposes `AttachmentStore` directly and implements
`aox_tools::AttachmentSink` so tools can store images they receive.
