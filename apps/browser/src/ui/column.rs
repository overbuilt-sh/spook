//! The column at the side of the window that holds the tabs, for those who chose
//! that instead of the strip.

use super::strip::{Look, Places, STYLE, TAB_HEIGHT, write_tab};
use super::{Button, LOGO, escape, icon, icons};
use crate::platform::title_bar::TitleBar;
use crate::spaces;
use crate::tabs::Tabs;
use std::fmt::Write;

/// Space around the tabs.
pub const MARGIN: f32 = 8.0;
pub const USUAL: f32 = 232.0;
const NARROWEST: f32 = 176.0;
const WIDEST: f32 = 420.0;
/// Someone who drags the edge further than here wants icons only.
const GIVE_UP: f32 = 128.0;
/// Around the icons. The system's buttons may need more.
const ICONS: f32 = 56.0;
/// Narrower windows only have room for the icons.
const ROOMY: f32 = 620.0;
/// From one tab to the next.
const PITCH: f32 = TAB_HEIGHT + 2.0;
/// Between pinned tabs and others.
const GAP: f32 = 9.0;
const SPACE: f32 = 34.0;

/// The column in a window, which goes from the top to the bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    /// Where the page's part of the window starts.
    pub width: f32,
    height: f32,
    /// Whether it only has icons.
    pub is_small: bool,
    bar: TitleBar,
}

/// The width that someone wants who drags the edge to a place, or `None` for
/// icons only.
pub fn width_at(x: f32) -> Option<f32> {
    (x >= GIVE_UP).then(|| x.clamp(NARROWEST, WIDEST).round())
}

impl Column {
    pub fn new(wanted: f32, is_small: bool, (width, height): (f32, f32), bar: TitleBar) -> Self {
        let is_small = is_small || width < ROOMY;
        let icons = if has_buttons(bar) { (bar.inset - 6.0).max(ICONS) } else { ICONS };
        let wide = wanted.clamp(NARROWEST, WIDEST).min(width / 2.0).round();
        Self { width: if is_small { icons } else { wide }, height, is_small, bar }
    }

    /// Whether a point is at the edge, which can be dragged.
    pub fn is_edge(&self, x: f32) -> bool {
        x >= self.width - MARGIN && x < self.width + 1.0
    }

    /// Where the button is that makes it small.
    fn button(&self) -> [f32; 2] {
        match self.is_small {
            false => [self.width - MARGIN - 30.0, ((self.bar.height - 28.0) / 2.0).round()],
            true => {
                let top = if has_buttons(self.bar) { self.bar.height } else { MARGIN };
                [((self.width - 30.0) / 2.0).round(), top]
            }
        }
    }

    /// Where the space is, and how wide.
    fn space(&self) -> [f32; 3] {
        let width = self.width - 2.0 * MARGIN;
        match (self.is_small, has_buttons(self.bar)) {
            (true, _) => [MARGIN, self.button()[1] + 32.0, width],
            (_, true) => [MARGIN, self.bar.height - 2.0, width],
            // It fits next to the button.
            _ => [MARGIN, ((self.bar.height - SPACE) / 2.0).round(), width - 34.0],
        }
    }

    /// Where what belongs to the space opens.
    pub fn below_space(&self) -> (f32, f32) {
        let [x, y, _] = self.space();
        (x, y + SPACE + 3.0)
    }

    /// Where the tabs are, from the top to the bottom.
    pub fn places(&self, tabs: &Tabs) -> Places {
        let left = self.space()[1] + SPACE + 6.0;
        let room = (self.height - left - PITCH - MARGIN).max(PITCH);
        let pinned = tabs.pinned();
        let gap = |index: usize| if pinned > 0 && index >= pinned { GAP } else { 0.0 };
        let place = |index: usize| (index as f32 * PITCH + gap(index), TAB_HEIGHT);
        let width = tabs.len() as f32 * PITCH + gap(tabs.len() - 1) - 2.0;
        Places { tabs: (0..tabs.len()).map(place).collect(), left, room, width }
    }
}

/// Whether the system has buttons of the window there.
fn has_buttons(bar: TitleBar) -> bool {
    bar.inset > 40.0
}

const OWN: &str = "\
    .bar .icon{position:absolute}\
    .space{position:absolute;margin:0;box-sizing:border-box;padding:0 9px}\
    .space .label{max-width:none;flex:1;min-width:0}\
    .space>svg{margin-left:auto}\
    .small .space{padding:0;justify-content:center}\
    .small .icon{border-radius:10px}\
    .tabs{position:absolute;overflow:hidden}\
    .tab,.new{border-radius:10px}\
    .tab .close{border-radius:7px}\
    .pin{flex:none;margin-left:6px;color:var(--dim)}\
    .pin svg{width:12px;height:12px}\
    .rest{position:absolute;left:10px;right:10px;height:1px;background:var(--line)}\
    .new{position:absolute;right:auto;height:32px;box-sizing:border-box;padding:0 12px;color:var(--dim)}\
    .new:hover{background:var(--hover);color:var(--text)}\
    .new.down{background:var(--down);color:var(--text)}\
    .new svg{width:16px;height:16px;flex:none}\
    .new div{margin-left:8px}\
    .small .new{padding:0;justify-content:center}";

