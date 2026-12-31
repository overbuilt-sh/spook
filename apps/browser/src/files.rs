//! Files that the user gives to pages.

use spook_engine::{ChosenFile, Contents, Modifiers};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Files that the user drops on a page, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Dropped {
    pub paths: Vec<PathBuf>,
    /// In the pane, and later in the page.
    pub at: [f32; 2],
    pub modifiers: Modifiers,
}

/// The MIME types of files by their endings.
const KINDS: &[(&str, &str)] = &[
    ("aac", "audio/aac"),
    ("avif", "image/avif"),
    ("bmp", "image/bmp"),
    ("csv", "text/csv"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("epub", "application/epub+zip"),
    ("flac", "audio/flac"),
    ("gif", "image/gif"),
    ("gz", "application/gzip"),
    ("heic", "image/heic"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("ico", "image/x-icon"),
    ("ics", "text/calendar"),
    ("jpeg", "image/jpeg"),
    ("jpg", "image/jpeg"),
    ("js", "text/javascript"),
    ("json", "application/json"),
    ("m4a", "audio/mp4"),
    ("md", "text/markdown"),
    ("mov", "video/quicktime"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ogg", "audio/ogg"),
    ("pdf", "application/pdf"),
    ("png", "image/png"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("rtf", "application/rtf"),
    ("svg", "image/svg+xml"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("txt", "text/plain"),
    ("wav", "audio/wav"),
    ("webm", "video/webm"),
    ("webp", "image/webp"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("xml", "text/xml"),
    ("zip", "application/zip"),
];

fn kind(path: &Path) -> &'static str {
    let end = path.extension().and_then(|end| end.to_str()).unwrap_or("").to_ascii_lowercase();
    KINDS.iter().find(|(known, _)| *known == end).map_or("", |(_, kind)| kind)
}

/// The types of files, as far as pages may know them before they are dropped.
pub fn kinds(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|path| kind(path).to_owned()).collect()
}

/// The endings of files that a page accepts, or none if those are not known
/// and the user can choose any.
pub fn endings(accept: &[String]) -> Vec<String> {
    let mut endings: Vec<String> = Vec::new();
    for wanted in accept {
        if let Some(end) = wanted.strip_prefix('.') {
            endings.push(end.to_owned());
            continue;
        }
        let is_meant = |kind: &str| match wanted.strip_suffix('*') {
            Some(start) => kind.starts_with(start) && start.ends_with('/'),
            None => kind == wanted,
        };
        let known: Vec<_> = KINDS.iter().filter(|(_, kind)| is_meant(kind)).collect();
        if known.is_empty() {
            return Vec::new();
        }
        endings.extend(known.into_iter().map(|(end, _)| (*end).to_owned()));
    }
    endings.sort();
    endings.dedup();
    endings
}

/// What the user chose, or why that cannot be read. What is in the files is read
/// later, once a page wants it.
pub fn read(paths: &[PathBuf]) -> Result<Vec<ChosenFile>, String> {
    let mut files = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let failed = |error: std::io::Error| format!("“{name}” could not be read: {error}");
        let about = std::fs::metadata(path).map_err(failed)?;
        if !about.is_file() {
            return Err(format!("“{name}” is not a file"));
        }
        // Now is the time to say so if that is not allowed.
        std::fs::File::open(path).map_err(failed)?;
        let modified = about.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let modified = modified.map_or(0.0, |time| time.as_millis() as f64);
        files.push(ChosenFile {
            kind: kind(path).to_owned(),
            name,
            bytes: Contents::file(path.clone(), &about),
            modified,
        });
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_say_what_they_accept() {
        let endings = |accept: &[&str]| endings(&accept.iter().map(|&a| a.to_owned()).collect::<Vec<_>>());
        assert_eq!(endings(&[".pdf", "image/jpeg"]), ["jpeg", "jpg", "pdf"]);
        assert!(endings(&["image/*"]).contains(&"webp".to_owned()));
        assert!(endings(&["image/png", "application/x-unknown"]).is_empty());
        assert!(endings(&[]).is_empty());
    }

    #[test]
    fn files_are_read_with_their_kind() {
        let path = std::env::temp_dir().join(format!("spook-files-{}.PDF", std::process::id()));
        std::fs::write(&path, "hello").unwrap();
        let files = read(std::slice::from_ref(&path)).unwrap();
        assert_eq!(files[0].kind, "application/pdf");
        assert_eq!((files[0].bytes.len(), files[0].bytes.read().unwrap()), (5, b"hello".to_vec()));
        assert!(files[0].modified > 1.6e12);
        std::fs::remove_file(&path).unwrap();
        assert!(read(&[path]).is_err());
    }
}
