//! Attributes that style an element, from before there was CSS:
//! <https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints>

use super::Viewport;
use crate::source_set::source_of;
use crate::syntax::parse_declarations;
use crate::values::{Color, Declaration, Longhand, Value};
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
    viewport: Viewport,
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
            let meta = document.element(meta).filter(|meta| meta.is_color_scheme())?;
            let mut all = parse_declarations(&format!("color-scheme:{}", meta.attr("content")?));
            let mut only = all.pop().filter(|only| all.is_empty() && !only.important)?;
            // It does not set the property, but says what `normal` means.
            let Value::ColorScheme(scheme) = &only.value else { return None };
            only.value = Value::ColorScheme(scheme.of_page());
            Some(only)
        };
        let head =
            document.children(id).find(|child| document.element(*child).is_some_and(|e| e.is_html("head")));
        let found = head.and_then(|head| document.children(head).find_map(of));
        let is_scattered = document.parent(id).is_some_and(|page| document.has_scattered_schemes(page));
        // Going through the whole page is only worth it if there is one.
        let found = found.or_else(|| is_scattered.then(|| document.descendants(id).find_map(of))?);
        return found.into_iter().collect();
    }
    if tag == "body" {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-page
        for (side, both, own) in [
            ("top", "marginheight", "topmargin"),
            ("bottom", "marginheight", "topmargin"),
            ("left", "marginwidth", "leftmargin"),
            ("right", "marginwidth", "leftmargin"),
        ] {
            let attribute = element.attr(both).or_else(|| element.attr(own));
            if let Some(margin) = attribute.or_else(|| container?.attr(both)).and_then(pixels) {
                let _ = write!(css, "margin-{side}:{margin}px;");
            }
        }
    }
    let is_said = |name: &str| element.attr(name).is_some_and(|value| !value.trim().is_empty());
    if tag == "embed" && !is_said("src") && element.attr("type").is_none() {
        // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element
        // It represents nothing, whatever size the page gives it.
        css += "display:none!important;";
    }
    let embedded = matches!(tag, "img" | "iframe" | "embed" | "object" | "video");
    let is_button =
        tag == "input" && element.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("image"));
    let is_image = embedded || is_button;
    let has_space = matches!(tag, "img" | "embed" | "object" | "marquee") || is_button;
    let is_cell = matches!(tag, "td" | "th");
    let is_table_part = is_cell || matches!(tag, "thead" | "tbody" | "tfoot" | "tr");
    let aligns_blocks = is_table_part || tag == "div";
    if tag == "form" && !document.kind(id).xml {
        // The parser leaves these empty, between the rows.
        let around = document.parent(id).and_then(|id| document.element(id));
        let is_in_table =
            |e: &Element| ["table", "thead", "tbody", "tfoot", "tr"].iter().any(|t| e.is_html(t));
        if around.is_some_and(is_in_table) {
            css += "display:none!important;";
        }
    }
    let source = if tag == "img" { source_of(document, id, viewport) } else { None };
    let sized = source.filter(|e| e.attr("width").or(e.attr("height")).is_some()).unwrap_or(element);
    if is_image || tag == "marquee" {
        for name in ["width", "height"] {
            if let Some(size) = sized.attr(name).and_then(dimension) {
                let _ = write!(css, "{name}:{size};");
            }
        }
    }
    if is_cell {
        // The table decides how much room there is around the content.
        let around = std::iter::successors(document.parent(id), |id| document.parent(*id)).take(3);
        if let Some(table) = around.filter_map(|id| document.element(id)).find(|e| e.name == "table") {
            if let Some(padding) = table.attr("cellpadding").and_then(pixels) {
                let _ = write!(css, "padding:{padding}px;");
            }
            css += match table.attr("rules").unwrap_or("").to_ascii_lowercase().as_str() {
                "none" | "groups" | "rows" => "border:1px none;",
                "cols" => "border:1px none;border-left-style:solid;border-right-style:solid;",
                "all" => "border:1px solid;",
                _ if table.attr("border").is_some_and(|border| table_border(border) > 0) => {
                    "border:1px inset;"
                }
                _ => "",
            };
            let _ = color(&mut css, "border-color", table.attr("bordercolor").unwrap_or(""));
        }
    }
    for attribute in &element.attributes {
        let value = attribute.value.trim();
        let _ = match attribute.name.as_str() {
            name @ ("width" | "height") if is_cell || tag == "table" => match dimension(value) {
                // Many pages say 0 for what is as large as its content.
                Some(size) if (name == "width" || is_cell) && matches!(&*size, "0px" | "0%") => Ok(()),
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
            "hspace" if has_space => match dimension(value) {
                Some(size) => write!(css, "margin-left:{size};margin-right:{size};"),
                None => Ok(()),
            },
            "vspace" if has_space => match dimension(value) {
                Some(size) => write!(css, "margin-top:{size};margin-bottom:{size};"),
                None => Ok(()),
            },
            "border" if tag == "img" || tag == "object" || is_button => match pixels(value) {
                Some(size) if size > 0 => write!(css, "border:{size}px solid;"),
                _ => Ok(()),
            },
            "frameborder" if tag == "iframe" => match integer(value) {
                None | Some(0) => write!(css, "border-width:0;"),
                Some(_) => Ok(()),
            },
            "border" if tag == "table" => {
                write!(css, "border-width:{}px;", table_border(value))
            }
            "bordercolor" if tag == "table" => color(&mut css, "border-color", &attribute.value),
            "cellspacing" if tag == "table" => match pixels(value) {
                Some(size) => write!(css, "border-spacing:{size}px;"),
                None => Ok(()),
            },
            "align" if tag == "caption" && value.eq_ignore_ascii_case("bottom") => {
                write!(css, "caption-side:bottom;")
            }
            "bgcolor" if is_table_part || matches!(tag, "body" | "table" | "marquee") => {
                color(&mut css, "background-color", &attribute.value)
            }
            // Quoted as a whole, so nothing in it can end the string.
            "background" if is_table_part || matches!(tag, "body" | "table") => {
                let address = value.replace(['"', '\\', '\n', '\r', '\u{c}'], "");
                let address = with_query_in(encoding, &address);
                write!(css, "background-image:url(\"{address}\");")
            }
            "text" if tag == "body" => color(&mut css, "color", &attribute.value),
            "color" if matches!(tag, "font" | "hr") => color(&mut css, "color", &attribute.value),
            "face" if tag == "font" => {
                let families = value.replace(['{', '}', ';', '\\', '!'], "");
                write!(css, "font-family:{families};")
            }
            "size" if tag == "font" => match font_size(value) {
                Some(size) => write!(css, "font-size:{size};"),
                None => Ok(()),
            },
            "align" if tag == "hr" => match value.to_ascii_lowercase().as_str() {
                "left" => write!(css, "margin-left:0;margin-right:auto;"),
                "right" => write!(css, "margin-left:auto;margin-right:0;"),
                "center" => write!(css, "margin-left:auto;margin-right:auto;"),
                _ => Ok(()),
            },
            "align" => {
                let value = value.to_ascii_lowercase();
                match (value.as_str(), tag) {
                    _ if tag == "video" => Ok(()),
                    ("left" | "right", _) if is_image || tag == "table" => write!(css, "float:{value};"),
                    ("center", "table") => write!(css, "margin-left:auto;margin-right:auto;"),
                    _ if is_image => match value.as_str() {
                        "top" => write!(css, "vertical-align:top;"),
                        "middle" | "center" => write!(css, "vertical-align:-webkit-baseline-middle;"),
                        // As browsers have it, `absbottom` is the real one.
                        "baseline" | "bottom" => write!(css, "vertical-align:baseline;"),
                        "absbottom" => write!(css, "vertical-align:bottom;"),
                        "texttop" => write!(css, "vertical-align:text-top;"),
                        "absmiddle" | "abscenter" => write!(css, "vertical-align:middle;"),
                        _ => Ok(()),
                    },
                    ("middle", _) if aligns_blocks => write!(css, "text-align:-webkit-center;"),
                    ("absmiddle", _) if is_table_part => write!(css, "text-align:center;"),
                    ("left" | "right" | "center", _) if aligns_blocks => {
                        write!(css, "text-align:-webkit-{value};")
                    }
                    ("justify", _) if aligns_blocks => write!(css, "text-align:justify;"),
                    (
                        "left" | "right" | "center" | "justify",
                        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
                    ) => {
                        write!(css, "text-align:{value};")
                    }
                    _ => Ok(()),
                }
            }
            "valign" if is_table_part => match value.to_ascii_lowercase().as_str() {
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
    let number = |name: &str| element.attr(name).and_then(integer);
    let is_reversed = tag == "ol" && element.attr("reversed").is_some();
    if is_reversed || tag == "ol" && number("start").is_some() {
        // https://html.spec.whatwg.org/multipage/rendering.html#lists
        let name = if is_reversed { "reversed(list-item)" } else { "list-item" };
        let before = if is_reversed { 1 } else { -1 };
        let start = number("start").map(|start| start.saturating_add(before).to_string());
        let _ = write!(css, "counter-reset:{name} {};", start.unwrap_or_default());
    }
    // Layout reads larger ones from the attribute, as numbers in CSS lose digits.
    let is_exact = |value: &i64| value.unsigned_abs() <= 1 << 24;
    if let Some(value) = number("value").filter(is_exact).filter(|_| tag == "li") {
        let _ = write!(css, "counter-set:list-item {value};");
    }
    if tag == "hr" {
        let is_flat = element.attr("color").or(element.attr("noshade")).is_some();
        if is_flat {
            css += "border-style:solid;";
        }
        let _ = match element.attr("size").and_then(pixels) {
            Some(size) if is_flat => write!(css, "border-width:{}px;", size as f32 / 2.0),
            Some(1) => write!(css, "border-bottom-width:0;"),
            Some(size) if size > 1 => write!(css, "height:{}px;", size - 2),
            _ => Ok(()),
        };
    }
    if matches!(tag, "img" | "video" | "canvas") || is_button {
        // Keeps room for the picture until it has loaded.
        let number = |name| {
            let value = sized.attr(name)?;
            if tag == "canvas" {
                return pixels(value).map(|size| size as f32);
            }
            measure(value).filter(|(_, is_part)| !is_part).map(|(size, _)| size)
        };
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

/// A length, or whether it is a percentage:
/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values>
fn measure(value: &str) -> Option<(f32, bool)> {
    let value = value.trim_ascii_start();
    let digits = |text: &str| text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let whole = digits(value);
    if whole == 0 {
        return None;
    }
    let end = value[whole..].strip_prefix('.').map_or(whole, |part| whole + 1 + digits(part));
    let number: f32 = value[..end].parse().ok()?;
    number.is_finite().then(|| (number, value[end..].starts_with('%')))
}

fn dimension(value: &str) -> Option<String> {
    let (number, is_part) = measure(value)?;
    Some(format!("{number}{}", if is_part { "%" } else { "px" }))
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers>
fn integer(value: &str) -> Option<i64> {
    let value = value.trim_ascii_start();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: i64 = digits[..end].parse().ok()?;
    Some(if value.starts_with('-') { -number } else { number })
}

/// A number of pixels, which is no less than zero.
fn pixels(value: &str) -> Option<i64> {
    integer(value).filter(|number| *number >= 0)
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
    match Color::from_attribute(value) {
        Some(Color { r, g, b, .. }) => write!(css, "{property}:#{r:02x}{g:02x}{b:02x};"),
        None => Ok(()),
    }
}
