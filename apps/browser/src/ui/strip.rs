//! The strip along the top of the window that holds the tabs.

use super::column::Column;
use super::{Button, LOGO, Theme, escape, icon, icons, tile};
use crate::pages::TabId;
use crate::platform::title_bar::TitleBar;
use crate::spaces;
use crate::tabs::{Tab, Tabs};
use std::fmt::Write;

const PINNED: f32 = 38.0;
const WIDEST: f32 = 232.0;
/// Tabs do not get narrower than this. Instead, the strip scrolls.
const NARROWEST: f32 = 44.0;
/// The active one always has room for some of its title and the button.
const NARROWEST_ACTIVE: f32 = 104.0;
/// From here on there is room for a button to close it.
const WITH_CLOSE: f32 = 92.0;
const WITH_TITLE: f32 = 60.0;
pub const TAB_HEIGHT: f32 = 32.0;
const BUTTON: f32 = 30.0;

/// Where the tabs are, from the start of the strip's middle. In a column, all of
/// this is from the top to the bottom.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Places {
    /// The place and width of each.
    pub tabs: Vec<(f32, f32)>,
    /// Where the middle starts in the window, and how much of it shows.
    pub left: f32,
    pub room: f32,
    /// How wide all tabs are together.
    pub width: f32,
}

impl Places {
    pub fn new(tabs: &Tabs, width: f32, bar: TitleBar) -> Self {
        let left = bar.inset + if has_label(width) { 140.0 } else { 34.0 };
        let room = (width - left - BUTTON - 18.0).max(NARROWEST);
        let pinned = tabs.pinned() as f32;
        let free = tabs.len() as f32 - pinned;
        let share = ((room - pinned * PINNED) / free.max(1.0)).clamp(NARROWEST, WIDEST);
        // What the active one gets more, the others have less of.
        let extra = if tabs.active().is_pinned { 0.0 } else { (NARROWEST_ACTIVE - share).max(0.0) };
        let other = (share - extra / (free - 1.0).max(1.0)).max(NARROWEST);
        let mut x = 0.0;
        let place = |tab: &Tab| {
            let width = match () {
                () if tab.is_pinned => PINNED,
                () if tab.id == tabs.active().id => share + extra,
                () => other,
            };
            x += width;
            (x - width, width)
        };
        let places: Vec<_> = tabs.iter().map(place).collect();
        Self { tabs: places, left, room, width: x }
    }

    /// How far the tabs are scrolled so that the active one shows, starting
    /// from where they are now.
    pub fn reveal(&self, index: usize, scroll: f32) -> f32 {
        let (x, width) = self.tabs[index];
        let most = (self.width - self.room).max(0.0);
        // A little of its neighbors shows that there are more.
        let margin = if most > 0.0 { 24.0 } else { 0.0 };
        scroll.min(x - margin).max(x + width + margin - self.room).clamp(0.0, most)
    }
}

/// Whether there is room for a name next to what stands for the space.
fn has_label(width: f32) -> bool {
    width >= 760.0
}

pub struct Look<'a> {
    pub theme: Theme,
    pub tabs: &'a Tabs,
    pub places: &'a Places,
    pub width: f32,
    pub bar: TitleBar,
    /// How far the tabs are scrolled.
    pub scroll: f32,
    /// The tab that follows the mouse, and where it is.
    pub dragged: Option<(TabId, f32)>,
    /// The button that is held down.
    pub down: Option<&'a str>,
    /// How far what shows that something loads is turned, in degrees.
    pub turn: u32,
    /// Nothing for private windows.
    pub space: Option<&'a spaces::Look>,
    pub tint: Option<spaces::Color>,
    pub column: Option<Column>,
}

