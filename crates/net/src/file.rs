//! Local files.

use crate::{Error, Response, read_bounded};
use url::Url;

/// The MIME type that the name of a file stands for, or nothing.
pub fn kind_of(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, end)| end) {
        Some("html" | "htm") => "text/html",
        Some("xht" | "xhtml") => "application/xhtml+xml",
        Some("xml") => "application/xml",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("txt" | "md") => "text/plain",
        _ => "",
    }
}

/// The MIME types of files by their endings.
pub const FILE_KINDS: &[(&str, &str)] = &[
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

/// The same for a file that the user gives to a page, for which more types are
/// known, in any case.
pub fn kind_of_file(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end).to_ascii_lowercase();
    FILE_KINDS.iter().find(|(known, _)| *known == end).map_or("", |(_, kind)| kind)
}

pub fn fetch(url: &Url) -> Result<Response, Error> {
    let not_found = || Error::File(std::io::ErrorKind::NotFound.into());
    let path = url.to_file_path().map_err(|()| not_found())?;
    let kind = kind_of(path.file_name().and_then(|name| name.to_str()).unwrap_or_default());
    let file = std::fs::File::open(&path).map_err(Error::File)?;
    // Reading a device or pipe could block forever.
    if !file.metadata().map_err(Error::File)?.is_file() {
        return Err(not_found());
    }
    Ok(Response::found(url.clone(), kind, read_bounded(file)?))
}
