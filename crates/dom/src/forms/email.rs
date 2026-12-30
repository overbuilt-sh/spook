//! Email controls keep the text being edited separate from the form value.
//! <https://html.spec.whatwg.org/multipage/input.html#e-mail-state-(type=email)>

use crate::Extra;
use std::borrow::Cow;

fn local_part(local: &str) -> bool {
    !local.is_empty()
        && local.chars().all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c))
}

fn domain_name(domain: &str) -> bool {
    domain.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

pub fn valid(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| local_part(local) && domain_name(domain))
}

fn address(text: &str) -> Cow<'_, str> {
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    // Preserve ASCII spelling, including case. An invalid address stays
    // available for correction rather than being parsed as a URL.
    if !text.is_ascii()
        && let Some((local, domain)) = text.split_once('@')
        && local_part(local)
        && let Ok(domain) = idna::domain_to_ascii_strict(domain)
        && domain_name(&domain)
    {
        return Cow::Owned(format!("{local}@{domain}"));
    }
    Cow::Borrowed(text)
}

pub fn sanitize(value: &str, multiple: bool) -> String {
    let line;
    let value = if value.contains(['\r', '\n']) {
        line = value.replace(['\r', '\n'], "");
        &line[..]
    } else {
        value
    };
    if !multiple {
        return address(value).into_owned();
    }
    let mut result = String::with_capacity(value.len());
    for (i, part) in value.split(',').enumerate() {
        if i != 0 {
            result.push(',');
        }
        result.push_str(&address(part));
    }
    result
}

/// When a field switches modes or is cloned, carry over its form value.
pub fn finish(extra: &mut Extra, multiple: bool) {
    if let Some(text) = &mut extra.value {
        let value = sanitize(text, multiple);
        if value != *text {
            let end = value.encode_utf16().count() as u32;
            extra.selection = (end, end);
            *text = value;
        }
        extra.composing = None;
    }
}
