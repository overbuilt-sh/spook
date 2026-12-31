//! Attributes that style an element, from before there was CSS:
//! <https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints>

use crate::syntax::parse_declarations;
use crate::values::{Declaration, Longhand};
use spook_dom::{Document, Element, Mode, Namespace, NodeId};
use spook_encoding::Encoding;
use std::borrow::Cow;
use std::fmt::Write;

/// The declarations that an element's attributes stand for.
///
/// `container` is what shows the document in another one, if anything does.
/// `encoding` is that of the document.
pub fn hints(
    document: &Document,
    id: NodeId,
    element: &Element,
    container: Option<&Element>,
    encoding: Encoding,
) -> Vec<Declaration> {
    if element.namespace == Namespace::Svg {
        let mut found = super::presentation::attributes(element, document.kind(id).mode == Mode::Quirks);
        // https://github.com/w3c/svgwg/issues/1057
        let is_svg = |id| document.element(id).is_some_and(|e| e.namespace == Namespace::Svg);
        let is_svg = |id| is_svg(id) && document.element(id).is_some_and(|e| e.name != "foreignObject");
        if element.name == "svg" && document.parent(id).is_some_and(is_svg) {
            found.retain(|own| !matches!(own.property, Longhand::Width | Longhand::Height));
        }
        return found;
    }
    if element.namespace == Namespace::MathMl {
        return super::mathml::attributes(element);
    }
    let mut css = String::new();
    let tag = element.name.as_str();
    if tag == "html" {
        // https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme
        let of = |meta: NodeId| {
            let meta = document.element(meta).filter(|e| e.is_html("meta"))?;
            let is_it = meta.attr("name").is_some_and(|name| name.eq_ignore_ascii_case("color-scheme"));
            let all =
                parse_declarations(&format!("color-scheme:{}", meta.attr("content").filter(|_| is_it)?));
            all.into_iter().next().filter(|d| d.property == Longhand::ColorScheme)
        };
        let head =
            document.children(id).find(|child| document.element(*child).is_some_and(|e| e.is_html("head")));
        return head.and_then(|head| document.children(head).find_map(of)).into_iter().collect();
    }
    if tag == "body" {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page
        for (side, both, own) in [
            ("top", "marginheight", "topmargin"),
            ("bottom", "marginheight", "bottommargin"),
            ("left", "marginwidth", "leftmargin"),
            ("right", "marginwidth", "rightmargin"),
        ] {
            let attribute = element.attr(both).or_else(|| element.attr(own));
            let margin = attribute.or_else(|| container?.attr(both)).and_then(dimension);
            if let Some(margin) = margin.filter(|margin| !margin.ends_with('%')) {
                let _ = write!(css, "margin-{side}:{margin};");
            }
        }
    }
    let embedded = matches!(tag, "img" | "iframe" | "embed" | "object" | "video");
    let is_image = embedded || (tag == "input" && element.attr("type") == Some("image"));
    let is_cell = matches!(tag, "td" | "th");
    let aligns_blocks = is_cell || matches!(tag, "div" | "thead" | "tbody" | "tfoot" | "tr");
    if is_cell {
        // The table decides how much room there is around the content.
        let around = std::iter::successors(document.parent(id), |id| document.parent(*id)).take(3);
        if let Some(table) = around.filter_map(|id| document.element(id)).find(|e| e.name == "table") {
            if let Some(padding) = table.attr("cellpadding").and_then(dimension) {
                let _ = write!(css, "padding:{padding};");
            }
            css += match table.attr("rules").unwrap_or("").to_ascii_lowercase().as_str() {
                "none" | "groups" | "rows" => "border:1px none;",
                "cols" => "border:1px none;border-left-style:solid;border-right-style:solid;",
                "all" => "border:1px solid;",
                _ if table.attr("border").is_some_and(|border| table_border(border) > 0) => {
                    "border:1px inset gray;"
                }
                _ => "",
            };
        }
    }
    for attribute in &element.attributes {
        let value = attribute.value.trim();
        let _ = match attribute.name.as_str() {
            name @ ("width" | "height") if is_image || is_cell || tag == "table" => match dimension(value) {
                Some(size) => write!(css, "{name}:{size};"),
                None => Ok(()),
            },
            "width" if matches!(tag, "hr" | "col" | "colgroup") => match dimension(value) {
                Some(size) => write!(css, "width:{size};"),
                None => Ok(()),
            },
            "height" if matches!(tag, "tr" | "thead" | "tbody" | "tfoot") => match dimension(value) {
                Some(size) => write!(css, "height:{size};"),
                None => Ok(()),
            },
            "hspace" if is_image => match dimension(value) {
                Some(size) => write!(css, "margin-left:{size};margin-right:{size};"),
                None => Ok(()),
            },
            "vspace" if is_image => match dimension(value) {
                Some(size) => write!(css, "margin-top:{size};margin-bottom:{size};"),
                None => Ok(()),
            },
            "border" if tag == "img" || tag == "object" => match dimension(value) {
                Some(size) => write!(css, "border:{size} solid;"),
                None => Ok(()),
            },
            "border" if tag == "table" => {
                write!(css, "border-width:{}px;", table_border(value))
            }
            "bordercolor" if tag == "table" => color(&mut css, "border-color", value),
            "cellspacing" if tag == "table" => match dimension(value) {
                Some(size) => write!(css, "border-spacing:{size};"),
                None => Ok(()),
            },
            "align" if tag == "caption" && value.eq_ignore_ascii_case("bottom") => {
                write!(css, "caption-side:bottom;")
            }
            "bgcolor" if is_cell || matches!(tag, "body" | "table" | "tr" | "thead" | "tbody" | "tfoot") => {
                color(&mut css, "background-color", value)
            }
            // Quoted as a whole, so nothing in it can end the string.
            "background"
                if is_cell || matches!(tag, "body" | "table" | "tr" | "thead" | "tbody" | "tfoot") =>
            {
                let address = value.replace(['"', '\\', '\n', '\r', '\u{c}'], "");
                let address = with_query_in(encoding, &address);
                write!(css, "background-image:url(\"{address}\");")
            }
            "text" if tag == "body" => color(&mut css, "color", value),
            "color" if tag == "font" => color(&mut css, "color", value),
            "face" if tag == "font" => {
                let families = value.replace(['{', '}', ';', '\\', '!'], "");
                write!(css, "font-family:{families};")
            }
            "size" if tag == "font" => match font_size(value) {
                Some(size) => write!(css, "font-size:{size};"),
                None => Ok(()),
            },
            // The one of a legend is about where it goes, not the text in it.
            "align" if tag != "legend" => {
                let value = value.to_ascii_lowercase();
                match (value.as_str(), tag) {
                    ("left" | "right", _) if is_image || tag == "table" => write!(css, "float:{value};"),
                    ("center", "table") => write!(css, "margin-left:auto;margin-right:auto;"),
                    ("top" | "middle" | "bottom", _) if is_image => write!(css, "vertical-align:{value};"),
                    ("middle", _) if aligns_blocks => write!(css, "text-align:-webkit-center;"),
                    ("left" | "right" | "center", _) if aligns_blocks => {
                        write!(css, "text-align:-webkit-{value};")
                    }
                    ("left" | "right" | "center" | "justify", _) if !is_image && tag != "table" => {
                        write!(css, "text-align:{value};")
                    }
                    _ => Ok(()),
                }
            }
            "valign" => match value.to_ascii_lowercase().as_str() {
                value @ ("top" | "middle" | "bottom" | "baseline") => write!(css, "vertical-align:{value};"),
                _ => Ok(()),
            },
            "type" if matches!(tag, "ol" | "ul" | "li") => {
                let style = match value {
                    _ if tag == "ul" => "",
                    "1" => "decimal",
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    _ => "",
                };
                let mut bullets = ["none", "disc", "circle", "square"].into_iter().filter(|_| tag != "ol");
                let bullet = bullets.find(|name| name.eq_ignore_ascii_case(value));
                let style = bullet.unwrap_or(style);
                write!(css, "list-style-type:{style};")
            }
            "rows" if tag == "textarea" => match value.parse::<u32>() {
                Ok(rows) if rows > 0 => write!(css, "block-size:{rows}lh;"),
                _ => Ok(()),
            },
            "clear" if tag == "br" => match value.to_ascii_lowercase().as_str() {
                side @ ("left" | "right") => write!(css, "clear:{side};"),
                "all" | "both" => write!(css, "clear:both;"),
                _ => Ok(()),
            },
            "nowrap" if is_cell => write!(css, "white-space:nowrap;"),
            _ => Ok(()),
        };
    }
    if matches!(tag, "img" | "video" | "canvas") || (is_image && tag == "input") {
        // Keeps room for the picture until it has loaded.
        let number = |name| element.attr(name)?.trim().parse::<u32>().ok().filter(|n| *n > 0);
        if let (Some(width), Some(height)) = (number("width"), number("height")) {
            let _ = write!(css, "aspect-ratio:auto {width}/{height};");
        }
    }
    if tag == "select" {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
        let size = element.attr("size").and_then(|size| size.trim().parse::<u32>().ok()).filter(|n| *n > 0);
        let rows = size.or_else(|| element.attr("multiple").map(|_| 4));
        if let Some(rows) = rows.filter(|rows| *rows > 1 || element.attr("multiple").is_some()) {
            // With the usual padding and border.
            let _ = write!(css, "block-size:calc({rows}lh + 6px);padding-inline-end:6px;overflow:auto;");
        }
    }
    if css.is_empty() { Vec::new() } else { parse_declarations(&css) }
}

