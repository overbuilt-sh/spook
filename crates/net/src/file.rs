//! Local files.

use crate::{Error, Response, read_bounded};
use url::Url;

pub fn fetch(url: &Url) -> Result<Response, Error> {
    let not_found = || Error::File(std::io::ErrorKind::NotFound.into());
    let path = url.to_file_path().map_err(|()| not_found())?;
    let kind = match path.extension().and_then(|e| e.to_str()) {
        Some("html" | "htm") => "text/html",
        Some("xht" | "xhtml") => "application/xhtml+xml",
        Some("xml") => "application/xml",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("txt" | "md") => "text/plain",
        _ => "",
    };
    let file = std::fs::File::open(&path).map_err(Error::File)?;
    // Reading a device or pipe could block forever.
    if !file.metadata().map_err(Error::File)?.is_file() {
        return Err(not_found());
    }
    Ok(Response::found(url.clone(), kind, read_bounded(file)?))
}
