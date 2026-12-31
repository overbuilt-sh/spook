//! Types of data: <https://mimesniff.spec.whatwg.org/#mime-types>

use crate::types::is_javascript;
use std::fmt;

/// A valid type with its parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MimeType {
    /// The type without parameters, in lowercase.
    pub essence: String,
    /// The names are in lowercase.
    parameters: Vec<(String, String)>,
}

pub(crate) fn is_token(text: &str) -> bool {
    let is_part = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    !text.is_empty() && text.bytes().all(is_part)
}

fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' ')
}

impl MimeType {
    /// <https://mimesniff.spec.whatwg.org/#parse-a-mime-type>
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim_matches(is_space);
        let (essence, mut rest) = text.split_once(';').unwrap_or((text, ""));
        let essence = essence.trim_end_matches(is_space).to_ascii_lowercase();
        let (kind, subtype) = essence.split_once('/')?;
        if !is_token(kind) || !is_token(subtype) {
            return None;
        }
        let mut parameters: Vec<(String, String)> = Vec::new();
        while !rest.is_empty() {
            rest = rest.trim_start_matches(is_space);
            let end = rest.find([';', '=']).unwrap_or(rest.len());
            let name = rest[..end].to_ascii_lowercase();
            rest = &rest[end..];
            let Some(after) = rest.strip_prefix('=') else {
                rest = rest.get(1..).unwrap_or("");
                continue;
            };
            let value = if let Some(quoted) = after.strip_prefix('"') {
                let (value, after) = unquote(quoted);
                // Whatever else comes before the next one does not count.
                rest = after.and_then(|after| after.split_once(';')).map_or("", |(_, rest)| rest);
                value
            } else {
                let (value, after) = after.split_once(';').unwrap_or((after, ""));
                rest = after;
                let value = value.trim_end_matches(is_space);
                if value.is_empty() {
                    continue;
                }
                value.to_owned()
            };
            let is_part = |c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}');
            if is_token(&name) && value.chars().all(is_part) && !parameters.iter().any(|(n, _)| *n == name) {
                parameters.push((name, value));
            }
        }
        Some(Self { essence, parameters })
    }

    /// What headers say together: the last one counts.
    /// <https://fetch.spec.whatwg.org/#concept-header-extract-mime-type>
    pub fn of(headers: &[(String, String)]) -> Option<Self> {
        let headers = headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        let (mut found, mut charset) = (None::<Self>, None::<String>);
        for value in headers.flat_map(|(_, value)| split_unquoted(value)) {
            let Some(mut next) = Self::parse(value).filter(|next| next.essence != "*/*") else { continue };
            let own = next.parameter("charset").map(str::to_owned);
            // The same type again keeps the charset that was given before.
            if found.as_ref().is_none_or(|found| found.essence != next.essence) {
                charset = own;
            } else if own.is_none() {
                next.parameters.extend(charset.clone().map(|charset| ("charset".to_owned(), charset)));
            }
            found = Some(next);
        }
        found
    }

    /// What pages may know of a response of others, with one name for all scripts and
    /// so on, and none for what is of no use here:
    /// <https://mimesniff.spec.whatwg.org/#minimize-a-supported-mime-type>
    pub fn minimized(&self) -> &str {
        let essence = self.essence.as_str();
        match essence {
            _ if is_javascript(essence) => "text/javascript",
            "text/json" | "application/json" => "application/json",
            "text/xml" | "application/xml" => "application/xml",
            "text/css" | "text/html" | "text/plain" | "text/vtt" | "image/svg+xml" => essence,
            "font/collection" | "font/otf" | "font/ttf" | "font/woff" | "font/woff2" => essence,
            "image/apng"
            | "image/avif"
            | "image/bmp"
            | "image/gif"
            | "image/jpeg"
            | "image/jpg"
            | "image/png"
            | "image/vnd.microsoft.icon"
            | "image/webp"
            | "image/x-icon" => essence,
            _ if essence.ends_with("+json") => "application/json",
            _ if essence.ends_with("+xml") => "application/xml",
            _ => "",
        }
    }

    /// Gives a parameter that there is another value.
    pub fn replace(&mut self, name: &str, value: &str) {
        for (_, own) in self.parameters.iter_mut().filter(|(own, _)| own == name) {
            value.clone_into(own);
        }
    }

    pub fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters.iter().find(|(own, _)| own == name).map(|(_, value)| value.as_str())
    }
}

/// The text until the next quote, and what is after that if there is one.
pub(crate) fn unquote(text: &str) -> (String, Option<&str>) {
    let (mut value, mut chars) = (String::new(), text.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => return (value, Some(chars.as_str())),
            '\\' => value.push(chars.next().unwrap_or('\\')),
            _ => value.push(c),
        }
    }
    (value, None)
}

/// The parts between commas that are not in quotes.
pub(crate) fn split_unquoted(text: &str) -> impl Iterator<Item = &str> {
    let (mut is_quoted, mut is_escaped) = (false, false);
    text.split(move |c| {
        if std::mem::take(&mut is_escaped) {
            return false;
        }
        is_escaped = is_quoted && c == '\\';
        is_quoted ^= c == '"';
        c == ',' && !is_quoted
    })
}

impl fmt::Display for MimeType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.essence)?;
        for (name, value) in &self.parameters {
            if is_token(value) {
                write!(f, ";{name}={value}")?;
            } else {
                write!(f, ";{name}=\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_read_and_written() {
        let write = |text| MimeType::parse(text).map(|kind| kind.to_string());
        for (text, expected) in [
            (" Text/HTML ;CharSet=GBK ; x", "text/html;charset=GBK"),
            ("text/html;charset=\"a b\\\"\"x;charset=c;d=\"\"", "text/html;charset=\"a b\\\"\";d=\"\""),
            ("text/html;charset=;charset=\"\u{100}\";charset=b(", "text/html;charset=\"b(\""),
            ("x/x;a=\"b\\", "x/x;a=\"b\\\\\""),
        ] {
            assert_eq!(write(text).as_deref(), Some(expected));
        }
        for text in ["", "text", "/", "text/", "te(xt/x", "text/html,", "a/b c;d=e"] {
            assert_eq!(write(text), None);
        }
    }
}
