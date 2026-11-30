//! Path spellings shared by durable records and clients.

use std::path::Path;

/// The path as a display string, without Windows' verbatim prefix.
#[must_use]
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefixes_are_removed() {
        assert_eq!(
            display_path(Path::new(r"\\?\E:\work\report.md")),
            r"E:\work\report.md"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\report.md")),
            r"\\server\share\report.md"
        );
        assert_eq!(
            display_path(Path::new(r"E:\work\report.md")),
            r"E:\work\report.md"
        );
    }
}
