use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use serde::Serialize;

use crate::state::display_path;

const TEXT_PREVIEW_LIMIT: u64 = 512 * 1024;
const MEDIA_PREVIEW_LIMIT: u64 = 12 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct FilePreview {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub mime: String,
    pub kind: String,
    pub text: Option<String>,
    pub base64: Option<String>,
    pub truncated: bool,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_dir(project: String, path: String) -> Result<Vec<FsEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || list_dir_sync(&project, &path))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_files(project: String, query: String) -> Result<Vec<FsEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || search_files_sync(&project, &query))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn read_file(project: String, path: String) -> Result<FilePreview, String> {
    tauri::async_runtime::spawn_blocking(move || read_file_sync(&project, &path))
        .await
        .map_err(|error| error.to_string())?
}

fn read_file_sync(project: &str, path: &str) -> Result<FilePreview, String> {
    let (_root, file) = validated(project, path)?;
    if !file.is_file() {
        return Err("the path is not a file".to_string());
    }
    let metadata = fs::metadata(&file).map_err(|error| error.to_string())?;
    let name = file
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = file
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = mime_for(&extension);
    let kind = kind_for(&extension);
    let base = FilePreview {
        name,
        path: display_path(&file),
        size: metadata.len(),
        mime: mime.to_string(),
        kind: kind.to_string(),
        text: None,
        base64: None,
        truncated: false,
    };

    if kind == "text" {
        let mut handle = fs::File::open(&file).map_err(|error| error.to_string())?;
        let mut buffer = Vec::new();
        handle
            .by_ref()
            .take(TEXT_PREVIEW_LIMIT + 4)
            .read_to_end(&mut buffer)
            .map_err(|error| error.to_string())?;
        let truncated = metadata.len() > TEXT_PREVIEW_LIMIT;
        buffer.truncate(TEXT_PREVIEW_LIMIT as usize);
        if let Some(text) = decode_utf16(&buffer) {
            return Ok(FilePreview {
                text: Some(text),
                truncated,
                ..base
            });
        }
        if buffer.contains(&0) {
            return Ok(FilePreview {
                kind: "binary".to_string(),
                ..base
            });
        }
        let text = String::from_utf8_lossy(&buffer);
        return Ok(FilePreview {
            text: Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()),
            truncated,
            ..base
        });
    }

    if matches!(kind, "image" | "audio" | "video" | "pdf") {
        let mut handle = fs::File::open(&file).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        handle
            .by_ref()
            .take(MEDIA_PREVIEW_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MEDIA_PREVIEW_LIMIT {
            return Ok(FilePreview {
                kind: "too_large".to_string(),
                ..base
            });
        }
        if kind == "pdf" && !bytes.starts_with(b"%PDF-") {
            return Ok(FilePreview {
                kind: "binary".to_string(),
                ..base
            });
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok(FilePreview {
            base64: Some(encoded),
            ..base
        });
    }

    Ok(base)
}

fn decode_utf16(bytes: &[u8]) -> Option<String> {
    let (little_endian, body) = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (true, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (false, rest)
    } else {
        return None;
    };
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn mime_for(extension: &str) -> &'static str {
    match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "opus" => "audio/opus",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "m4v" => "video/x-m4v",
        "ogv" => "video/ogg",
        "pdf" => "application/pdf",
        _ => "text/plain",
    }
}

fn kind_for(extension: &str) -> &'static str {
    if matches!(
        extension,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "avif"
    ) {
        return "image";
    }
    if matches!(
        extension,
        "mp3" | "wav" | "ogg" | "m4a" | "flac" | "aac" | "opus"
    ) {
        return "audio";
    }
    if matches!(extension, "mp4" | "webm" | "mov" | "m4v" | "ogv") {
        return "video";
    }
    if extension == "pdf" {
        return "pdf";
    }
    if matches!(
        extension,
        "exe"
            | "dll"
            | "so"
            | "dylib"
            | "bin"
            | "zip"
            | "gz"
            | "tar"
            | "7z"
            | "rar"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "class"
            | "o"
            | "a"
            | "lib"
            | "pdb"
            | "wasm"
            | "docx"
            | "xlsx"
            | "pptx"
    ) {
        return "binary";
    }
    "text"
}

fn validated(project: &str, path: &str) -> Result<(PathBuf, PathBuf), String> {
    let root =
        fs::canonicalize(project).map_err(|error| format!("invalid project folder: {error}"))?;
    let candidate = fs::canonicalize(path).map_err(|error| format!("invalid path: {error}"))?;
    if !candidate.starts_with(&root) {
        return Err("the path is outside the project".to_string());
    }
    Ok((root, candidate))
}

