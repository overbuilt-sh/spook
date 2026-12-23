//! Attributes that style an element, from before there was CSS:
//! <https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints>

use crate::syntax::parse_declarations;
use crate::values::Declaration;
use spook_dom::Element;
use std::fmt::Write;

/// The declarations that an element's attributes stand for.
pub fn hints(element: &Element) -> Vec<Declaration> {
    let mut css = String::new();
    let tag = element.name.as_str();
    let embedded = matches!(tag, "img" | "iframe" | "embed" | "object" | "video");
    let is_image = embedded || (tag == "input" && element.attr("type") == Some("image"));
    let is_cell = matches!(tag, "td" | "th");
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
            "bgcolor" if is_cell || matches!(tag, "body" | "table" | "tr" | "thead" | "tbody" | "tfoot") => {
                color(&mut css, "background-color", value)
            }
            // Quoted as a whole, so nothing in it can end the string.
            "background" if tag == "body" || tag == "table" || is_cell => {
                let address = value.replace(['"', '\\', '\n', '\r', '\u{c}'], "");
                write!(css, "background-image:url(\"{address}\");")
            }
            "text" if tag == "body" => color(&mut css, "color", value),
            "color" if tag == "font" => color(&mut css, "color", value),
            "align" => {
                let value = value.to_ascii_lowercase();
                match (value.as_str(), tag) {
                    ("left" | "right", _) if is_image || tag == "table" => write!(css, "float:{value};"),
                    ("center", "table") => write!(css, "margin-left:auto;margin-right:auto;"),
                    ("top" | "middle" | "bottom", _) if is_image => write!(css, "vertical-align:{value};"),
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
            "nowrap" if is_cell => write!(css, "white-space:nowrap;"),
            _ => Ok(()),
        };
    }
    if css.is_empty() { Vec::new() } else { parse_declarations(&css) }
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values>
fn dimension(value: &str) -> Option<String> {
    let end = value.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(value.len());
    let number: f32 = value[..end].parse().ok()?;
    Some(format!("{number}{}", if value[end..].starts_with('%') { "%" } else { "px" }))
}

fn color(css: &mut String, property: &str, value: &str) -> std::fmt::Result {
    let is_hex = value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit());
    // Nothing in here may end the declaration and start another.
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#') {
        return Ok(());
    }
    write!(css, "{property}:{}{value};", if is_hex { "#" } else { "" })
}
