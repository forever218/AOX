//! Bounded PDF text extraction. This is a structural stream scanner, not a
//! full PDF renderer: it reads literal and hex strings from content streams
//! (uncompressed or FlateDecode) and ignores layout.

use std::io::Read;
use std::ops::RangeInclusive;
use std::path::Path;

use aox_tools::{AttachmentSink, Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ContentBlock, ErrorCode, ToolResult, ToolSchema};
use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

const MAX_PDF_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_OUTPUT_CHARS: usize = 32_000;
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
const MAX_INFLATED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PDF_STREAMS: usize = 4_096;
const MAX_PDF_PAGES_RANGE: usize = 50;

pub struct PdfReadTool;

impl Tool for PdfReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "read_pdf",
                "Extract bounded text from a PDF file and attach an inline PDF document block when within the document size limit.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "file_path": {"type": "string"},
                        "include_document": {"type": "boolean"},
                        "pages": {"type": "string", "description": "Optional 1-based page or page range (e.g. '1-5' or '3')."}
                    },
                    "required": ["file_path"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
        .with_search_hint("read_pdf: extract text and document block from a PDF document")
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = crate::required_str(&input, "file_path")?.to_string();
            let include_document = input
                .get("include_document")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let pages = input
                .get("pages")
                .and_then(Value::as_str)
                .map(parse_pages_range)
                .transpose()?;
            let ctx_clone = context.clone();
            let (text, document) = tokio::task::spawn_blocking(move || {
                let path = crate::resolve_file(&ctx_clone, &raw_path)?;
                read_pdf_with_document(
                    &path,
                    include_document,
                    pages,
                    ctx_clone.attachment_sink.as_deref(),
                )
            })
            .await
            .map_err(|error| ToolError::new(format!("PDF read failed: {error}")))??;
            let mut result = crate::text_result(&context, text, false);
            if let Some(document) = document {
                result.content.push(document);
            }
            Ok(result)
        })
    }
}

fn parse_pages_range(raw: &str) -> Result<RangeInclusive<usize>, ToolError> {
    let trimmed = raw.trim();
    let invalid = || {
        ToolError::new(format!(
            "invalid PDF pages range '{raw}'; expected 'N' or 'N-M' (1-based, max {MAX_PDF_PAGES_RANGE} pages)"
        ))
        .with_code(ErrorCode::InvalidArguments)
    };
    let (start, end) = if let Some((left, right)) = trimmed.split_once('-') {
        let start = left.trim().parse::<usize>().map_err(|_| invalid())?;
        let end = right.trim().parse::<usize>().map_err(|_| invalid())?;
        (start, end)
    } else {
        let page = trimmed.parse::<usize>().map_err(|_| invalid())?;
        (page, page)
    };
    if start == 0 || end < start || (end - start + 1) > MAX_PDF_PAGES_RANGE {
        return Err(invalid());
    }
    Ok(start..=end)
}

#[cfg_attr(not(test), allow(dead_code))]
fn read_pdf(path: &Path) -> Result<String, ToolError> {
    read_pdf_with_document(path, false, None, None).map(|(text, _)| text)
}