pub const STYLE: &str = "\
    body{background:var(--chrome)}\
    .bar{position:relative;overflow:hidden}\
    .brand{position:absolute;top:0;height:100%}\
    .brand>svg{width:22px;height:22px;flex:none}\
    .space{height:34px;margin:0 0 0 -6px;padding:0 6px;border-radius:10px}\
    .space:hover{background:var(--hover)}\
    .space.down{background:var(--down)}\
    .space .badge{width:22px;height:22px;border-radius:7px;font-size:12px;line-height:22px}\
    .space .label{max-width:72px}\
    .space>svg{width:12px;height:12px;margin-left:5px;color:var(--dim);flex:none}\
    .label{margin-left:9px;font-size:12px;line-height:13px;font-weight:600;color:var(--soft)}\
    .label div{font-size:10.5px;line-height:12px;font-weight:400;color:var(--dim)}\
    .label .name{font-size:12px;line-height:14px;font-weight:600;color:var(--soft)}\
    .track{position:absolute;height:32px;border-radius:16px;background:var(--track);overflow:hidden}\
    .tab{position:absolute;top:0;height:32px;box-sizing:border-box;padding:0 11px;border-radius:16px;\
         border:1px solid transparent;color:var(--soft)}\
    .tab:hover{background:var(--hover);color:var(--text)}\
    .tab.active{background:var(--active);border-color:var(--active-line);color:var(--text)}\
    .tab.pinned,.tab.small{padding:0;justify-content:center}\
    .tab.waiting .tile{opacity:.55}\
    .title{flex:1;margin-left:8px}\
    .spin{color:var(--accent)}\
    .records{width:16px;height:16px;flex:none;color:var(--bad)}\
    .records svg{width:16px;height:16px}\
    .close{width:20px;height:20px;flex:none;margin:0 -5px 0 4px;border-radius:10px;display:flex;\
           align-items:center;justify-content:center;color:var(--dim);visibility:hidden}\
    .close svg{width:13px;height:13px}\
    .tab:hover .close,.active .close{visibility:visible}\
    .close:hover{background:var(--hover);color:var(--text)}\
    .close.down{background:var(--down)}\
    .gap{position:absolute;top:8px;width:1px;height:16px;background:var(--line)}\
    .new{position:absolute;right:12px}";

pub fn html(look: &Look) -> String {
    if let Some(column) = &look.column {
        return super::column::html(look, column);
    }
    let Look { theme, tabs, places, width, bar, scroll, .. } = look;
    let mut html = theme.head(STYLE);
    html += &super::spaces::strip(*theme, look.tint);
    let _ = write!(html, "<div class=bar style='width:{width}px;height:{}px'>", bar.height);
    let _ = write!(html, "<div class='row brand' style='left:{}px'>", bar.inset);
    let count = super::spaces::count(tabs.len());
    let label = |name: &str| match has_label(*width) {
        true => {
            format!("<div class=label><div class='name cut'>{}</div><div>{count}</div></div>", escape(name))
        }
        false => String::new(),
    };
    match look.space {
        None => html += &(LOGO.to_owned() + &label("Private")),
        Some(spaces::Look { name, color, .. }) => {
            let is_down = look.down == Some("spaces");
            let _ = write!(
                html,
                "<div class='row space{}' id=spaces role=button aria-haspopup=menu aria-expanded={is_down} \
                 aria-label='Space: {}, {count}'>{}{}{}</div>",
                if is_down { " down" } else { "" },
                escape(name),
                super::spaces::badge(*color, &super::spaces::initial(name)),
                label(name),
                if has_label(*width) { icon(icons::DOWN) } else { String::new() },
            );
        }
    }
    let top = ((bar.height - TAB_HEIGHT) / 2.0).round();
    let room = places.room.min(places.width);
    let _ = write!(
        html,
        "</div><div class=track role=tablist aria-label=Tabs style='left:{}px;top:{top}px;width:{room}px'>",
        places.left
    );
    let mut front = None;
    for (index, tab) in tabs.iter().enumerate() {
        let (x, wide) = places.tabs[index];
        if let Some((_, x)) = look.dragged.filter(|(id, _)| *id == tab.id) {
            // It is above the others.
            front = Some((tab, x - scroll, wide));
            continue;
        }
        let x = x - scroll;
        if x + wide <= 0.0 || x >= room {
            continue;
        }
        write_tab(&mut html, look, tab, [x, 0.0, wide]);
        // Pinned tabs and the edges of the active one need no line.
        let next = tabs.iter().nth(index + 1);
        let is_plain = |tab: &Tab| !tab.is_pinned && tab.id != tabs.active().id;
        if is_plain(tab) && next.is_some_and(is_plain) {
            let _ = write!(html, "<div class=gap style='left:{}px'></div>", x + wide);
        }
    }
    if let Some((tab, x, wide)) = front {
        write_tab(&mut html, look, tab, [x, 0.0, wide]);
    }
    let _ = write!(html, "</div><div class=new style='top:{}px'>", top + 2.0);
    let (id, label, is_down) = ("new-tab", "New tab", look.down == Some("new-tab"));
    let button = Button { id, icon: icons::PLUS, label, is_enabled: true, is_down };
    button.write(&mut html);
    html + "</div></div>"
}

