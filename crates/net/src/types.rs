//! Which kinds of content pages can use for what. This keeps private files of
//! other origins, such as pages and data, from being taken for scripts.

use crate::{Error, Request, Response, ResponseKind};
use spook_policy::Destination;

pub fn is_javascript(kind: &str) -> bool {
    matches!(
        kind.trim_ascii().to_ascii_lowercase().as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

fn is_script(destination: Destination) -> bool {
    matches!(
        destination,
        Destination::Script
            | Destination::AudioWorklet
            | Destination::ServiceWorker
            | Destination::SharedWorker
            | Destination::Worker
    )
}

/// Whether the server says that its types are right:
/// <https://fetch.spec.whatwg.org/#determine-nosniff>
pub(crate) fn is_certain(response: &Response) -> bool {
    let first = response.header("x-content-type-options").and_then(|value| value.split(',').next());
    first.is_some_and(|value| value.trim_matches([' ', '\t']).eq_ignore_ascii_case("nosniff"))
}

/// Whether a type is one of files that only their own origin has a use for.
fn is_private(kind: &str) -> bool {
    let is = |suffix| kind.strip_suffix(suffix).is_some_and(|rest| rest.contains('/'));
    matches!(kind, "text/html" | "application/json" | "text/json" | "application/xml" | "text/xml")
        || is("+json")
        || (is("+xml") && kind != "image/svg+xml")
}

/// Whether a type is one of files that no page can show or run.
fn is_file(kind: &str) -> bool {
    const STARTS: [&str; 7] = [
        "application/vnd.ces-quick",
        "application/vnd.ms-",
        "application/vnd.msword",
        "application/vnd.openxmlformats-officedocument.",
        "application/vnd.presentation-openxml",
        "application/vnd.spreadsheet-openxml",
        "application/vnd.wordprocessing-openxml",
    ];
    matches!(
        kind,
        "application/dash+xml"
            | "application/gzip"
            | "application/msexcel"
            | "application/mspowerpoint"
            | "application/msword"
            | "application/msword-template"
            | "application/pdf"
            | "application/vnd.apple.mpegurl"
            | "application/x-gzip"
            | "application/x-protobuf"
            | "application/x-protobuffer"
            | "application/zip"
            | "audio/mpegurl"
            | "multipart/byteranges"
            | "multipart/signed"
            | "text/csv"
            | "text/event-stream"
            | "text/vtt"
    ) || STARTS.iter().any(|start| kind.starts_with(start))
}

/// Whether the start of a body is enough for `is_data`, whatever follows.
pub fn tells_kind(body: &[u8]) -> bool {
    // Longer than all that it looks for.
    const ENOUGH: usize = 32;
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body).trim_ascii_start();
    let Some(inner) = body.strip_prefix(b"{") else { return body.len() >= ENOUGH };
    match inner.trim_ascii_start().strip_prefix(b"\"") {
        Some(text) => after_string(text).is_some_and(|rest| !rest.is_empty()),
        None => body.len() >= ENOUGH && !inner.trim_ascii_start().is_empty(),
    }
}

/// What follows a string in data that begins with `text`, without spaces.
fn after_string(text: &[u8]) -> Option<&[u8]> {
    let mut is_escaped = false;
    let end = text.iter().position(|c| {
        let ends = *c == b'"' && !is_escaped;
        is_escaped = *c == b'\\' && !is_escaped;
        ends
    })?;
    Some(text[end + 1..].trim_ascii_start())
}

/// Whether something is a page or data by what is in it, so neither a script
/// nor a style sheet.
fn is_data(body: &[u8]) -> bool {
    const TAGS: [&str; 14] = [
        "!doctype html",
        "!--",
        "?xml",
        "a",
        "b",
        "body",
        "br",
        "div",
        "font",
        "h1",
        "head",
        "html",
        "p",
        "table",
    ];
    // What servers put in front of data so that nobody runs it.
    const BREAKERS: [&[u8]; 4] = [b")]}'", b"{}&&", b"for(;;);", b"while(1);"];
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body).trim_ascii_start();
    if BREAKERS.iter().any(|breaker| body.starts_with(breaker)) {
        return true;
    }
    if let Some(inner) = body.strip_prefix(b"<") {
        return TAGS.iter().any(|tag| {
            let has_name = inner.get(..tag.len()).is_some_and(|s| s.eq_ignore_ascii_case(tag.as_bytes()));
            let ends =
                |c: Option<&u8>| c.is_none_or(|c| matches!(c, b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/'));
            // Scripts may start with a comment of markup.
            *tag != "!--" && has_name && ends(inner.get(tag.len()))
        });
    }
    // Only in data can text be followed by a colon there.
    let Some(inner) = body.strip_prefix(b"{") else { return false };
    let Some(text) = inner.trim_ascii_start().strip_prefix(b"\"") else { return false };
    after_string(text).is_some_and(|rest| rest.starts_with(b":"))
}

/// <https://fetch.spec.whatwg.org/#main-fetch>, with a part of
/// <https://github.com/annevk/orb> for what a page cannot read.
pub fn check(request: &Request, response: &Response) -> Result<(), Error> {
    if !matches!(response.url.scheme(), "http" | "https") {
        return Ok(());
    }
    let (kind, is_certain) = (response.mime_type(), is_certain(response));
    let is_wrong = match request.destination {
        destination if is_script(destination) => {
            (is_certain && !is_javascript(&kind))
                || ["audio/", "image/", "video/"].iter().any(|start| kind.starts_with(start))
                || kind == "text/csv"
        }
        Destination::Style => is_certain && kind != "text/css",
        _ => false,
    };
    if is_wrong {
        return Err(Error::Blocked("the server says that this is something else".into()));
    }
    if response.kind != ResponseKind::Opaque || request.destination == Destination::Report {
        return Ok(());
    }
    let is_known = is_javascript(&kind) || matches!(kind.as_str(), "text/css" | "image/svg+xml");
    let is_hidden = !(is_known || kind.is_empty())
        && (is_file(&kind)
            || (is_certain && (is_private(&kind) || kind == "text/plain"))
            || is_data(&response.body));
    if is_hidden { Err(Error::Blocked("the content is not for other origins".into())) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn is_allowed(destination: Destination, kind: &str, more: &str, body: &str, from: ResponseKind) -> bool {
        let url = Url::parse("https://a.example/").unwrap();
        let request = Request { destination, ..Request::get(url.clone(), None) };
        let mut response = Response::found(url, kind, body.into());
        response.headers.push(("X-Content-Type-Options".to_owned(), more.to_owned()));
        response.kind = from;
        check(&request, &response).is_ok()
    }

    #[test]
    fn types_have_to_fit() {
        let script = |kind, more| is_allowed(Destination::Script, kind, more, "x()", ResponseKind::Basic);
        assert!(
            script("text/html", "")
                && !script("text/html", "NoSniff, x")
                && script("text/html", "x, nosniff")
        );
        assert!(script("text/javascript", "nosniff") && !script("", "nosniff"));
        assert!(!script("image/png", "") && !script("text/csv", ""));
        let style = |kind, more| is_allowed(Destination::Style, kind, more, "a {}", ResponseKind::Basic);
        assert!(style("text/plain", "") && !style("text/plain", "nosniff") && style("text/css", "nosniff"));
    }

    #[test]
    fn the_start_of_a_body_is_enough() {
        for body in [
            "{ \"a\\\"b\" : 1, \"c\": 2 }",
            "  <!DOCTYPE html><p>and some more text",
            ")]}'\n[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]",
        ] {
            let count = (0..body.len()).find(|n| tells_kind(&body.as_bytes()[..*n])).unwrap();
            assert!(count > 5 && is_data(&body.as_bytes()[..count]), "{body}");
        }
        assert!(
            !tells_kind(b"")
                && !tells_kind(&[b' '; 100])
                && !tells_kind(b"{                                    ")
        );
        assert!(tells_kind(&[b'.'; 32]) && !tells_kind(&[b"{\"", &[b'a'; 100][..]].concat()));
    }

    #[test]
    fn data_stays_with_its_origin() {
        let from = |kind, body, from| is_allowed(Destination::Empty, kind, "", body, from);
        let opaque = |kind, body| from(kind, body, ResponseKind::Opaque);
        assert!(!opaque("text/html", " <!DOCTYPE html><p>"));
        assert!(!opaque("application/json", "{ \"a\\\"\" : 1 }"));
        assert!(!opaque("text/plain", ")]}'\n[1]"));
        assert!(!opaque("application/pdf", ""));
        assert!(!opaque("application/vnd.apple.mpegurl", ""));
        // Many servers have wrong types for scripts and pictures.
        assert!(opaque("text/html", "run()"));
        assert!(opaque("text/html", "<!-- old\nrun()"));
        assert!(opaque("application/json", "{ \"use strict\"; run() }"));
        assert!(opaque("text/html", "\u{89}PNG"));
        assert!(opaque("text/javascript", "{\"a\":1}"));
        assert!(from("text/html", "<html>", ResponseKind::Cors));
    }
}
