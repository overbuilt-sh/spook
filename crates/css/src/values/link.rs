//! Values that a page passes to the SVG documents it shows:
//! <https://drafts.csswg.org/css-link-params/>

use super::color::parse_any;
use super::scheme;
use crate::cascade::ComputedStyle;
use crate::cssom::{close, color_text, write_tokens};
use crate::syntax::{Cursor, Token, tokenize};
use std::fmt::Write;
use std::rc::Rc;

/// Starts how many pixels of a picture there are in each of CSS, before all else
/// that comes after an address.
const DENSITY: char = '\u{3}';
/// Starts what a `url()` says itself, after its address.
pub const OF_URL: char = '\u{1}';
/// Starts what the element passes, with all values worked out.
pub const PASSED: char = '\u{2}';

/// One `param()`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkParameter {
    name: Rc<str>,
    /// What it has to be, like `color`.
    kind: Option<Rc<str>>,
    value: Option<Rc<[Token]>>,
}

impl LinkParameter {
    /// Reads what is in the parentheses.
    fn parse(mut body: Cursor) -> Option<Self> {
        body.trim();
        let Some(Token::Ident(name)) = body.next() else { return None };
        let is_color = ["color", "accent-color"].iter().any(|own| name.eq_ignore_ascii_case(own));
        let name = if is_color { name.to_ascii_lowercase() } else { name.clone() };
        if !is_color && !name.starts_with("--") {
            return None;
        }
        body.skip_whitespace();
        let mut kind = is_color.then(|| "color".into());
        if !is_color && body.eat(&Token::Delim('<')) {
            let Some(Token::Ident(word)) = body.next() else { return None };
            kind = Some(word.to_ascii_lowercase().into());
            if !body.eat(&Token::Delim('>')) {
                return None;
            }
            body.skip_whitespace();
        }
        let has_value = body.eat(&Token::Colon);
        // <https://github.com/w3c/csswg-drafts/issues/14275>
        if !has_value && !(is_color && body.is_empty()) {
            return None;
        }
        body.trim();
        let value = has_value.then(|| body.tokens().into());
        Some(Self { name: name.into(), kind, value })
    }

    fn text(&self) -> String {
        let mut out = format!("param({}", self.name);
        if let Some(kind) = self.kind.as_ref().filter(|_| self.name.starts_with("--")) {
            _ = write!(out, " <{kind}>");
        }
        if let Some(value) = &self.value {
            _ = write!(out, ": {}", write_tokens(value));
        }
        out + ")"
    }

    /// Its value for an element, if that is of the right kind.
    fn resolve(&self, style: Option<&ComputedStyle>) -> Option<String> {
        let own = match &self.value {
            Some(value) => value.to_vec(),
            None => match &*self.name {
                "color" => return Some(color_text(style?.color)),
                "accent-color" => return style?.accent().map(color_text),
                name => style?.custom.get(name)?.to_vec(),
            },
        };
        match self.kind.as_deref() {
            None => return Some(write_tokens(&own)),
            Some("color") => {
                let own = scheme::one_side(&own, style.map(ComputedStyle::sides).unwrap_or_default());
                let mut cursor = Cursor::new(&own);
                cursor.trim();
                let color = parse_any(&mut cursor, style.map(|style| style.color), 0)?.to_srgb();
                cursor.skip_whitespace();
                return cursor.is_empty().then(|| color_text(color));
            }
            _ => {}
        }
        let mut cursor = Cursor::new(&own);
        cursor.trim();
        let fits = match (self.kind.as_deref()?, cursor.tokens()) {
            ("number" | "integer", [token]) => matches!(token, Token::Number(_)),
            ("percentage", [token]) => matches!(token, Token::Percentage(_)),
            ("length" | "angle" | "time", [token]) => matches!(token, Token::Dimension(..)),
            ("string", [token]) => matches!(token, Token::String(_)),
            (_, tokens) => !tokens.is_empty(),
        };
        fits.then(|| write_tokens(&own))
    }
}

/// The value of `link-parameters`, or `None` inside for `none`.
pub fn link_parameters(cursor: Cursor) -> Option<Option<Rc<[LinkParameter]>>> {
    if matches!(cursor.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none")) {
        return Some(None);
    }
    let read = |mut part: Cursor| {
        let mut all = parameters(&mut part)?;
        (all.len() == 1).then(|| all.remove(0))
    };
    cursor.split_commas().into_iter().map(read).collect::<Option<Vec<_>>>().map(|all| Some(all.into()))
}

