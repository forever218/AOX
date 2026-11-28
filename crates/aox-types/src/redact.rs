//! Secret redaction for logs, errors, and durable session events.

use serde_json::Value;

const REDACTED: &str = "[REDACTED]";
const REDACTED_KEY: &str = "[REDACTED PRIVATE KEY]";

const PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "ASIA",
    "AIza",
];

const SENSITIVE_KEY_SUFFIXES: &[&str] = &[
    "apikey",
    "accesstoken",
    "authtoken",
    "refreshtoken",
    "clientsecret",
    "password",
    "passwd",
    "privatekey",
    "subscriptionkey",
    "secret",
    "token",
    "authorization",
];

#[must_use]
pub fn redact_secrets(input: &str) -> String {
    if !has_secret_hint(input) {
        return input.to_string();
    }
    let mut output = redact_private_keys(input);
    output = redact_authorization_headers(&output);
    output = redact_bearer_tokens(&output);
    output = redact_prefixed_tokens(&output);
    output = redact_assignments(&output);
    output = redact_url_userinfo(&output);
    output
}

pub fn redact_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact_secrets(text),
        Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if is_sensitive_key(key) {
                    *item = Value::String(REDACTED.to_string());
                } else {
                    redact_value(item);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_lowercase())
        .collect::<String>();
    let normalized = normalized.trim_end_matches(|character: char| character.is_ascii_digit());
    SENSITIVE_KEY_SUFFIXES
        .iter()
        .any(|candidate| normalized == *candidate || normalized.ends_with(candidate))
}

fn has_secret_hint(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    PREFIXES
        .iter()
        .any(|prefix| lower.contains(&prefix.to_ascii_lowercase()))
        || has_sensitive_key_token(input)
        || lower.contains("bearer ")
        || lower.contains("private key")
        || (input.contains("://") && input.contains('@'))
}

fn has_sensitive_key_token(input: &str) -> bool {
    let bytes = input.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !key_boundary(bytes, index) {
            index += 1;
            continue;
        }
        let start = index;
        let mut end = start;
        while end < bytes.len() && is_key_byte(bytes[end]) {
            end += 1;
        }
        if end > start && is_sensitive_key(&input[start..end]) {
            return true;
        }
        index = end.max(index + 1);
    }
    false
}

/// Replaces URL userinfo with `***` while keeping the scheme, host, and path.
fn redact_url_userinfo(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index + 3 <= bytes.len() {
        if &bytes[index..index + 3] == b"://" {
            let start = index + 3;
            let mut end = start;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'/' | b'?' | b'#')
            {
                end += 1;
            }
            if let Some(at) = input[start..end].rfind('@') {
                let at = start + at;
                output.push_str(&input[copied..start]);
                output.push_str("***");
                copied = at;
                index = at + 1;
                continue;
            }
        }
        index += 1;
    }
    output.push_str(&input[copied..]);
    output
}

fn redact_private_keys(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut inside_key = false;
    for line in input.split_inclusive('\n') {
        let trimmed = line.trim();
        if inside_key {
            if trimmed.starts_with("-----END") && trimmed.contains("PRIVATE KEY-----") {
                inside_key = false;
            }
            continue;
        }
        // A header may follow other text on the same line; the body starts on
        // the next line.
        if let Some(marker) = line.find("-----BEGIN") {
            if line[marker..].contains("PRIVATE KEY-----") {
                output.push_str(&line[..marker]);
                output.push_str(REDACTED_KEY);
                if line.ends_with('\n') {
                    output.push('\n');
                }
                inside_key = true;
                continue;
            }
        }
        output.push_str(line);
    }
    output
}

/// A header may use any authentication scheme (`Basic`, `Digest`, vendor
/// tokens), so the whole value after `authorization:` is redacted.
fn redact_authorization_headers(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        let header_start =
            index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
        if header_start && starts_with_ignore_ascii_case(&bytes[index..], b"authorization") {
            let mut cursor = index + "authorization".len();
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            if cursor < bytes.len() && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                cursor += 1;
            }
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            if cursor < bytes.len() && (bytes[cursor] == b':' || bytes[cursor] == b'=') {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                let value_start = cursor;
                let mut end = cursor;
                while end < bytes.len()
                    && bytes[end] != b'\n'
                    && bytes[end] != b'"'
                    && bytes[end] != b'\''
                {
                    end += 1;
                }
                if end > value_start {
                    output.push_str(&input[copied..value_start]);
                    output.push_str(REDACTED);
                    copied = end;
                    index = end;
                    continue;
                }
            }
        }
        index += 1;
    }
    output.push_str(&input[copied..]);
    output
}

fn redact_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if word_boundary(bytes, index) && starts_with_ignore_ascii_case(&bytes[index..], b"bearer")
        {
            let mut value_start = index + "bearer".len();
            if value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                    value_start += 1;
                }
                let mut value_end = value_start;
                while value_end < bytes.len() && is_token_byte(bytes[value_end]) {
                    value_end += 1;
                }
                if value_end > value_start {
                    output.push_str(&input[copied..value_start]);
                    output.push_str(REDACTED);
                    copied = value_end;
                    index = value_end;
                    continue;
                }
            }
        }
        index += 1;
    }
    output.push_str(&input[copied..]);
    output
}

fn redact_prefixed_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if word_boundary(bytes, index) {
            if let Some(prefix) = PREFIXES
                .iter()
                .find(|prefix| starts_with_ignore_ascii_case(&bytes[index..], prefix.as_bytes()))
            {
                let mut end = index + prefix.len();
                while end < bytes.len() && is_token_byte(bytes[end]) {
                    end += 1;
                }
                if end.saturating_sub(index + prefix.len()) >= 4 {
                    output.push_str(&input[copied..index]);
                    output.push_str(REDACTED);
                    copied = end;
                    index = end;
                    continue;
                }
            }
        }
        index += 1;
    }
    output.push_str(&input[copied..]);
    output
}

