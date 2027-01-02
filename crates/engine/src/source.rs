//! Shows how a page is written, for addresses like `view-source:https://…`.
//! Only the user can go there, and nothing in it runs.

use spook_net::Url;
use std::fmt::Write;

pub const SCHEME: &str = "view-source:";

/// Longer ones are shown without colors.
const MOST: usize = 1 << 20;

/// The address that shows how the page at another one is written.
pub fn source_of(url: &Url) -> Option<Url> {
    let has_source = matches!(url.scheme(), "http" | "https" | "file");
    has_source.then(|| Url::parse(&format!("{SCHEME}{url}")).ok()).flatten()
}

/// Whose source an address shows.
pub fn page_of(url: &Url) -> Option<Url> {
    let page = Url::parse(url.as_str().strip_prefix(SCHEME)?).ok()?;
    matches!(page.scheme(), "http" | "https" | "file").then_some(page)
}

const STYLE: &str = ":root{color-scheme:light dark;--dim:light-dark(#8a8a8e,#8e8e93);\
    --tag:light-dark(#9b2393,#ff7ab2);--value:light-dark(#1c5fb8,#7fb8ff);--note:light-dark(#5d6c79,#7f8c98)}\
    body{margin:0;padding:12px 16px 24px 0;font:12px/18px ui-monospace,Menlo,Consolas,monospace;counter-reset:n}\
    div{padding-left:68px;position:relative;white-space:pre-wrap;overflow-wrap:anywhere;min-height:18px;\
    counter-increment:n}div::before{content:counter(n);position:absolute;left:0;width:52px;text-align:right;\
    color:var(--dim)}i{font-style:normal;color:var(--tag)}b{font-weight:400;color:var(--value)}\
    u{text-decoration:none;color:var(--note)}";

/// A page with the text of another one.
pub fn html(page: &Url, text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let title = escape(&format!("Source of {page}"));
    _ = write!(out, "<!doctype html><title>{title}</title><style>{STYLE}</style><body><div>");
    if text.len() > MOST {
        write(&mut out, None, text);
    } else {
        color(&mut out, text);
    }
    out + "</div>"
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

/// Writes text in the look of an element, which cannot go on in another line.
fn write(out: &mut String, look: Option<char>, text: &str) {
    for (at, line) in text.split('\n').enumerate() {
        if at > 0 {
            out.push_str("</div><div>");
        }
        let line = escape(line.trim_end_matches('\r'));
        match look {
            Some(look) if !line.is_empty() => _ = write!(out, "<{look}>{line}</{look}>"),
            _ => out.push_str(&line),
        }
    }
}

fn color(out: &mut String, mut rest: &str) {
    while let Some(start) = rest.find('<') {
        write(out, None, &rest[..start]);
        rest = &rest[start..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(rest.len(), |end| end + 3);
            write(out, Some('u'), &rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let is_tag = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
        if !is_tag {
            write(out, None, "<");
            rest = &rest[1..];
            continue;
        }
        let name = rest[1..].split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
        let name = name.to_ascii_lowercase();
        rest = tag(out, rest);
        // What is in these has no tags.
        if matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
            let is_end = |at: &usize| {
                rest.get(at + 2..at + 2 + name.len()).is_some_and(|end| end.eq_ignore_ascii_case(&name))
            };
            let end = rest.match_indices("</").map(|(at, _)| at).find(is_end).unwrap_or(rest.len());
            write(out, None, &rest[..end]);
            rest = &rest[end..];
        }
    }
    write(out, None, rest);
}

/// Writes a tag, and returns what is after it.
fn tag<'a>(out: &mut String, text: &'a str) -> &'a str {
    let mut from = 0;
    while let Some(at) = text[from..].find(['"', '\'', '>']).map(|at| from + at) {
        let quote = &text[at..=at];
        if quote == ">" {
            write(out, Some('i'), &text[from..=at]);
            return &text[at + 1..];
        }
        write(out, Some('i'), &text[from..at]);
        let end = text[at + 1..].find(quote).map_or(text.len(), |end| at + end + 2);
        write(out, Some('b'), &text[at..end]);
        from = end;
    }
    write(out, Some('i'), &text[from..]);
    ""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_have_addresses() {
        let page = Url::parse("https://a.example/b?c#d").unwrap();
        let source = source_of(&page).unwrap();
        assert_eq!(source.as_str(), "view-source:https://a.example/b?c#d");
        assert_eq!(page_of(&source), Some(page));
        for other in
            ["view-source:javascript:1", "view-source:view-source:https://a.example/", "https://a.example/"]
        {
            assert_eq!(page_of(&Url::parse(other).unwrap()), None, "{other}");
        }
        assert_eq!(source_of(&Url::parse("about:blank").unwrap()), None);
    }

    #[test]
    fn nothing_of_the_source_is_markup() {
        let mut out = String::new();
        let text = "<p title='a\n>'>1 < 2 &amp;<!-- <b> --><script>a('</p>')</script\n><q";
        color(&mut out, text);
        let expected = "<i>&lt;p title=</i><b>'a</b></div><div><b>>'</b><i>></i>1 &lt; 2 &amp;amp;\
            <u>&lt;!-- &lt;b> --></u><i>&lt;script></i>a('&lt;/p>')<i>&lt;/script</i></div><div><i>></i>\
            <i>&lt;q</i>";
        assert_eq!(out, expected);
        for broken in ["<", "<!--", "<a b=\"", "</", "<script>", "é<é", "<a 'é"] {
            color(&mut String::new(), broken);
        }
    }
}