fn list_dir_sync(project: &str, path: &str) -> Result<Vec<FsEntry>, String> {
    let (_root, folder) = validated(project, path)?;
    if !folder.is_dir() {
        return Err("the path is not a folder".to_string());
    }
    let mut entries = Vec::new();
    let reader = fs::read_dir(&folder).map_err(|error| error.to_string())?;
    for entry in reader.flatten() {
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let is_dir = metadata.is_dir();
        entries.push(FsEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path: display_path(&entry.path()),
            is_dir,
            size: if is_dir { 0 } else { metadata.len() },
        });
    }
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(entries)
}

fn search_files_sync(project: &str, query: &str) -> Result<Vec<FsEntry>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let root =
        fs::canonicalize(project).map_err(|error| format!("invalid project folder: {error}"))?;
    if let Some(entries) = ripgrep(&root, query) {
        return Ok(entries);
    }
    let mut entries = Vec::new();
    let mut visited = 0usize;
    walk(&root, &root, 0, query, &mut entries, &mut visited);
    entries.truncate(80);
    Ok(entries)
}

fn ripgrep(root: &Path, query: &str) -> Option<Vec<FsEntry>> {
    let mut command = Command::new("rg");
    command.current_dir(root).args([
        "--files-with-matches",
        "--fixed-strings",
        "--max-count",
        "1",
        "--no-messages",
        "--",
        query,
        ".",
    ]);
    // The GUI has no console; a child console app would flash a window.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    if !output.status.success() && output.status.code() != Some(1) {
        return None;
    }
    let mut entries = Vec::new();
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let relative = line.strip_prefix("./").unwrap_or(line);
        let path = root.join(relative);
        let Ok(canonical) = fs::canonicalize(&path) else {
            continue;
        };
        if !canonical.starts_with(root) || !canonical.is_file() {
            continue;
        }
        let name = canonical
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        entries.push(FsEntry {
            name,
            path: display_path(&canonical),
            is_dir: false,
            size: fs::metadata(&canonical).map_or(0, |metadata| metadata.len()),
        });
        if entries.len() >= 80 {
            break;
        }
    }
    Some(entries)
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    query: &str,
    entries: &mut Vec<FsEntry>,
    visited: &mut usize,
) {
    if depth > 12 || entries.len() >= 80 || *visited >= 20_000 {
        return;
    }
    let Ok(reader) = fs::read_dir(dir) else {
        return;
    };
    for entry in reader.flatten() {
        if entries.len() >= 80 || *visited >= 20_000 {
            return;
        }
        *visited += 1;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".git" || name == "target" || name == "node_modules" || name == ".aox" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            walk(root, &path, depth + 1, query, entries, visited);
        } else if file_type.is_file()
            && name.to_lowercase().contains(&query.to_lowercase())
            && path.starts_with(root)
        {
            entries.push(FsEntry {
                name: name.to_string(),
                path: display_path(&path),
                is_dir: false,
                size: entry.metadata().map_or(0, |metadata| metadata.len()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_kinds_follow_extensions() {
        assert_eq!(kind_for("png"), "image");
        assert_eq!(kind_for("svg"), "image");
        assert_eq!(kind_for("mp4"), "video");
        assert_eq!(kind_for("mp3"), "audio");
        assert_eq!(kind_for("pdf"), "pdf");
        assert_eq!(kind_for("zip"), "binary");
        assert_eq!(kind_for("rs"), "text");
        assert_eq!(kind_for(""), "text");
    }

    #[test]
    fn preview_mime_types_are_explicit() {
        assert_eq!(mime_for("png"), "image/png");
        assert_eq!(mime_for("svg"), "image/svg+xml");
        assert_eq!(mime_for("mp4"), "video/mp4");
        assert_eq!(mime_for("pdf"), "application/pdf");
        assert_eq!(mime_for("rs"), "text/plain");
    }
}

#[cfg(test)]
mod utf16_tests {
    use super::*;

    #[test]
    fn utf16_bom_text_is_decoded() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "hello".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_utf16(&bytes).as_deref(), Some("hello"));
        assert!(decode_utf16(b"plain").is_none());
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn read_file_stays_inside_the_project() {
        let base = std::env::temp_dir().join(format!("aox-gui-preview-{}", std::process::id()));
        let root = base.join("root");
        let outside = base.join("outside.txt");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("inside.md"), "hello").unwrap();
        fs::write(&outside, "secret").unwrap();

        let root_text = root.to_string_lossy().to_string();
        let inside = read_file_sync(&root_text, &root.join("inside.md").to_string_lossy())
            .expect("inside file should read");
        assert_eq!(inside.text.as_deref(), Some("hello"));

        assert!(read_file_sync(&root_text, &outside.to_string_lossy()).is_err());
        assert!(read_file_sync(&root_text, &root.to_string_lossy()).is_err());
        assert!(
            read_file_sync(&root_text, &base.join("../outside.txt").to_string_lossy()).is_err()
        );

        fs::remove_dir_all(&base).ok();
    }
}