pub fn html(look: &Look, column: &Column) -> String {
    let Look { theme, tabs, places, scroll, .. } = look;
    let is_small = column.is_small;
    let mut html = theme.head(&format!("{STYLE}{OWN}"));
    html += &super::spaces::strip(*theme, look.tint);
    let class = if is_small { "bar small" } else { "bar" };
    let _ = write!(html, "<div class='{class}' style='width:{}px;height:{}px'>", look.width, column.height);

    let count = super::spaces::count(tabs.len());
    let label = |name: &str| match is_small {
        true => String::new(),
        false => {
            format!("<div class=label><div class='name cut'>{}</div><div>{count}</div></div>", escape(name))
        }
    };
    let [x, y, wide] = column.space();
    let place = format!("style='left:{x}px;top:{y}px;width:{wide}px'");
    match look.space {
        None => {
            let _ = write!(html, "<div class='row brand space' {place}>{LOGO}{}</div>", label("Private"));
        }
        Some(spaces::Look { name, color, .. }) => {
            let is_down = look.down == Some("spaces");
            let _ = write!(
                html,
                "<div class='row space{}' id=spaces role=button aria-haspopup=menu aria-expanded={is_down} \
                 aria-label='Space: {}, {count}' {place}>{}{}{}</div>",
                if is_down { " down" } else { "" },
                escape(name),
                super::spaces::badge(*color, &super::spaces::initial(name)),
                label(name),
                if is_small { String::new() } else { icon(icons::DOWN) },
            );
        }
    }

    let width = column.width - 2.0 * MARGIN;
    let room = places.room.min(places.width);
    let _ = write!(
        html,
        "<div class=tabs role=tablist aria-label=Tabs aria-orientation=vertical \
         style='left:{MARGIN}px;top:{}px;width:{width}px;height:{room}px'>",
        places.left
    );
    let mut front = None;
    for (index, tab) in tabs.iter().enumerate() {
        let (y, high) = places.tabs[index];
        if index > 0 && index == tabs.pinned() {
            let _ = write!(html, "<div class=rest style='top:{}px'></div>", y - scroll - 6.0);
        }
        if let Some((_, y)) = look.dragged.filter(|(id, _)| *id == tab.id) {
            // It is above the others.
            front = Some((tab, y - scroll));
        } else if y - scroll + high > 0.0 && y - scroll < room {
            write_tab(&mut html, look, tab, [0.0, y - scroll, width]);
        }
    }
    if let Some((tab, y)) = front {
        write_tab(&mut html, look, tab, [0.0, y, width]);
    }
    let _ = write!(
        html,
        "</div><div class='row new{}' id=new-tab role=button aria-label='New tab' \
         style='left:{MARGIN}px;top:{}px;width:{width}px'>{}{}</div>",
        if look.down == Some("new-tab") { " down" } else { "" },
        places.left + room + 2.0,
        icon(icons::PLUS),
        if is_small { "" } else { "<div>New Tab</div>" },
    );
    let [x, y] = column.button();
    let label = if is_small { "Show names of tabs" } else { "Only show icons of tabs" };
    let is_down = look.down == Some("column");
    let _ = write!(html, "<div style='position:absolute;left:{x}px;top:{y}px'>");
    Button { id: "column", icon: icons::COLUMN, label, is_enabled: true, is_down }.write(&mut html);
    html + "</div></div>"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::Tab;

    const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };

    fn tabs(count: u64) -> Tabs {
        let mut tabs = Tabs::default();
        (1..=count).for_each(|id| tabs.add(Tab::new(id, None)));
        tabs
    }

    #[test]
    fn columns_are_as_wide_as_the_window_allows() {
        let width = |wanted, is_small, window, bar| {
            let column = Column::new(wanted, is_small, (window, 600.0), bar);
            (column.width, column.is_small)
        };
        assert_eq!(width(USUAL, false, 1100.0, BAR), (USUAL, false));
        assert_eq!(width(9000.0, false, 1100.0, BAR), (WIDEST, false));
        assert_eq!(width(9000.0, false, 700.0, BAR), (350.0, false));
        assert_eq!(width(USUAL, false, 400.0, BAR), (84.0, true));
        assert_eq!(width(USUAL, true, 1100.0, TitleBar::default()), (ICONS, true));
        assert_eq!((width_at(20.0), width_at(150.0), width_at(300.4)), (None, Some(NARROWEST), Some(300.0)));
    }

    #[test]
    fn tabs_are_below_each_other() {
        let column = Column::new(USUAL, false, (1100.0, 600.0), BAR);
        let mut few = tabs(3);
        few.set_pinned(1, true);
        let places = column.places(&few);
        assert_eq!(places.tabs, [(0.0, 32.0), (43.0, 32.0), (77.0, 32.0)]);
        assert_eq!(places.width, 109.0);
        let many = column.places(&tabs(60));
        assert!(many.width > many.room && many.left + many.room < 600.0 - TAB_HEIGHT);
        assert_eq!(many.reveal(59, 0.0), many.width - many.room);
    }
}
