//! Films that come in parts, each with a request of its own. Nothing but these
//! checks makes sure that all of them are of the same file.

use spook_net::{Response, ResponseKind, Url};

/// Shorter files come as a whole.
const SHORT: u64 = 4 << 20;

/// What is known of a file since the first answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    kind: ResponseKind,
    /// Who sent it in the end.
    origin: String,
    etag: Option<String>,
    modified: Option<String>,
    /// How long it is, if a part said so.
    length: Option<u64>,
    is_part: bool,
    /// What to ask for with other parts, so that they are of the same version.
    pub version: Option<String>,
}

/// What to do with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    /// How many bytes at the start were not asked for, and how many count after
    /// those.
    pub skip: u64,
    pub count: u64,
    /// How long the file is, if any part of it can be had.
    pub parts: Option<u64>,
    /// How long it is at all, if this is the first answer and it says so.
    pub length: Option<u64>,
}

/// The first and the last byte, and how many the whole file has:
/// <https://www.rfc-editor.org/rfc/rfc9110#field.content-range>
fn range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let (unit, rest) = value.trim().split_once(' ')?;
    let (range, length) = rest.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok()).flatten();
    let (first, last): (u64, u64) = (number(first)?, number(last)?);
    let length = if length == "*" { None } else { Some(number(length)?) };
    let is_right = unit.eq_ignore_ascii_case("bytes") && first <= last && length.is_none_or(|all| last < all);
    is_right.then_some((first, last, length))
}

