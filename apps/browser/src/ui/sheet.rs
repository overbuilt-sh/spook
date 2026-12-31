//! Questions in front of a page, from scripts, servers and the browser.

use super::{Html, Theme, styles};
use crate::browser::Field;
use crate::commands::Command;

/// Longer messages are cut, so that the buttons stay in view.
const MOST: usize = 900;
const MOST_LINES: usize = 12;

#[derive(Default)]
pub struct Look<'a> {
    pub title: String,
    pub text: &'a str,
    /// Something to be careful about.
    pub warning: &'a str,
    /// The fields, with their texts and hints.
    pub fields: Vec<(Field, String, &'static str)>,
    /// What the button for a no says, if there is one.
    pub no: Option<&'a str>,
    pub yes: &'a str,
    /// Whether a yes takes something away for good.
    pub is_final: bool,
    /// Another choice, at the other side.
    pub other: Option<(&'a str, Command)>,
}

pub fn html(out: &mut Html, theme: Theme, look: &Look) {
    out.add(&theme.head(styles::SHEET))
        .add("<div class=sheet role=dialog aria-modal=true aria-labelledby=title><h1 id=title>")
        .say(&look.title)
        .add("</h1>");
    if !look.text.is_empty() {
        out.add("<p>");
        let text = shortened(look.text);
        for (at, line) in text.split('\n').enumerate() {
            // The rest of what cannot be seen is taken out.
            if at > 0 {
                out.add("\n");
            }
            out.say(line);
        }
        out.add("</p>");
    }
    if !look.warning.is_empty() {
        out.add("<p class=warn>").say(look.warning).add("</p>");
    }
    for (field, value, hint) in &look.fields {
        out.field(*field, value, hint);
    }
    out.add("<div class='row end'>");
    if let Some((label, command)) = &look.other {
        out.button(label, "quiet", command.clone());
    }
    out.add("<div class=space></div>");
    if let Some(no) = look.no {
        out.button(no, "", Command::Answer(false));
    }
    let kind = if look.is_final { "main final" } else { "main" };
    out.button(look.yes, kind, Command::Answer(true)).end().end();
}

fn shortened(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let mut short: String = text.split_inclusive('\n').take(MOST_LINES).collect();
    if let Some((at, _)) = short.char_indices().nth(MOST) {
        short.truncate(at);
    }
    let is_cut = short.len() < text.trim_end().len();
    let short = short.trim_end();
    if is_cut { format!("{short}…") } else { short.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_are_cut() {
        assert_eq!(shortened("one\r\ntwo\n"), "one\ntwo");
        assert_eq!(shortened(&"x".repeat(5000)).chars().count(), MOST + 1);
        assert_eq!(shortened(&"line\n".repeat(50)).lines().count(), MOST_LINES);
    }
}
