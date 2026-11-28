use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

pub(crate) const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

pub(crate) fn write_message(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

pub(crate) fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut header_bytes = 0usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        header_bytes += read;
        if header_bytes > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "LSP headers exceed the size limit",
            ));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                let parsed = value.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
                })?;
                if parsed == 0 || parsed > MAX_MESSAGE_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "LSP message exceeds the size limit",
                    ));
                }
                length = Some(parsed);
            }
        }
    }
    let length = length.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header")
    })?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let message = serde_json::from_slice(&body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Some(message))
}

/// Converts a 1-based line and 1-based character index into an LSP position.
/// The character index counts Unicode scalar values; the protocol position
/// counts UTF-16 code units.
pub(crate) fn position_for(text: &str, line: u32, character: u32) -> Option<(u32, u32)> {
    if line == 0 || character == 0 {
        return None;
    }
    let target = text
        .split('\n')
        .nth((line - 1) as usize)?
        .trim_end_matches('\r');
    let characters = target.chars().count();
    if (character as usize) > characters + 1 {
        return None;
    }
    let units: usize = target
        .chars()
        .take(character as usize - 1)
        .map(char::len_utf16)
        .sum();
    Some((line - 1, u32::try_from(units).ok()?))
}

pub(crate) fn path_to_uri(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let text = absolute.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for byte in text.bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~');
        if keep {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push_str(&format!("{byte:02X}"));
        }
    }
    uri
}

pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    {
        let trimmed = decoded
            .strip_prefix('/')
            .filter(|path| path.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(&decoded);
        Some(PathBuf::from(trimmed.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded))
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                output.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_round_trips_and_rejects_oversized_messages() {
        let message = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": null});
        let mut bytes = Vec::new();
        write_message(&mut bytes, &message).unwrap();
        let mut reader = io::BufReader::new(bytes.as_slice());
        assert_eq!(read_message(&mut reader).unwrap(), Some(message));

        let mut reader = io::BufReader::new(b"Content-Length: 999999999\r\n\r\n{}".as_slice());
        assert!(read_message(&mut reader).is_err());
    }

    #[test]
    fn positions_count_utf16_units_and_validate_bounds() {
        let text = "a\u{1F600}b\r\nsecond";
        assert_eq!(position_for(text, 1, 1), Some((0, 0)));
        assert_eq!(position_for(text, 1, 2), Some((0, 1)));
        assert_eq!(position_for(text, 1, 3), Some((0, 3)));
        assert_eq!(position_for(text, 2, 1), Some((1, 0)));
        assert_eq!(position_for(text, 0, 1), None);
        assert_eq!(position_for(text, 1, 0), None);
        assert_eq!(position_for(text, 9, 1), None);
        assert_eq!(position_for(text, 2, 8), None);
    }

    #[test]
    fn uris_round_trip_windows_paths() {
        #[cfg(windows)]
        {
            let path = Path::new("C:/work dir/a b.rs");
            let uri = path_to_uri(path);
            assert_eq!(uri, "file:///C:/work%20dir/a%20b.rs");
            assert_eq!(
                uri_to_path(&uri).unwrap(),
                PathBuf::from("C:\\work dir\\a b.rs")
            );
        }
        #[cfg(not(windows))]
        {
            let path = Path::new("/work/a b.rs");
            assert_eq!(path_to_uri(path), "file:///work/a%20b.rs");
            assert_eq!(uri_to_path("file:///work/a%20b.rs").unwrap(), path);
        }
    }
}
