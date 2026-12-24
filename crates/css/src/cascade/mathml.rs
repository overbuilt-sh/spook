//! What is special about the styles of MathML elements:
//! <https://w3c.github.io/mathml-core/#css-styling>

use super::ComputedStyle;
use crate::syntax::{Cursor, tokenize};
use crate::values::{Declaration, Display, parse_property};
use spook_dom::{Element, Namespace};

/// The declarations that attributes stand for.
pub fn attributes(element: &Element) -> Vec<Declaration> {
    let mut out = Vec::new();
    let tag = element.name.as_str();
    for attribute in &element.attributes {
        let value = attribute.value.trim_ascii();
        let is = |word: &str| value.eq_ignore_ascii_case(word);
        let (property, value) = match attribute.name.as_str() {
            "dir" if is("ltr") || is("rtl") => ("direction", value),
            "mathcolor" => ("color", value),
            "mathbackground" => ("background-color", value),
            "mathsize" => ("font-size", value),
            "displaystyle" if is("true") => ("math-style", "normal"),
            "displaystyle" if is("false") => ("math-style", "compact"),
            "mathvariant" if tag == "mi" && is("normal") => ("text-transform", "none"),
            "width" if matches!(tag, "mspace" | "mpadded") && is_length(value) => ("width", value),
            "scriptlevel" => {
                let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let is_relative = digits.len() < value.len();
                let depth = if is_relative { format!("add({value})") } else { value.to_owned() };
                declare("math-depth", &depth, &mut out);
                continue;
            }
            _ => continue,
        };
        // Only sizes that are lengths, as keywords are for style sheets.
        if property != "font-size" || value.starts_with(|c: char| !c.is_ascii_alphabetic()) {
            declare(property, value, &mut out);
        }
    }
    if tag == "mspace" {
        let part = |name| element.attr(name).map(str::trim_ascii).filter(|value| is_length(value));
        match (part("height"), part("depth")) {
            (Some(height), Some(depth)) => {
                declare("height", &format!("calc({height} + {depth})"), &mut out);
            }
            (Some(one), None) | (None, Some(one)) => declare("height", one, &mut out),
            _ => {}
        }
    }
    out
}

/// Whether this is a length without percentages.
fn is_length(value: &str) -> bool {
    !value.contains(['%', '(']) && value.starts_with(|c: char| !c.is_ascii_alphabetic())
}

fn declare(property: &str, value: &str, out: &mut Vec<Declaration>) {
    // Properties that apply everywhere would do so here too.
    if crate::values::wide_keyword(Cursor::new(&tokenize(value))).is_none() {
        parse_property(property, Cursor::new(&tokenize(value)), false, out);
    }
}

/// Some elements always are what they are, and nothing else is a formula.
pub(super) fn settle(style: &mut ComputedStyle, element: &Element) {
    let is_block = style.display == Display::Math;
    let is_math = is_block || style.display == Display::InlineMath;
    if element.namespace != Namespace::MathMl {
        if is_math {
            style.display = if is_block { Display::Block } else { Display::Inline };
        }
        return;
    }
    if style.display == Display::Contents {
        style.display = Display::None;
    }
    if is_math {
        style.display = match element.name.as_str() {
            "mtable" if is_block => Display::Table,
            "mtable" => Display::InlineTable,
            "mtr" => Display::Row,
            "mtd" => Display::Cell,
            _ => return,
        };
    }
}
