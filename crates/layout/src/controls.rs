//! What form controls show: <https://html.spec.whatwg.org/multipage/rendering.html#form-controls>

use spook_css::{Appearance, ComputedStyle, Display};
use spook_dom::forms::Sign;
use spook_dom::{Document, NodeId};

/// Keeps the height of a line that has nothing on it.
pub const EMPTY: char = '\u{200b}';
const BULLET: char = '•';

/// The text inside of a control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlText {
    pub text: String,
    /// Whether this only says what should go there.
    pub is_placeholder: bool,
}

/// The width of a text control without any style, in letters.
pub fn columns(document: &Document, node: NodeId) -> Option<u32> {
    let element = document.element(node).filter(|element| element.is_text_control())?;
    let name = if element.is_html("textarea") { "cols" } else { "size" };
    let given = element.attr(name).and_then(|count| count.trim().parse().ok());
    Some(given.filter(|count| *count > 0).unwrap_or(20))
}

/// The text that a control shows, or `None` for what is no control or draws
/// its children.
pub fn control_text(document: &Document, node: NodeId) -> Option<ControlText> {
    let element = document.element(node)?;
    let plain = |text: String| Some(ControlText { text, is_placeholder: false });
    if element.is_html("select") {
        let is_list = element.attr("multiple").is_some()
            || element.attr("size").and_then(|size| size.trim().parse::<u32>().ok()).is_some_and(|n| n > 1);
        if is_list {
            return None;
        }
        let option = document.selected_options(node).first().copied();
        let label = option.map(|option| {
            let label = document.element(option).and_then(|e| e.attr("label")).filter(|l| !l.is_empty());
            let text = label.map_or_else(|| document.text_content(option), str::to_owned);
            text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
        });
        return plain(label.filter(|label| !label.is_empty()).unwrap_or(EMPTY.into()));
    }
    if element.is_text_control() {
        let mut text = document.control_value(node);
        if text.is_empty() {
            let placeholder = element.attr("placeholder").filter(|text| !text.is_empty());
            let text = placeholder.map_or_else(|| EMPTY.into(), str::to_owned);
            return Some(ControlText { text, is_placeholder: true });
        }
        if element.name == "textarea" {
            text = text.replace("\r\n", "\n");
            text.push(EMPTY);
        } else {
            text.retain(|c| !matches!(c, '\n' | '\r'));
            if element.input_type() == "password" {
                text = text.chars().map(|_| BULLET).collect();
            }
        }
        return plain(text);
    }
    if let Some((text, _)) = document.dated_text(node) {
        return plain(text);
    }
    // What is in these is for browsers that do not know them.
    if element.is_html("progress") || element.is_html("meter") {
        return plain(String::new());
    }
    if !element.is_html("input") {
        return None;
    }
    let value = || element.attr("value").map(str::to_owned);
    plain(match element.input_type() {
        "submit" => value().unwrap_or_else(|| "Submit".into()),
        "reset" => value().unwrap_or_else(|| "Reset".into()),
        "button" => value().unwrap_or_default(),
        "file" => {
            let files = element.extra.as_ref().map_or(&[] as &[String], |extra| &extra.files);
            match files {
                [] => "No file chosen".into(),
                [name] => name.clone(),
                files => format!("{} files", files.len()),
            }
        }
        _ => String::new(),
    })
}

/// What a text control has at its end for the mouse, unless the page wants none
/// or the user cannot change the text.
pub fn end_sign(document: &Document, node: NodeId, style: &ComputedStyle) -> Option<Sign> {
    let element = document.element(node).filter(|e| e.is_html("input"))?;
    let sign = match element.input_type() {
        "number" if style.appearance != Appearance::TextField && style.appearance.is_native() => Sign::Arrows,
        "search" if !document.control_value(node).is_empty() => Sign::Clear,
        _ => return None,
    };
    let part = style.parts.as_ref().and_then(|parts| match sign {
        Sign::Arrows => parts.arrows.as_ref(),
        Sign::Clear => parts.cancel.as_ref(),
    });
    let is_shown =
        part.is_none_or(|part| part.appearance.is_native() && part.display != Display::None && part.visible);
    let is_fixed = element.attr("readonly").is_some() || document.is_disabled(node);
    (is_shown && !is_fixed && !style.writing.is_vertical()).then_some(sign)
}

/// The room that this takes from the text.
pub fn end_room(document: &Document, node: NodeId, style: &ComputedStyle) -> f32 {
    end_sign(document, node, style).map_or(0.0, |_| Sign::ROOM * style.scale)
}

/// What the button of a control for files says.
pub fn file_button(document: &Document, node: NodeId) -> Option<&'static str> {
    let element = document.element(node).filter(|e| e.is_html("input") && e.input_type() == "file")?;
    Some(if element.attr("multiple").is_some() { "Choose Files" } else { "Choose File" })
}

/// Where a place in a control's value is in the text it shows, in bytes.
pub fn shown_offset(document: &Document, node: NodeId, value: &str, offset: usize) -> usize {
    let is_hidden =
        document.element(node).is_some_and(|e| e.input_type() == "password" && e.is_html("input"));
    if is_hidden { value[..offset].chars().count() * BULLET.len_utf8() } else { offset }
}

/// The other way around.
pub fn value_offset(document: &Document, node: NodeId, value: &str, offset: usize) -> usize {
    let is_hidden =
        document.element(node).is_some_and(|e| e.input_type() == "password" && e.is_html("input"));
    if !is_hidden {
        return offset.min(value.len());
    }
    value.char_indices().nth(offset / BULLET.len_utf8()).map_or(value.len(), |(at, _)| at)
}
