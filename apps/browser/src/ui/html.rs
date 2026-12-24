//! Writing HTML for the interface, with what its controls do.

use super::escape;
use crate::browser::Field;
use crate::commands::Command;
use std::fmt::Write;

/// The space on each side of the text in a field.
pub const FIELD_PADDING: f32 = 10.0;

/// A text that is being typed, in the parts that look different. The caret and
/// how far the text is moved to the left are in logical pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Typed {
    pub before: String,
    pub selected: String,
    pub after: String,
    pub caret: f32,
    pub scroll: f32,
    /// Where text starts that an input method still changes, and how wide it is.
    pub composing: Option<(f32, f32)>,
}

impl Typed {
    /// Goes into an element that is as wide as the text has room.
    pub fn write(&self, html: &mut String, hint: &str) {
        if self.before.is_empty() && self.selected.is_empty() && self.after.is_empty() {
            let _ = write!(
                html,
                "<div class=text><div class='line hint' aria-hidden=true style='left:3px'>{hint}</div>\
                 <div class=caret style='left:0'></div></div>"
            );
            return;
        }
        let before = escape(&self.before);
        let _ = write!(html, "<div class=text><div class=line style='left:{}px'>{before}", -self.scroll);
        if !self.selected.is_empty() {
            let _ = write!(html, "<span class=mark>{}</span>", escape(&self.selected));
        }
        *html += &escape(&self.after);
        *html += "</div>";
        if let Some((left, width)) = self.composing {
            let left = left - self.scroll;
            let _ = write!(html, "<div class=composing style='left:{left}px;width:{width}px'></div>");
        }
        if self.selected.is_empty() {
            let _ = write!(html, "<div class=caret style='left:{}px'></div>", self.caret - self.scroll);
        }
        *html += "</div>";
    }
}

/// A part of the interface that is being written.
#[derive(Debug, Default)]
pub struct Html {
    pub text: String,
    /// What the controls do, whose ids are `do-` and their place here.
    pub actions: Vec<Command>,
    /// The control that is pressed.
    pub down: Option<Command>,
    pub typing: Option<(Field, Typed)>,
}

impl Html {
    pub fn add(&mut self, html: &str) -> &mut Self {
        self.text += html;
        self
    }

    /// Text from anywhere.
    pub fn say(&mut self, text: &str) -> &mut Self {
        self.text += &escape(text);
        self
    }

    /// Starts an element that does something when it is clicked. `class` and
    /// `more` are for its tag. It is a button, unless `more` has another role.
    pub fn start(&mut self, class: &str, more: &str, command: Command) -> &mut Self {
        let down = if self.down.as_ref() == Some(&command) { " down" } else { "" };
        let role = if more.contains("role=") { "" } else { "role=button " };
        let _ = write!(self.text, "<div class='{class}{down}' id=do-{} {role}{more}>", self.actions.len());
        self.actions.push(command);
        self
    }

    pub fn end(&mut self) -> &mut Self {
        self.add("</div>")
    }

    /// `class` can be `main`, for the one that Enter presses.
    pub fn button(&mut self, label: &str, class: &str, command: Command) -> &mut Self {
        self.start(&format!("button {class}"), "", command).say(label).end()
    }

    /// `label` is the name of the button, for those who cannot see the icon.
    pub fn icon(&mut self, lines: &str, label: &str, command: Command) -> &mut Self {
        self.start("icon", &format!("aria-label='{}'", escape(label)), command).add(&super::icon(lines)).end()
    }

    /// A field for text, which shows `value` until someone types.
    pub fn field(&mut self, field: Field, value: &str, hint: &str) -> &mut Self {
        self.field_with(field, value, hint, "")
    }

    /// The same with something at its end.
    pub fn field_with(&mut self, field: Field, value: &str, hint: &str, end: &str) -> &mut Self {
        let typed = self.typing.take_if(|(typing, _)| *typing == field);
        let focused = if typed.is_some() { " focused" } else { "" };
        let _ = write!(
            self.text,
            "<div class='input{focused}' id={} role=textbox tabindex=0 aria-readonly=false aria-label='{hint}'>",
            field.id()
        );
        match typed {
            Some((_, typed)) => typed.write(&mut self.text, hint),
            None if value.is_empty() => {
                let _ = write!(
                    self.text,
                    "<div class=text><div class='line hint' aria-hidden=true>{hint}</div></div>"
                );
            }
            None => {
                let value = escape(value);
                let _ = write!(self.text, "<div class=text><div class='line cut'>{value}</div></div>");
            }
        }
        self.add(end).end()
    }
}