/// An address as it means the same in a style sheet, where a query is always in
/// UTF-8 and not in the document's encoding.
fn with_query_in(encoding: Encoding, address: &str) -> Cow<'_, str> {
    let (whole, fragment) = address.split_at(address.find('#').unwrap_or(address.len()));
    let Some((path, query)) = whole.split_once('?') else { return address.into() };
    // Only addresses of these kinds, or without one, are for old servers.
    let is_old = path.split_once(':').is_none_or(|(kind, _)| {
        ["http", "https", "ftp", "file"].iter().any(|old| kind.eq_ignore_ascii_case(old))
            || kind.contains('/')
    });
    if encoding.for_output() == Encoding::Utf8 || !is_old {
        return address.into();
    }
    let mut out = format!("{path}?");
    for byte in spook_encoding::encode_query(encoding, query) {
        match byte {
            b'!' | b'$'..=b'&' | b'('..=b';' | b'=' | b'?'..=b'[' | b']'..=b'~' => out.push(byte.into()),
            b'\\' => out.push_str("\\\\"),
            _ => _ = write!(out, "%{byte:02X}"),
        }
    }
    (out + fragment).into()
}

#[test]
fn queries_of_addresses_are_in_the_encoding_of_the_document() {
    let [cyrillic, japanese] =
        ["windows-1251", "iso-2022-jp"].map(|name| Encoding::from_label(name).unwrap());
    for (encoding, address, expected) in [
        (Encoding::Utf8, "a?\u{ff}", "a?\u{ff}"),
        (Encoding::Utf16Be, "a?\u{ff}", "a?\u{ff}"),
        (Encoding::WINDOWS_1252, "\u{ff}?\u{ff}%20&b #\u{ff}", "\u{ff}?%FF%20&b%20#\u{ff}"),
        (Encoding::WINDOWS_1252, "a#?\u{ff}", "a#?\u{ff}"),
        (Encoding::WINDOWS_1252, "HTTP://a.example/?\u{ff}", "HTTP://a.example/?%FF"),
        (Encoding::WINDOWS_1252, "blob:a?\u{ff}", "blob:a?\u{ff}"),
        (cyrillic, "?\u{ff}", "?%26%23255%3B"),
        (japanese, "?日", "?%1B$BF|%1B(B"),
    ] {
        assert_eq!(with_query_in(encoding, address), expected, "{address}");
    }
}

