//! How spaces look, and the panel that changes that.

use super::{Html, Theme, escape};
use crate::browser::{Field, Naming};
use crate::commands::Command;
use crate::spaces::Color;

/// White letters can be read on all of these.
fn background(color: Color) -> [u8; 3] {
    match color {
        Color::Blue => [0x2f, 0x6f, 0xdb],
        Color::Purple => [0x7a, 0x55, 0xd8],
        Color::Pink => [0xc4, 0x3d, 0x80],
        Color::Red => [0xcb, 0x42, 0x38],
        Color::Orange => [0xb8, 0x5c, 0x14],
        Color::Yellow => [0x8c, 0x6d, 0x0f],
        Color::Green => [0x2c, 0x7f, 0x54],
        Color::Gray => [0x68, 0x68, 0x73],
    }
}

fn css([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

/// A color of what is around the page, with a little of that of the space.
fn tinted(theme: Theme, base: [u8; 3], tint: Option<Color>) -> [u8; 3] {
    let Some(color) = tint.map(background) else { return base };
    let percent = if theme.is_dark() { 14 } else { 8 };
    std::array::from_fn(|at| {
        ((u32::from(base[at]) * (100 - percent) + u32::from(color[at]) * percent + 50) / 100) as u8
    })
}

/// What is around the page.
pub fn chrome(theme: Theme, tint: Option<Color>) -> [u8; 3] {
    tinted(theme, theme.chrome(), tint)
}

/// The strip's colors in a space, as CSS. Small letters are a bit stronger, so
/// that they can be read as well as without it.
pub fn strip(theme: Theme, tint: Option<Color>) -> String {
    if tint.is_none() {
        return String::new();
    }
    let [track, hover, down] = if theme.is_dark() {
        [[0x26, 0x26, 0x2b], [0x34, 0x34, 0x3a], [0x41, 0x41, 0x49]]
    } else {
        [[0xee, 0xee, 0xf1], [0xe9, 0xe9, 0xed], [0xde, 0xde, 0xe3]]
    };
    let dim = match theme {
        Theme::Light => "#5c5c63",
        Theme::Dark => "#a6a6af",
        Theme::SharpLight => "#3f3f45",
        Theme::SharpDark => "#d2d2d9",
    };
    let [track, hover, down] = [track, hover, down].map(|base| css(tinted(theme, base, tint)));
    let chrome = css(chrome(theme, tint));
    format!(
        "<style>:root{{--chrome:{chrome};--track:{track};--hover:{hover};--down:{down};--dim:{dim}}}</style>"
    )
}

/// What stands for a space with this name: a letter, or a symbol that the user
/// put at the start.
pub fn initial(name: &str) -> String {
    let is_shown = |c: &char| c.is_alphanumeric() || !c.is_ascii();
    name.chars().find(is_shown).map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

pub fn badge(color: Color, initial: &str) -> String {
    let (color, initial) = (css(background(color)), escape(initial));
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
        out.add(&format!("<div class=dot style='background:{}'></div>", css(background(color)))).end();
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

    /// <https://www.w3.org/TR/WCAG22/#dfn-contrast-ratio>
    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let light = |color: [u8; 3]| {
            let [red, green, blue] = color.map(|value| {
                let value = f64::from(value) / 255.0;
                if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
            });
            0.2126 * red + 0.7152 * green + 0.0722 * blue + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn letters_can_be_read_in_all_colors() {
        for theme in [Theme::Light, Theme::Dark, Theme::SharpLight, Theme::SharpDark] {
            let least = if theme == theme.sharp() { 7.0 } else { 4.5 };
            assert_eq!((chrome(theme, None), strip(theme, None)), (theme.chrome(), String::new()));
            for color in Color::ALL {
                let style = strip(theme, Some(color));
                let value = |name: &str| -> [u8; 3] {
                    let start = style.find(&format!("--{name}:#")).unwrap() + name.len() + 4;
                    std::array::from_fn(|at| {
                        u8::from_str_radix(&style[start + 2 * at..start + 2 * at + 2], 16).unwrap()
                    })
                };
                assert_eq!(value("chrome"), chrome(theme, Some(color)));
                // The number of tabs is on these, and turns up nowhere else.
                for ground in ["chrome", "hover"] {
                    let contrast = contrast(value("dim"), value(ground));
                    assert!(contrast >= least, "{theme:?} {color:?} on {ground}: {contrast:.2}");
                }
            }
        }
    }
}
