//! What form controls show: <https://html.spec.whatwg.org/multipage/rendering.html#form-controls>

use spook_dom::{Document, Element, NodeId};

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
        if element.is_list_box() {
            return None;
        }
        let option = document.selected_options(node).first().copied();
        let label = option.map(|option| {
            let text = document.option_label(option);
            text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
        });
        return plain(label.filter(|label| !label.is_empty()).unwrap_or(EMPTY.into()));
    }
    if element.is_text_control() {
        if let Some(date) = spook_dom::forms::date::DateEdit::get(element) {
            return plain(date.shown());
        }
        let mut text = document.control_value(node);
        if text.is_empty() {
            text = element.attr("placeholder").unwrap_or_default().to_owned();
            if text.contains('\r') && element.name == "textarea" {
                text = text.replace("\r\n", "\n").replace('\r', "\n");
            } else if element.name != "textarea" {
                text.retain(|c| !matches!(c, '\n' | '\r'));
            }
            if text.is_empty() {
                text.push(EMPTY);
            }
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
    if !element.is_html("input") {
        return None;
    }
    let value = || element.attr("value").map(str::to_owned);
    plain(match element.input_type() {
        "submit" => value().unwrap_or_else(|| "Submit".into()),
        "reset" => value().unwrap_or_else(|| "Reset".into()),
        "button" => value().unwrap_or_default(),
        "file" => files_text(element),
        _ => String::new(),
    })
}

/// What the button of a field for files says.
pub const FILE_BUTTON: &str = "Choose File";

/// What such a field says beside its button.
fn files_text(element: &Element) -> String {
    let files = element.extra.as_ref().map_or(&[] as &[String], |extra| &extra.files);
    match files {
        [] => "No file chosen".into(),
        [name] => name.clone(),
        files => format!("{} files", files.len()),
    }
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