/// The `border` attribute of a table. Anything that is not a number is `1`.
fn table_border(value: &str) -> u32 {
    let value = value.trim_start();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number = digits[..end].parse().unwrap_or(1);
    if value.starts_with('-') && number > 0 { 1 } else { number }
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values>
fn dimension(value: &str) -> Option<String> {
    let end = value.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(value.len());
    let number: f32 = value[..end].parse().ok()?;
    Some(format!("{number}{}", if value[end..].starts_with('%') { "%" } else { "px" }))
}

/// <https://html.spec.whatwg.org/multipage/rendering.html#rules-for-parsing-a-legacy-font-size>
pub fn font_size(value: &str) -> Option<&'static str> {
    const SIZES: [&str; 7] = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
    let value = value.trim_ascii_start();
    let (sign, digits) = match value.as_bytes().first()? {
        b'+' => (1, &value[1..]),
        b'-' => (-1, &value[1..]),
        _ => (0, value),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let number = digits[..end].parse::<i64>().unwrap_or(7).min(7);
    let number = if sign == 0 { number } else { 3 + sign * number };
    Some(SIZES[number.clamp(1, 7) as usize - 1])
}

fn color(css: &mut String, property: &str, value: &str) -> std::fmt::Result {
    let is_hex = value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit());
    // Nothing in here may end the declaration and start another.
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#') {
        return Ok(());
    }
    write!(css, "{property}:{}{value};", if is_hex { "#" } else { "" })
}