/// Whether an answer goes on where the others ended. A server that leads
/// elsewhere could otherwise put its own start before what is of someone else,
/// and learn from how that plays what is in it.
pub fn check(known: &mut Option<Known>, response: &Response, from: u64) -> Result<Answer, &'static str> {
    // Servers of others may not have said that scripts can see these.
    let find = |name: &str| {
        let told = response.part.iter().find(|(own, _)| own.eq_ignore_ascii_case(name));
        told.map(|(_, value)| value.as_str()).or_else(|| response.header(name)).map(str::to_owned)
    };
    let is_part = response.status == 206;
    let (answer, length) = if is_part {
        let (first, last, length) = find("content-range")
            .as_deref()
            .and_then(range)
            .ok_or("the server does not say which part it sent")?;
        if first != from {
            return Err("the server sent another part");
        }
        (Answer { skip: 0, count: last - first + 1, parts: None, length: None }, length)
    } else {
        (Answer { skip: from, count: u64::MAX, parts: None, length: None }, None)
    };
    let (etag, modified) = (find("etag"), find("last-modified"));
    // Another place must not hear what this one said.
    let is_direct = !response.redirected && response.kind != ResponseKind::Made;
    let strong = etag.clone().filter(|tag| !tag.starts_with("W/"));
    let version = strong.or_else(|| modified.clone()).filter(|_| is_direct);
    let origin = Url::origin(&response.url).ascii_serialization();
    let new = Known { kind: response.kind, origin, etag, modified, length, is_part, version };
    if let Some(old) = known {
        if (old.kind, &old.origin) != (new.kind, &new.origin) {
            return Err("the parts are from different places");
        }
        let differs = |a: &Option<String>, b: &Option<String>| a.is_some() && b.is_some() && a != b;
        let is_longer = old.length.is_some() && new.length.is_some() && old.length != new.length;
        if old.is_part != new.is_part
            || is_longer
            || differs(&old.etag, &new.etag)
            || differs(&old.modified, &new.modified)
        {
            return Err("the file changed while it was loading");
        }
    }
    // Bytes of something compressed are not those of the file.
    let is_plain = find("content-encoding").is_none_or(|how| how.eq_ignore_ascii_case("identity"));
    // A server may send less than was asked for.
    let is_long = |length: u64| length > SHORT || answer.count < length;
    let sent = find("content-length").and_then(|length| length.parse().ok()).filter(|_| !is_part);
    let whole = length.or(sent).filter(|_| known.is_none() && from == 0 && is_plain);
    let parts = length.filter(|length| known.is_none() && from == 0 && is_plain && is_long(*length));
    known.get_or_insert(new);
    Ok(Answer { parts, length: whole, ..answer })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, headers: &[(&str, &str)]) -> Response {
        let mut response = Response::found(Url::parse("https://a.test/film.mp4").unwrap(), "", Vec::new());
        response.status = status;
        response.headers = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        response
    }

    const ALL: (&str, &str) = ("Content-Range", "bytes 0-9999999/10000000");
    const REST: (&str, &str) = ("Content-Range", "bytes 500-9999999/10000000");

    #[test]
    fn parts_say_what_they_are() {
        assert_eq!(range("bytes 0-4/5"), Some((0, 4, Some(5))));
        assert_eq!(range("bytes 3-4/*"), Some((3, 4, None)));
        for wrong in
            ["", "bytes", "bytes 0-5/5", "bytes 4-3/9", "bytes +1-3/9", "items 0-4/5", "bytes */5", "0-4/5"]
        {
            assert_eq!(range(wrong), None, "{wrong}");
        }
        let first = check(&mut None, &answer(206, &[ALL]), 0).unwrap();
        assert_eq!(
            first,
            Answer { skip: 0, count: 10_000_000, parts: Some(10_000_000), length: Some(10_000_000) }
        );
        assert!(check(&mut None, &answer(206, &[]), 0).is_err());
        assert!(check(&mut None, &answer(206, &[REST]), 0).is_err());
        let piece = answer(206, &[("Content-Range", "bytes 0-4/10")]);
        assert_eq!(
            check(&mut None, &piece, 0).unwrap(),
            Answer { skip: 0, count: 5, parts: Some(10), length: Some(10) }
        );
        // Short, compressed, of unknown length, or never in parts.
        for headers in [
            &[("Content-Range", "bytes 0-9/10")][..],
            &[ALL, ("Content-Encoding", "gzip")],
            &[("Content-Range", "bytes 0-9999999/*")],
        ] {
            assert_eq!(check(&mut None, &answer(206, headers), 0).unwrap().parts, None);
        }
        let whole = check(&mut None, &answer(200, &[ALL]), 7).unwrap();
        assert_eq!(whole, Answer { skip: 7, count: u64::MAX, parts: None, length: None });
        // One that comes as a whole says how long it is, unless it is compressed.
        let length = |headers: &[(&str, &str)]| check(&mut None, &answer(200, headers), 0).unwrap().length;
        assert_eq!(length(&[("content-length", "12")]), Some(12));
        assert_eq!(length(&[("content-length", "12"), ("content-encoding", "gzip")]), None);
    }

    #[test]
    fn parts_are_of_one_file() {
        let etag = ("ETag", "\"a\"");
        let mut known = None;
        check(&mut known, &answer(206, &[ALL, etag, ("Last-Modified", "then")]), 0).unwrap();
        assert_eq!(known.as_ref().unwrap().version.as_deref(), Some("\"a\""));
        let mut next = |response: Response| check(&mut known, &response, 500);
        assert!(next(answer(206, &[REST, etag])).is_ok());
        assert!(next(answer(206, &[REST])).is_ok());
        assert!(next(answer(206, &[REST, ("ETag", "\"b\"")])).is_err());
        assert!(next(answer(206, &[REST, etag, ("Last-Modified", "now")])).is_err());
        assert!(next(answer(206, &[("Content-Range", "bytes 500-9/10")])).is_err());
        assert!(next(answer(206, &[("Content-Range", "bytes 500-10000000/10000001"), etag])).is_err());
        assert!(next(answer(206, &[ALL, etag])).is_err());
        // It is another one by now.
        assert!(next(answer(200, &[etag])).is_err());
    }

    #[test]
    fn parts_are_from_one_place() {
        let mut known = None;
        let mut first = answer(206, &[ALL, ("ETag", "\"a\"")]);
        first.kind = ResponseKind::Opaque;
        check(&mut known, &first, 0).unwrap();
        let mut rest = answer(206, &[REST]);
        rest.kind = ResponseKind::Opaque;
        assert!(check(&mut known, &rest, 500).is_ok());
        rest.url = Url::parse("https://b.test/film.mp4").unwrap();
        assert!(check(&mut known, &rest, 500).is_err());
        // A worker can have the start of its own.
        assert!(check(&mut known, &answer(206, &[REST]), 500).is_err());
        // Weak names are not exact, and nobody hears of those of others.
        let mut known = None;
        check(&mut known, &answer(206, &[ALL, ("ETag", "W/\"a\"")]), 0).unwrap();
        assert_eq!(known.unwrap().version, None);
        let mut known = None;
        first.redirected = true;
        check(&mut known, &first, 0).unwrap();
        assert_eq!(known.unwrap().version, None);
    }

    #[test]
    fn what_scripts_do_not_see_counts() {
        let mut hidden = answer(206, &[]);
        hidden.kind = ResponseKind::Cors;
        hidden.part = answer(206, &[ALL]).headers;
        assert_eq!(check(&mut None, &hidden, 0).unwrap().parts, Some(10_000_000));
    }
}
