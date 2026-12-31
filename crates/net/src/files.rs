//! What is saved as a file instead of shown.

use crate::{Response, is_javascript};
use serde::{Deserialize, Serialize};

/// Which answers to a request are files to save.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Files {
    #[default]
    Never,
    /// Those that a browser does not show, or that a server says are files:
    /// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-ua-inline>
    Unshown,
    Always,
}

impl Files {
    /// Whether this answer is one. What failed never is.
    pub fn include(self, response: &Response) -> bool {
        response.is_ok()
            && match self {
                Self::Never => false,
                Self::Unshown => is_attached(response) || !is_shown(&response.mime_type()),
                Self::Always => true,
            }
    }
}

/// Whether a server says that something is a file to save.
pub fn is_attached(response: &Response) -> bool {
    let disposition = response.header("content-disposition").unwrap_or("");
    let kind = disposition.split(';').next().unwrap_or("").trim();
    response.is_ok() && kind.eq_ignore_ascii_case("attachment")
}

/// Whether documents of a type are XML.
pub fn is_xml(mime_type: &str) -> bool {
    matches!(mime_type, "text/xml" | "application/xml") || mime_type.ends_with("+xml")
}

/// Whether something is shown, instead of saved as a file.
pub fn is_shown(kind: &str) -> bool {
    matches!(kind, "" | "text/html") || is_xml(kind) || is_shown_as_text(kind) || is_picture(kind)
}

pub fn is_picture(kind: &str) -> bool {
    matches!(
        kind,
        "image/png"
            | "image/apng"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "image/avif"
    )
}

pub fn is_shown_as_text(kind: &str) -> bool {
    kind.starts_with("text/") || kind == "application/json" || kind.ends_with("+json") || is_javascript(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;

    #[test]
    fn files_are_what_is_not_shown() {
        let answer = |kind: &str, disposition: &str, status| {
            let mut response = Response::found(Url::parse("https://example.org/").unwrap(), kind, Vec::new());
            response.headers.push(("Content-Disposition".into(), disposition.into()));
            Response { status, ..response }
        };
        for (kind, disposition, status, is_file) in [
            ("text/html", "", 200, false),
            ("text/html", "inline; filename=a", 200, false),
            ("text/html", "Attachment; filename=a", 200, true),
            ("image/svg+xml", "", 200, false),
            ("application/zip", "", 200, true),
            ("application/zip", "", 404, false),
        ] {
            let response = answer(kind, disposition, status);
            assert_eq!(Files::Unshown.include(&response), is_file, "{kind} {disposition} {status}");
            assert!(!Files::Never.include(&response));
            assert_eq!(Files::Always.include(&response), status == 200);
        }
    }
}