/// Writes a tab at a place, with a width.
pub fn write_tab(html: &mut String, look: &Look, tab: &Tab, [x, y, width]: [f32; 3]) {
    let is_active = tab.id == look.tabs.active().id;
    // In a column, there also is room for the names of pinned tabs.
    let is_pin = tab.is_pinned && look.column.is_none();
    let is_small = !is_pin && look.column.map_or(width < WITH_TITLE, |column| column.is_small);
    let mut class = "row tab".to_owned();
    for (is_so, name) in
        [(is_active, " active"), (is_pin, " pinned"), (is_small, " small"), (!tab.is_loaded, " waiting")]
    {
        if is_so {
            class += name;
        }
    }
    let id = tab.id;
    let _ = write!(
        html,
        "<div class='{class}' id=tab-{id} role=tab aria-label='{}' aria-selected={is_active} \
         style='left:{x}px;top:{y}px;width:{width}px'>",
        escape(&match tab.state.records {
            [false, false] => tab.title().to_owned(),
            [true, false] => format!("{}, uses the camera", tab.title()),
            [false, true] => format!("{}, uses the microphone", tab.title()),
            [true, true] => format!("{}, uses the camera and the microphone", tab.title()),
        })
    );
    // This takes the place of the picture, so that even the smallest tab has it.
    if tab.state.records != [false; 2] {
        let drawing = if tab.state.records[0] { icons::CAMERA } else { icons::MICROPHONE };
        let _ = write!(html, "<div class=records aria-hidden=true>{}</div>", icon(drawing));
    } else if tab.is_loading() {
        let turned = format!("<svg style='transform:rotate({}deg)' ", look.turn);
        let _ =
            write!(html, "<div class='tile spin'>{}</div>", icon(icons::ARC).replacen("<svg ", &turned, 1));
    } else if tab.is_broken || tab.state.failure.is_some() && tab.screen.is_none() {
        let _ = write!(html, "<div class='tile plain'>{}</div>", icon(icons::WARNING));
    } else {
        *html += &tile(tab.icon(), tab.url(), tab.title());
    }
    if !is_pin && !is_small {
        let _ = write!(html, "<div class='title cut'>{}</div>", escape(tab.title()));
        if tab.is_pinned {
            let _ = write!(html, "<div class=pin aria-hidden=true>{}</div>", icon(icons::PIN));
        } else if width >= WITH_CLOSE {
            let name = format!("close-{id}");
            let down = if look.down == Some(name.as_str()) { " down" } else { "" };
            let _ = write!(
                html,
                "<div class='close{down}' id={name} role=button aria-label='Close {}'>{}</div>",
                escape(tab.title()),
                icon(icons::CROSS)
            );
        }
    }
    *html += "</div>";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(count: u64) -> Tabs {
        let mut tabs = Tabs::default();
        (1..=count).for_each(|id| tabs.add(Tab::new(id, None)));
        tabs.select(1);
        tabs
    }

    const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };

    #[test]
    fn few_tabs_are_wide_and_many_scroll() {
        let few = Places::new(&tabs(2), 1100.0, BAR);
        assert_eq!(few.tabs, [(0.0, WIDEST), (WIDEST, WIDEST)]);
        let mut all = tabs(60);
        all.select(60);
        let many = Places::new(&all, 1100.0, BAR);
        assert!(many.width > many.room);
        assert_eq!(many.tabs[59].1, NARROWEST_ACTIVE);
        let scroll = many.reveal(59, 0.0);
        assert_eq!(scroll, many.width - many.room);
        assert_eq!(many.reveal(0, scroll), 0.0);
        assert_eq!(many.reveal(30, many.tabs[30].0 - 100.0), many.tabs[30].0 - 100.0);
    }

    #[test]
    fn tabs_fill_the_strip_before_it_scrolls() {
        for count in 5..18 {
            let places = Places::new(&tabs(count), 1100.0, BAR);
            assert!(places.width <= places.room + 0.1, "{count}: {} of {}", places.width, places.room);
        }
    }

    #[test]
    fn narrow_windows_still_have_tabs() {
        let mut all = tabs(3);
        all.set_pinned(2, true);
        let places = Places::new(&all, 320.0, BAR);
        assert_eq!(places.tabs[0], (0.0, PINNED));
        assert!(places.room >= NARROWEST);
    }
}
