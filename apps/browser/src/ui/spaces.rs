//! How spaces look, and the panel that changes that.

use super::{Html, Theme, escape};
use crate::browser::{Field, Naming};
use crate::commands::Command;
use crate::spaces::Color;

/// White letters can be read on all of these.
fn background(color: Color) -> &'static str {
    match color {
        Color::Blue => "#2f6fdb",
        Color::Purple => "#7a55d8",
        Color::Pink => "#c43d80",
        Color::Red => "#cb4238",
        Color::Orange => "#b85c14",
        Color::Yellow => "#8c6d0f",
        Color::Green => "#2c7f54",
        Color::Gray => "#686873",
    }
}

/// What stands for a space with this name: a letter, or a symbol that the user
/// put at the start.
pub fn initial(name: &str) -> String {
    let is_shown = |c: &char| c.is_alphanumeric() || !c.is_ascii();
    name.chars().find(is_shown).map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

pub fn badge(color: Color, initial: &str) -> String {
    let (color, initial) = (background(color), escape(initial));
    format!("<div class=badge aria-hidden=true style='background:{color}'>{initial}</div>")
}

pub fn count(tabs: usize) -> String {
    if tabs == 1 { "1 tab".to_owned() } else { format!("{tabs} tabs") }
}

/// The name and the color of a space, for a new one or one that is there.
pub fn naming(out: &mut Html, theme: Theme, naming: &Naming, can_delete: bool) {
    const STYLE: &str = "\
        body{background:var(--pane)}\
        .edit{padding:14px 16px 16px}\
        h1{font-size:13px;line-height:18px;font-weight:650;margin:0 0 4px}\
        p{margin:0 0 10px;color:var(--dim);font-size:12px;line-height:16px;white-space:normal}\
        .colors{margin:12px -3px 16px;gap:4px}\
        .color{width:28px;height:28px;box-sizing:border-box;border:2px solid transparent;border-radius:14px;\
               display:flex;align-items:center;justify-content:center}\
        .color:hover{border-color:var(--line)}\
        .color.on{border-color:var(--accent)}\
        .dot{width:20px;height:20px;border-radius:10px}\
        .end{gap:8px}\
        .room{flex:1}\
        .button.quiet{border-color:var(--pane);color:var(--bad);padding:0 8px;margin-left:-8px}\
        .button.quiet:hover{border-color:var(--field)}";
    let is_new = naming.id.is_none();
    out.add(&theme.head(STYLE)).add("<div class=edit role=dialog aria-labelledby=title><h1 id=title>");
    out.add(if is_new { "New space" } else { "Edit space" }).add("</h1>");
    if is_new {
        out.add("<p>It has its own tabs, logins, history and bookmarks.</p>");
    }
    out.field(Field::SpaceName, &naming.name, "Name");
    out.add("<div class='row colors' role=radiogroup aria-label=Color>");
    for color in Color::ALL {
        let is_chosen = color == naming.color;
        let class = if is_chosen { "color on" } else { "color" };
        let more = format!("role=radio aria-checked={is_chosen} aria-label={}", color.name());
        out.start(class, &more, Command::SpaceColor(color));
        out.add(&format!("<div class=dot style='background:{}'></div>", background(color))).end();
    }
    out.end().add("<div class='row end'>");
    if can_delete {
        out.button("Delete…", "quiet", Command::AskToDeleteSpace);
    }
    out.add("<div class=room></div>").button("Cancel", "", Command::Done);
    out.button(if is_new { "Create" } else { "Done" }, "main", Command::KeepSpace).end().end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_symbols_stand_for_spaces() {
        assert_eq!(["work", "“home”", "🏠 Home", "--"].map(initial), ["W", "“", "🏠", ""]);
        assert!(!badge(Color::Red, "<").contains("><<"));
    }
}