fn redact_assignments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if !key_boundary(bytes, index) {
            index += 1;
            continue;
        }
        let start = index;
        let mut end = start;
        while end < bytes.len() && is_key_byte(bytes[end]) {
            end += 1;
        }
        if end == start || !is_sensitive_key(&input[start..end]) {
            index = end.max(index + 1);
            continue;
        }
        let mut cursor = end;
        if cursor < bytes.len() && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
            cursor += 1;
        }
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || (bytes[cursor] != b'=' && bytes[cursor] != b':') {
            index = end.max(index + 1);
            continue;
        }
        let separator = bytes[cursor];
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            index = end.max(index + 1);
            continue;
        }
        let quoted = if bytes[cursor] == b'"' || bytes[cursor] == b'\'' {
            let quote = bytes[cursor];
            cursor += 1;
            Some(quote)
        } else {
            None
        };
        let value_start = cursor;
        let mut value_end = match quoted {
            Some(quote) => {
                let mut end = cursor;
                while end < bytes.len() && bytes[end] != quote {
                    end += 1;
                }
                end
            }
            None => {
                let mut end = cursor;
                while end < bytes.len() && !is_value_delimiter(bytes[end]) {
                    end += 1;
                }
                end
            }
        };
        if separator == b':' && quoted.is_none() {
            if looks_like_type(&input[value_start..value_end]) {
                index = value_end.max(index + 1);
                continue;
            }
            let mut end = value_start;
            while end < bytes.len()
                && bytes[end] != b'\n'
                && bytes[end] != b'"'
                && bytes[end] != b'\''
            {
                end += 1;
            }
            value_end = end;
        }
        if value_end > value_start && &input[value_start..value_end] != REDACTED {
            output.push_str(&input[copied..value_start]);
            output.push_str(REDACTED);
            copied = value_end;
            index = value_end;
            continue;
        }
        index = value_end.max(index + 1);
    }
    output.push_str(&input[copied..]);
    output
}

fn key_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_key_byte(bytes[index - 1])
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn looks_like_type(value: &str) -> bool {
    let value = value.trim();
    matches!(
        value,
        "String"
            | "&str"
            | "str"
            | "bool"
            | "char"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
            | "PathBuf"
            | "Path"
            | "Value"
            | "Duration"
    ) || value.starts_with("Option<")
        || value.starts_with("Vec<")
        || value.starts_with("Box<")
        || value.starts_with("Arc<")
        || value.starts_with("HashMap<")
        || value.starts_with("BTreeMap<")
        || value.starts_with('&')
        || value.starts_with('[')
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn word_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_word_byte(bytes[index - 1])
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'+' | b'/' | b'~' | b'=')
}

fn is_value_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b',' | b';' | b'}' | b']' | b')' | b'&')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_userinfo_is_redacted_without_touching_host_or_path() {
        let input = "GET https://alice:hunter2@example.com/a/b?q=1 ok";
        let output = redact_secrets(input);
        assert_eq!(output, "GET https://***@example.com/a/b?q=1 ok");
        assert_eq!(redact_secrets("plain text"), "plain text");
        assert_eq!(
            redact_secrets("mail alice@example.com"),
            "mail alice@example.com"
        );
        assert_eq!(
            redact_secrets("Authorization: Basic dXNlcjpwYXNz"),
            "Authorization: [REDACTED]"
        );
        assert_eq!(
            redact_secrets("authorization=\"Token abc\""),
            "authorization=\"[REDACTED]\""
        );
        let proxy = redact_secrets("Proxy-Authorization: Basic abc");
        assert!(!proxy.contains("abc"));
        assert!(proxy.contains("[REDACTED]"));
    }

    #[test]
    fn credential_shapes_are_redacted() {
        let url = redact_secrets("https://alice:p'a)s,s@example.com/x");
        assert!(!url.contains("p'a)s"));
        assert!(url.contains("***@example.com/x"));

        let query = redact_secrets("https://example.com?email=alice@example.com");
        assert_eq!(query, "https://example.com?email=alice@example.com");

        let spaced = redact_secrets("authorization : Basic abc");
        assert!(!spaced.contains("abc"));

        let pem = redact_secrets(
            "tls error: -----BEGIN PRIVATE KEY-----
MIIBsecret
-----END PRIVATE KEY-----",
        );
        assert!(!pem.contains("MIIBsecret"));
        assert!(pem.contains("[REDACTED PRIVATE KEY]"));

        let yaml = redact_secrets(
            "password: hunter2
name: ok",
        );
        assert!(!yaml.contains("hunter2"));
        assert!(yaml.contains("name: ok"));

        let code = "struct Creds { password: String, token: Option<String> }";
        assert_eq!(redact_secrets(code), code);

        let bearer = redact_secrets("Bearer abc+def/ghi==");
        assert!(!bearer.contains("abc+def"));

        let mut json = serde_json::json!({
            "accessToken": "hunter2",
            "x-api-key": "abcdef",
        });
        redact_value(&mut json);
        assert_eq!(json["accessToken"], "[REDACTED]");
        assert_eq!(json["x-api-key"], "[REDACTED]");

        for text in [
            "x-api-key: abc123",
            "X-Api-Key: abc123",
            "x_api_key: abc123",
            "accessToken: abc123",
            "Ocp-Apim-Subscription-Key: abc123",
            "db-password: abc123",
            "{\"x-api-key\":\"abc123\"}",
        ] {
            let redacted = redact_secrets(text);
            assert!(!redacted.contains("abc123"), "{text} -> {redacted}");
        }
    }
}