/// Reads any number of `param()`s next to each other, and nothing else.
pub fn parameters(cursor: &mut Cursor) -> Option<Vec<LinkParameter>> {
    let mut found = Vec::new();
    cursor.trim();
    while let Some(token) = cursor.next() {
        match token {
            Token::Function(name) if name.eq_ignore_ascii_case("param") => {
                found.push(LinkParameter::parse(cursor.block(&Token::CloseParen))?);
            }
            _ => return None,
        }
        cursor.skip_whitespace();
    }
    Some(found)
}

/// How a `url()` wants its address to be asked for:
/// <https://drafts.csswg.org/css-values-5/#request-url-modifiers>
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Modifiers {
    /// `anonymous` or `use-credentials`.
    pub cross_origin: Option<Rc<str>>,
    pub integrity: Rc<str>,
    pub referrer_policy: Option<Rc<str>>,
}

const REFERRER_POLICIES: [&str; 8] = [
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];

impl Modifiers {
    fn read(&mut self, name: &str, mut body: Cursor) -> Option<()> {
        body.trim();
        let [token] = body.tokens() else { return None };
        let word = |known: &[&str]| {
            let Token::Ident(word) = token else { return None };
            known.iter().find(|name| word.eq_ignore_ascii_case(name)).map(|name| Rc::from(*name))
        };
        match (name.to_ascii_lowercase().as_str(), token) {
            ("cross-origin", _) => self.cross_origin = Some(word(&["anonymous", "use-credentials"])?),
            ("referrer-policy", _) => self.referrer_policy = Some(word(&REFERRER_POLICIES)?),
            ("integrity", Token::String(hashes)) => self.integrity = hashes.as_str().into(),
            _ => return None,
        }
        Some(())
    }
}

/// Reads what comes after the address in a `url()`.
pub(crate) fn of_url(mut cursor: Cursor) -> Option<(Vec<LinkParameter>, Modifiers)> {
    let (mut parameters, mut modifiers) = (Vec::new(), Modifiers::default());
    let mut seen: Vec<String> = Vec::new();
    cursor.trim();
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { return None };
        let body = cursor.block(&Token::CloseParen);
        if name.eq_ignore_ascii_case("param") {
            parameters.push(LinkParameter::parse(body)?);
        } else {
            let name = name.to_ascii_lowercase();
            modifiers.read(&name, body)?;
            if seen.contains(&name) {
                return None;
            }
            seen.push(name);
        }
        cursor.skip_whitespace();
    }
    Some((parameters, modifiers))
}

/// Whether each address in a value is asked for in a way that is known.
pub(crate) fn is_known(mut value: Cursor) -> bool {
    while let Some(token) = value.next() {
        if matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("url")) {
            let mut body = value.block(&Token::CloseParen);
            body.skip_whitespace();
            body.next();
            if of_url(body).is_none() {
                return false;
            }
        }
    }
    true
}

/// What comes after the address in a `url()` in the order it is written in.
pub(crate) fn ordered(mut cursor: Cursor) -> Vec<Token> {
    let mut found: Vec<(usize, Vec<Token>)> = Vec::new();
    cursor.trim();
    while !cursor.is_empty() {
        let all = cursor.tokens();
        let place = match cursor.next() {
            Some(Token::Function(name)) => {
                cursor.block(&Token::CloseParen);
                let known = ["cross-origin", "integrity", "referrer-policy"];
                known.iter().position(|known| name.eq_ignore_ascii_case(known)).unwrap_or(known.len())
            }
            _ => usize::MAX,
        };
        let mut own = all[..all.len() - cursor.tokens().len()].to_vec();
        close(&mut own);
        found.push((place, own));
        cursor.skip_whitespace();
    }
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, own)| own).collect::<Vec<_>>().join(&Token::Whitespace)
}

/// Does so for each `url()` in a value.
pub(crate) fn order_modifiers(tokens: &mut Vec<Token>) {
    let is_url = |token: &Token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("url"));
    let mut from = 0;
    while let Some(start) = tokens[from..].iter().position(is_url) {
        from += start + 1;
        let mut body = Cursor::new(&tokens[from..]).block(&Token::CloseParen);
        let end = from + body.tokens().len();
        body.skip_whitespace();
        body.next();
        let start = end - body.tokens().len();
        body.trim();
        if !body.is_empty() {
            let mut own = vec![Token::Whitespace];
            own.extend(ordered(body));
            tokens.splice(start..end, own);
        }
    }
}

