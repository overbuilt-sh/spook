//! Menus that open over the window.

use super::spaces::badge;
use super::{Theme, escape, icon, icons};
use crate::commands::{Command, Shortcut};
use crate::spaces::Color;
use std::fmt::Write;

/// What stands for a space in a menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub color: Color,
    pub initial: String,
    pub is_chosen: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Entry {
        label: String,
        command: Command,
        is_enabled: bool,
        /// For one of the spaces.
        mark: Option<Mark>,
    },
    Line,
    /// The name of what follows.
    Heading(String),
}

impl Item {
    pub fn new(label: &str, command: Command) -> Self {
        Self::Entry { label: label.to_owned(), command, is_enabled: true, mark: None }
    }

    pub fn enabled(self, is_enabled: bool) -> Self {
        match self {
            Self::Entry { label, command, mark, .. } => Self::Entry { label, command, is_enabled, mark },
            other => other,
        }
    }

    pub fn marked(self, mark: Mark) -> Self {
        match self {
            Self::Entry { label, command, is_enabled, .. } => {
                Self::Entry { label, command, is_enabled, mark: Some(mark) }
            }
            other => other,
        }
    }

    fn can_be_chosen(&self) -> bool {
        matches!(self, Self::Entry { is_enabled: true, .. })
    }
}

pub const WIDTH: f32 = 248.0;
pub const ROW: f32 = 28.0;
const LINE: f32 = 9.0;
const PADDING: f32 = 5.0;

/// A menu, and which of its entries is chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub items: Vec<Item>,
    pub chosen: Option<usize>,
    /// The corner of the window that it should open towards the bottom right of.
    pub at: (f32, f32),
    pub width: f32,
    /// The most room that there is for it.
    pub most: f32,
    /// The button that opened it.
    pub button: Option<&'static str>,
    /// What it is called, for those who cannot see where it opened.
    pub name: &'static str,
    /// Whether the chosen entry has to be brought into view.
    pub is_moved: bool,
}

impl Menu {
    pub fn new(at: (f32, f32), items: Vec<Item>) -> Self {
        let (width, most) = (WIDTH, f32::INFINITY);
        Self { items, chosen: None, at, width, most, button: None, name: "", is_moved: false }
    }

    pub fn height(&self) -> f32 {
        Self::rows(&self.items) + 2.0 * PADDING
    }

    fn rows(items: &[Item]) -> f32 {
        items.iter().map(|item| if *item == Item::Line { LINE } else { ROW }).sum()
    }

    /// Where the chosen entry is, from the top.
    pub fn chosen_place(&self) -> Option<[f32; 2]> {
        let top = PADDING + Self::rows(&self.items[..self.chosen?]);
        Some([top, top + ROW])
    }

    /// Goes to the next entry that can be chosen, or to the one before.
    pub fn step(&mut self, by: isize) {
        let count = self.items.len() as isize;
        let from = self.chosen.map_or(if by > 0 { -1 } else { count }, |at| at as isize);
        self.chosen = (1..=count)
            .map(|step| (from + by * step).rem_euclid(count) as usize)
            .find(|at| self.items[*at].can_be_chosen())
            .or(self.chosen);
        self.is_moved = true;
    }

    pub fn command(&self, index: usize) -> Option<Command> {
        match self.items.get(index)? {
            Item::Entry { command, is_enabled: true, .. } => Some(command.clone()),
            _ => None,
        }
    }

    /// The first entry that starts with a letter, after the chosen one.
    pub fn find(&mut self, letter: char) {
        let starts = |item: &Item| match item {
            Item::Entry { label, is_enabled: true, .. } => {
                label.chars().next().is_some_and(|c| c.to_lowercase().eq(letter.to_lowercase()))
            }
            _ => false,
        };
        let count = self.items.len();
        let from = self.chosen.map_or(0, |at| at + 1);
        let found = (0..count).map(|step| (from + step) % count).find(|at| starts(&self.items[*at]));
        self.chosen = found.or(self.chosen);
        self.is_moved = true;
    }

    pub fn html(&self, theme: Theme) -> String {
        const STYLE: &str = "\
            body{background:var(--pane)}\
            .menu{padding:5px}\
            .item{height:28px;box-sizing:border-box;padding:0 10px;border-radius:7px;gap:24px}\
            .chosen{background:var(--accent);color:var(--on-accent)}\
            .chosen .keys{color:var(--on-accent)}\
            .off{color:var(--off)}\
            .keys{color:var(--dim);flex:none}\
            .off .keys{color:var(--off)}\
            .label{flex:1}\
            .marked{gap:9px;padding-left:8px}\
            .check{width:16px;flex:none;color:var(--accent)}\
            .chosen .check{color:var(--on-accent)}\
            .name{color:var(--dim);font-size:12px;font-weight:600}\
            .between{height:1px;margin:4px 10px;background:var(--line)}";
        let mut html = theme.head(STYLE);
        let _ = write!(html, "<div class=menu id=items role=menu aria-label='{}'>", self.name);
        for (index, item) in self.items.iter().enumerate() {
            let (label, command, is_enabled, mark) = match item {
                Item::Entry { label, command, is_enabled, mark } => (label, command, is_enabled, mark),
                Item::Line => {
                    html += "<div class=between role=separator></div>";
                    continue;
                }
                Item::Heading(name) => {
                    let _ = write!(
                        html,
                        "<div class='row item name'><div class=cut>{}</div></div>",
                        escape(name)
                    );
                    continue;
                }
            };
            let class = match () {
                () if !is_enabled => " off",
                () if self.chosen == Some(index) => " chosen",
                () => "",
            };
            if let Some(Mark { color, initial, is_chosen, detail }) = mark {
                let check = if *is_chosen { icon(icons::CHECK) } else { String::new() };
                let _ = write!(
                    html,
                    "<div class='row item marked{class}' id=item-{index} role=menuitemradio \
                     aria-checked={is_chosen} aria-label='{0}, {detail}'>{1}<div class='label cut'>{0}</div>\
                     <div class=keys>{detail}</div><div class=check aria-hidden=true>{check}</div></div>",
                    escape(label),
                    badge(*color, initial),
                );
                continue;
            }
            let keys = Shortcut::of(command).map(|shortcut| shortcut.to_string()).unwrap_or_default();
            let _ = write!(
                html,
                "<div class='row item{class}' id=item-{index} role=menuitem aria-disabled={} \
                 aria-keyshortcuts='{}'>\
                 <div class='label cut'>{}</div><div class=keys aria-hidden=true>{}</div></div>",
                !is_enabled,
                escape(&keys),
                escape(label),
                escape(&keys)
            );
        }
        html + "</div>"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_skip_what_cannot_be_chosen() {
        let items = vec![
            Item::new("Back", Command::Back).enabled(false),
            Item::new("Reload", Command::Reload),
            Item::Line,
            Item::new("Close", Command::CloseTab(None)),
        ];
        let mut menu = Menu::new((0.0, 0.0), items);
        menu.step(1);
        assert_eq!(menu.chosen, Some(1));
        menu.step(1);
        assert_eq!(menu.chosen, Some(3));
        menu.step(1);
        assert_eq!(menu.chosen, Some(1));
        menu.step(-1);
        assert_eq!(menu.command(menu.chosen.unwrap()), Some(Command::CloseTab(None)));
        assert_eq!(menu.command(0), None);
        menu.find('R');
        assert_eq!(menu.chosen, Some(1));
    }
}