fn read_pdf_with_document(
    path: &Path,
    include_document: bool,
    pages: Option<RangeInclusive<usize>>,
    attachment_sink: Option<&dyn AttachmentSink>,
) -> Result<(String, Option<ContentBlock>), ToolError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if metadata.len() > MAX_PDF_BYTES {
        return Err(ToolError::new(format!(
            "{} exceeds the PDF size limit",
            path.display()
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if !bytes.starts_with(b"%PDF") {
        return Err(ToolError::new(format!(
            "{} is not a PDF document",
            path.display()
        )));
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToString::to_string);
    let document = if include_document {
        if bytes.len() <= MAX_DOCUMENT_BYTES {
            Some(ContentBlock::Document {
                data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                media_type: "application/pdf".to_string(),
                name: file_name,
            })
        } else if let Some(sink) = attachment_sink {
            let name = file_name.as_deref().unwrap_or("document.pdf");
            sink.save_file(&bytes, name)
                .ok()
                .map(|attachment| ContentBlock::FileRef { attachment })
        } else {
            None
        }
    } else {
        None
    };
    let mut text = String::new();
    let mut found_stream = false;
    let mut stream_ordinal = 0usize;
    let mut scanned_streams = 0usize;
    let mut index = 0usize;
    while let Some(offset) = find(&bytes[index..], b"stream") {
        if scanned_streams >= MAX_PDF_STREAMS {
            break;
        }
        scanned_streams += 1;
        let start = index + offset;
        let dictionary_start = start.saturating_sub(512);
        let dictionary = &bytes[dictionary_start..start];
        let Some(data_start) = stream_data_start(&bytes, start) else {
            index = start + 6;
            continue;
        };
        let Some(end_offset) = find(&bytes[data_start..], b"endstream") else {
            break;
        };
        let mut data = &bytes[data_start..data_start + end_offset];
        if data.len() > MAX_STREAM_BYTES {
            data = &data[..MAX_STREAM_BYTES];
        }
        let decoded = if contains(dictionary, b"/FlateDecode") {
            inflate(data).unwrap_or_default()
        } else {
            data.to_vec()
        };
        if !decoded.is_empty() {
            found_stream = true;
            stream_ordinal += 1;
            let in_range = pages
                .as_ref()
                .is_none_or(|range| range.contains(&stream_ordinal));
            if in_range {
                extract_strings(&decoded, &mut text);
            }
        }
        if text.chars().count() >= MAX_OUTPUT_CHARS {
            break;
        }
        index = data_start + end_offset + b"endstream".len();
    }
    if !found_stream || text.trim().is_empty() {
        if let Some(document) = document {
            return Ok((
                format!(
                    "PDF document: {} ({} bytes; no extractable text streams)",
                    path.display(),
                    bytes.len()
                ),
                Some(document),
            ));
        }
        return Err(ToolError::new(format!(
            "{} has no extractable text streams",
            path.display()
        )));
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = crate::truncate_utf8(&text, MAX_OUTPUT_CHARS);
    if text.chars().count() >= MAX_OUTPUT_CHARS {
        text.push_str("\n[PDF text truncated]");
    }
    Ok((text, document))
}

fn stream_data_start(bytes: &[u8], stream: usize) -> Option<usize> {
    let mut index = stream + b"stream".len();
    if bytes.get(index) == Some(&b'\r') {
        index += 1;
    }
    if bytes.get(index) == Some(&b'\n') {
        index += 1;
    }
    (index < bytes.len()).then_some(index)
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut decoder = flate2::read::ZlibDecoder::new(data).take(MAX_INFLATED_BYTES + 1);
    if decoder.read_to_end(&mut output).is_ok()
        && !output.is_empty()
        && (output.len() as u64) <= MAX_INFLATED_BYTES
    {
        return Some(output);
    }
    output.clear();
    let mut decoder = flate2::read::DeflateDecoder::new(data).take(MAX_INFLATED_BYTES + 1);
    decoder.read_to_end(&mut output).ok()?;
    (!output.is_empty() && (output.len() as u64) <= MAX_INFLATED_BYTES).then_some(output)
}

fn extract_strings(content: &[u8], text: &mut String) {
    let mut index = 0usize;
    while index < content.len() && text.chars().count() < MAX_OUTPUT_CHARS {
        match content[index] {
            b'(' => {
                if let Some((value, next)) = literal_string(content, index + 1) {
                    push_decoded(&value, text);
                    index = next;
                    continue;
                }
            }
            b'<' if content.get(index + 1) != Some(&b'<') => {
                if let Some((value, next)) = hex_string(content, index + 1) {
                    push_decoded(&value, text);
                    index = next;
                    continue;
                }
            }
            _ => {}
        }
        index += 1;
    }
}

fn literal_string(content: &[u8], mut index: usize) -> Option<(Vec<u8>, usize)> {
    let mut value = Vec::new();
    let mut depth = 1usize;
    while index < content.len() {
        match content[index] {
            b'\\' => {
                index += 1;
                let escaped = *content.get(index)?;
                match escaped {
                    b'n' => value.push(b'\n'),
                    b'r' => value.push(b'\r'),
                    b't' => value.push(b'\t'),
                    b'b' => value.push(8),
                    b'f' => value.push(12),
                    b'(' | b')' | b'\\' => value.push(escaped),
                    b'\r' => {
                        if content.get(index + 1) == Some(&b'\n') {
                            index += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut octal = u16::from(escaped - b'0');
                        for _ in 0..2 {
                            if let Some(next @ b'0'..=b'7') = content.get(index + 1).copied() {
                                octal = octal * 8 + u16::from(next - b'0');
                                index += 1;
                            } else {
                                break;
                            }
                        }
                        value.push(u8::try_from(octal & 0xff).unwrap_or(0));
                    }
                    other => value.push(other),
                }
                index += 1;
            }
            b'(' => {
                depth += 1;
                value.push(b'(');
                index += 1;
            }
            b')' => {
                depth -= 1;
                index += 1;
                if depth == 0 {
                    return Some((value, index));
                }
                value.push(b')');
            }
            byte => {
                value.push(byte);
                index += 1;
            }
        }
    }
    None
}

fn hex_string(content: &[u8], mut index: usize) -> Option<(Vec<u8>, usize)> {
    let mut digits = Vec::new();
    while index < content.len() {
        match content[index] {
            b'>' => {
                if digits.len() % 2 == 1 {
                    digits.push(b'0');
                }
                let value = digits
                    .chunks(2)
                    .filter_map(|pair| {
                        let text = std::str::from_utf8(pair).ok()?;
                        u8::from_str_radix(text, 16).ok()
                    })
                    .collect();
                return Some((value, index + 1));
            }
            byte if byte.is_ascii_hexdigit() => digits.push(byte),
            _ => return None,
        }
        index += 1;
    }
    None
}

fn push_decoded(bytes: &[u8], text: &mut String) {
    if bytes.starts_with(&[0xfe, 0xff]) {
        for pair in bytes[2..].chunks_exact(2) {
            let value = u16::from_be_bytes([pair[0], pair[1]]);
            if let Some(character) = char::from_u32(u32::from(value)) {
                text.push(character);
            }
        }
    } else {
        for byte in bytes {
            text.push(char::from(*byte));
        }
    }
    text.push('\n');
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf_with(stream: &[u8], filter: &str) -> Vec<u8> {
        let mut bytes = b"%PDF-1.4\n1 0 obj\n<< /Length ".to_vec();
        bytes.extend_from_slice(stream.len().to_string().as_bytes());
        bytes.extend_from_slice(filter.as_bytes());
        bytes.extend_from_slice(b" >>\nstream\n");
        bytes.extend_from_slice(stream);
        bytes.extend_from_slice(b"\nendstream\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
        bytes
    }

    #[test]
    fn uncompressed_literal_and_hex_strings_are_extracted() {
        let stream = b"BT /F1 12 Tf (Hello PDF) Tj <576f726c64> Tj ET";
        let bytes = pdf_with(stream, "");
        let mut text = String::new();
        let mut found = false;
        let mut index = 0;
        while let Some(offset) = find(&bytes[index..], b"stream") {
            let start = index + offset;
            let Some(data_start) = stream_data_start(&bytes, start) else {
                index = start + 6;
                continue;
            };
            let Some(end_offset) = find(&bytes[data_start..], b"endstream") else {
                break;
            };
            found = true;
            extract_strings(&bytes[data_start..data_start + end_offset], &mut text);
            index = data_start + end_offset + 9;
        }
        assert!(found);
        assert!(text.contains("Hello PDF"), "{text}");
        assert!(text.contains("World"), "{text}");
    }

    #[test]
    fn flate_streams_are_inflated() {
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"BT (Compressed text) Tj ET").unwrap();
        let compressed = encoder.finish().unwrap();
        let mut text = String::new();
        extract_strings(&inflate(&compressed).unwrap(), &mut text);
        assert!(text.contains("Compressed text"), "{text}");
    }

    #[test]
    fn pdf_header_is_required() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("not.pdf");
        std::fs::write(&path, b"not a pdf").unwrap();
        assert!(read_pdf(&path).is_err());
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn read_pdf_inflates_a_filtered_stream() {
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"BT (Full PDF text) Tj ET").unwrap();
        let compressed = encoder.finish().unwrap();
        let mut bytes = b"%PDF-1.4\n1 0 obj\n<< /Length ".to_vec();
        bytes.extend_from_slice(compressed.len().to_string().as_bytes());
        bytes.extend_from_slice(b" /Filter /FlateDecode >>\nstream\n");
        bytes.extend_from_slice(&compressed);
        bytes.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("doc.pdf");
        std::fs::write(&path, bytes).unwrap();
        let text = read_pdf(&path).unwrap();
        assert!(text.contains("Full PDF text"), "{text}");
    }

    #[tokio::test]
    async fn read_pdf_tool_attaches_document_block_even_without_text_streams() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("scan.pdf");
        std::fs::write(&path, b"%PDF-1.4\n%%EOF\n").unwrap();
        let context =
            aox_tools::ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path());
        let result = PdfReadTool
            .execute(json!({"file_path": "scan.pdf"}), context)
            .await
            .unwrap();
        assert!(result.text_content().contains("PDF document:"));
        assert!(result.content.iter().any(|block| matches!(
            block,
            ContentBlock::Document { media_type, name, .. }
                if media_type == "application/pdf" && name.as_deref() == Some("scan.pdf")
        )));
    }

    #[tokio::test]
    async fn read_pdf_honors_pages_range_and_rejects_invalid_ranges() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("multi.pdf");
        let mut bytes = b"%PDF-1.4\n".to_vec();
        for (idx, text) in ["PageOne", "PageTwo", "PageThree"].iter().enumerate() {
            let stream = format!("BT ({text}) Tj ET");
            bytes.extend_from_slice(
                format!(
                    "{} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
                    idx + 1,
                    stream.len()
                )
                .as_bytes(),
            );
        }
        bytes.extend_from_slice(b"%%EOF\n");
        std::fs::write(&path, bytes).unwrap();
        let context =
            aox_tools::ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path());
        let page2 = PdfReadTool
            .execute(
                json!({"file_path": "multi.pdf", "pages": "2", "include_document": false}),
                context.clone(),
            )
            .await
            .unwrap();
        let content = page2.text_content();
        assert!(content.contains("PageTwo"), "{content}");
        assert!(!content.contains("PageOne"), "{content}");
        assert!(!content.contains("PageThree"), "{content}");

        let bad = PdfReadTool
            .execute(json!({"file_path": "multi.pdf", "pages": "5-2"}), context)
            .await
            .unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidArguments);
    }
}