/// How an address in a style has to be asked for.
pub fn modifiers(address: &str) -> Modifiers {
    let (_, own, _) = split(address);
    if own.is_empty() {
        return Modifiers::default();
    }
    of_url(Cursor::new(&tokenize(own))).unwrap_or_default().1
}

pub fn text(parameters: Option<&[LinkParameter]>) -> String {
    let Some(parameters) = parameters else { return "none".to_owned() };
    parameters.iter().map(LinkParameter::text).collect::<Vec<_>>().join(", ")
}

/// The names and values that an element passes on.
pub fn resolve(parameters: &[LinkParameter], style: Option<&ComputedStyle>) -> Vec<(Rc<str>, String)> {
    parameters.iter().filter_map(|own| Some((own.name.clone(), own.resolve(style)?))).collect()
}

/// What the fragment of an address passes on.
pub fn of_fragment(fragment: &str, style: Option<&ComputedStyle>) -> Vec<(Rc<str>, String)> {
    let Some((_, directive)) = fragment.split_once(":~:") else { return Vec::new() };
    let read = |part: &str| parameters(&mut Cursor::new(&tokenize(&decode(part))));
    resolve(&directive.split('&').filter_map(read).flatten().collect::<Vec<_>>(), style)
}

fn decode(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let hex = |digit: u8| (digit as char).to_digit(16);
        if let ([high, low, after @ ..], b'%') = (after, *first)
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            out.push((high * 16 + low) as u8);
            rest = after;
        } else {
            out.push(*first);
            rest = after;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Notes values in the text of an address.
fn encode(passed: &[(Rc<str>, String)], out: &mut String) {
    for (name, value) in passed {
        _ = write!(out, "{name}:");
        for letter in value.chars() {
            match letter {
                // These have a meaning in addresses.
                '#' | '%' | '&' | OF_URL | PASSED => _ = write!(out, "%{:02x}", u32::from(letter)),
                _ => out.push(letter),
            }
        }
        out.push('&');
    }
}

/// An address in a style: that itself, what its `url()` passes, and what the
/// element does.
pub fn split(address: &str) -> (&str, &str, &str) {
    let (rest, passed) = address.split_once(PASSED).unwrap_or((address, ""));
    let (address, own) = rest.split_once(OF_URL).unwrap_or((rest, ""));
    (address.split_once(DENSITY).map_or(address, |(address, _)| address), own, passed)
}

/// An address for a picture with this many pixels in each of CSS.
pub(crate) fn dense(address: &str, density: f32) -> Rc<str> {
    let (plain, ..) = split(address);
    format!("{plain}{DENSITY}{density}{}", &address[plain.len()..]).into()
}

/// How many pixels of the picture at an address in a style there are in each of
/// CSS.
pub fn density(address: &str) -> f32 {
    let Some((_, rest)) = address.split_once(DENSITY) else { return 1.0 };
    rest.split([OF_URL, PASSED]).next().and_then(|density| density.parse().ok()).unwrap_or(1.0)
}

/// All that was passed with an address, from the least important.
pub fn passed(address: &str) -> Vec<(Rc<str>, String)> {
    let (address, _, passed) = split(address);
    let read = |text: &str| -> Vec<(Rc<str>, String)> {
        let pairs = text.split('&').filter_map(|pair| pair.split_once(':'));
        pairs.map(|(name, value)| (name.into(), decode(value))).collect()
    };
    let (element, own) = passed.split_once(PASSED).unwrap_or((passed, ""));
    let mut all = read(element);
    all.extend(address.split_once('#').into_iter().flat_map(|(_, fragment)| of_fragment(fragment, None)));
    all.extend(read(own));
    all
}

/// Whether an address is another one once an element passes this with it.
pub(crate) fn is_passed(address: &str, element: &str) -> bool {
    !element.is_empty() || address.contains([OF_URL, PASSED])
}

/// The address with what an element passes now. `None` if it stays as it is.
pub(crate) fn pass(address: &str, element: &str, style: &ComputedStyle) -> Option<Rc<str>> {
    if !is_passed(address, element) {
        return None;
    }
    let (plain, own, _) = split(address);
    let mut out = address.split_once(PASSED).map_or(address, |(before, _)| before).to_owned();
    let own = of_url(Cursor::new(&tokenize(own))).unwrap_or_default().0;
    if !element.is_empty() || !own.is_empty() {
        out.push(PASSED);
        out.push_str(element);
        out.push(PASSED);
        encode(&resolve(&own, Some(style)), &mut out);
    }
    debug_assert!(out.starts_with(plain));
    Some(out.into())
}

/// What the property of an element passes with every address.
pub(crate) fn of_element(style: &ComputedStyle) -> String {
    let mut out = String::new();
    if let Some(parameters) = style.link_parameters.as_deref() {
        encode(&resolve(parameters, Some(style)), &mut out);
    }
    out
}

/// The address as it is written in a style sheet.
pub(crate) fn written(address: &str) -> (&str, String) {
    let (address, own, _) = split(address);
    (address, if own.is_empty() { String::new() } else { format!(" {own}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_read_and_written() {
        let text = |css: &str| {
            link_parameters(Cursor::new(&tokenize(css))).map(|parameters| super::text(parameters.as_deref()))
        };
        for css in ["none", "param(color)", "param(--a: red), param(--b <color>: 1px)", "param(--a: )"] {
            assert_eq!(text(css).as_deref(), Some(css));
        }
        for css in ["param()", "param(red: 1)", "param(--a red)", "param(--a)", "param(--a: 1),", "1"] {
            assert_eq!(text(css), None, "{css}");
        }
    }

    #[test]
    fn addresses_say_how_to_ask_for_them() {
        let read = |css: &str| {
            let address = crate::values::content::url(&mut Cursor::new(&tokenize(css)))?;
            let Modifiers { cross_origin, integrity, referrer_policy } = modifiers(&address);
            assert_eq!(split(&address).0, "a.png");
            let words = [cross_origin, Some(integrity), referrer_policy];
            Some(words.map(|word| word.as_deref().unwrap_or("-").to_owned()).join(" "))
        };
        let written = |css: &str| {
            let mut tokens = tokenize(css);
            order_modifiers(&mut tokens);
            write_tokens(&tokens)
        };
        let mixed = "url('a' referrer-policy(origin)  param(--b: 1) integrity('c') cross-origin(anonymous)) b url('d')";
        let right = "url(\"a\" cross-origin(anonymous) integrity(\"c\") referrer-policy(origin) param(--b: 1)) b url(\"d\")";
        assert_eq!(written(mixed), right);
        let all = "url('a.png' Cross-Origin(anonymous) integrity('sha256-a') param(--b: 1) referrer-policy(ORIGIN))";
        assert_eq!(read(all).as_deref(), Some("anonymous sha256-a origin"));
        assert_eq!(read("url('a.png')").as_deref(), Some("-  -"));
        for name in ["cross-origin(anonymous)", "integrity('')", "referrer-policy(origin)"] {
            assert!(read(&format!("url('a.png' {name})")).is_some());
            assert_eq!(read(&format!("url('a.png' {name} param(--a: 1) {name})")), None, "{name}");
        }
        for css in
            ["cross-origin()", "cross-origin(all)", "integrity(a)", "referrer-policy(some)", "other(a)", "a"]
        {
            assert_eq!(read(&format!("url('a.png' {css})")), None, "{css}");
        }
    }

    #[test]
    fn addresses_carry_densities() {
        for own in ["", "\u{1}param(--a: 1)"] {
            let address = dense(&format!("a.png{own}"), 0.5);
            assert_eq!((split(&address).0, density(&address)), ("a.png", 0.5));
            assert_eq!(split(&address).1, own.trim_start_matches(OF_URL));
        }
        assert_eq!(density("a.png"), 1.0);
    }

    #[test]
    fn addresses_carry_parameters() {
        let pairs = |address: &str| {
            let all = passed(address).into_iter().map(|(name, value)| format!("{name}={value}"));
            all.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(pairs("a.svg#b:~:param(--x:%23fff)&param(--y: 1)&text=c"), "--x=#fff --y=1");
        let mut own = "a.svg#:~:param(--x:2)".to_owned();
        own.push(PASSED);
        encode(&[("--x".into(), "#1&%".into())], &mut own);
        assert_eq!(pairs(&own), "--x=#1&% --x=2");
        assert_eq!(split(&own).0, "a.svg#:~:param(--x:2)");
    }
}
