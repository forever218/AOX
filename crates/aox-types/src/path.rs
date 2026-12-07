//! Path spellings shared by durable records and clients.

use std::path::{Path, PathBuf};

/// The path without Windows' verbatim prefix. `\\?\UNC\` becomes a plain
/// network path; `\\?\C:\` becomes a normal drive path. Verbatim device paths
/// such as `\\?\Volume{GUID}\...` are left intact so the policy can reject
/// them instead of resolving a stripped relative path against the cwd.
#[must_use]
pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        if is_drive_path(rest) {
            PathBuf::from(rest)
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    }
}

fn is_drive_path(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// The path as a display string, without Windows' verbatim prefix.
#[must_use]
pub fn display_path(path: &Path) -> String {
    plain_path(path).to_string_lossy().into_owned()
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
        assert_eq!(
            plain_path(Path::new(r"\\?\E:\work")),
            PathBuf::from(r"E:\work")
        );
        assert_eq!(
            plain_path(Path::new(r"\\?\Volume{0123}\Windows")),
            PathBuf::from(r"\\?\Volume{0123}\Windows")
        );
        assert_eq!(
            plain_path(Path::new(r"\\?\GLOBALROOT\Device\HarddiskVolume1")),
            PathBuf::from(r"\\?\GLOBALROOT\Device\HarddiskVolume1")
        );
    }
}
