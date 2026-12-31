//! The controls above the page: moving through the history, and the address.

use super::{Button, Theme, Typed, escape, icon, icons};
use crate::tabs::{Tab, name_of};
use std::borrow::Cow;
use std::fmt::Write;

pub const HEIGHT: f32 = 42.0;
const WIDEST: f32 = 560.0;
/// The buttons on each side.
const SIDE: f32 = 108.0;
const PADDING: f32 = 14.0;
pub const FONT_SIZE: f32 = 13.0;
/// The most room that things next to the name of the site take.
const STAR: f32 = 30.0;
const BLOCKED: f32 = 110.0;
const ZOOM: f32 = 60.0;
const SIGN: f32 = 80.0;

/// Where the field is, from the left of the header, and how wide.
pub fn field(width: f32) -> (f32, f32) {
    let wide = (width - 2.0 * SIDE).clamp(60.0, WIDEST);
    ((width - wide) / 2.0, wide)
}

/// Where the text starts in the field while it is edited, and its room.
pub fn text_area(width: f32) -> (f32, f32) {
    let (x, wide) = field(width);
    (x + PADDING, wide - 2.0 * PADDING)
}

const STYLE: &str = "\
    body{background:var(--pane)}\
    .bar{position:relative;height:42px}\
    .left{position:absolute;left:8px;top:7px}\
    .right{position:absolute;right:8px;top:7px}\
    .field{position:absolute;top:7px;height:28px;box-sizing:border-box;border:1px solid var(--field);\
           border-radius:14px;background:var(--field);justify-content:center;padding:0 14px;cursor:text}\
    .field:hover{background:var(--field-hover);border-color:var(--field-hover)}\
    .field.focused{background:var(--pane);border-color:var(--accent);box-shadow:0 0 0 1px var(--accent)}\
    .right .track{position:absolute;left:6px;top:25px;width:18px;height:3px;border-radius:2px;\
                  background:var(--down);overflow:hidden}\
    .right .part{height:3px;background:var(--accent)}\
    .name{color:var(--text)}\
    .sign{margin-right:6px;color:var(--dim);flex:none}\
    .sign svg{width:12px;height:12px}\
    .warn{color:var(--warn);margin-right:7px;flex:none}\
    .tools{position:absolute;right:3px;top:2px;gap:4px}\
    .tools .icon{width:22px;height:22px;border-radius:11px;color:var(--dim)}\
    .tools .icon:hover{color:var(--text);background:var(--down)}\
    .tools .kept,.tools .kept:hover{color:var(--accent)}\
    .kept path{fill:currentColor}\
    .chip{height:22px;box-sizing:border-box;border-radius:11px;padding:0 9px;\
          background:var(--hover);color:var(--soft);font-size:11px;cursor:default}\
    .chip:hover{background:var(--down);color:var(--text)}\
    .chip svg{width:13px;height:13px;margin-right:4px}\
    .field .text{position:absolute;left:13px;right:13px;top:0}";

pub struct Look<'a> {
    pub theme: Theme,
    pub tab: &'a Tab,
    pub width: f32,
    pub typing: Option<Typed>,
    pub down: Option<&'a str>,
    pub zoom: f32,
    /// Whether there is a bookmark for this page.
    pub is_kept: bool,
    /// How far the downloads are, if there are any: from 0 to 1, or done.
    pub downloads: Option<Option<f32>>,
    /// How wide a text is in the field.
    pub measure: &'a dyn Fn(&str) -> f32,
}

pub fn html(look: &Look) -> String {
    let Look { theme, tab, width, typing, down, .. } = look;
    let mut html = theme.head(STYLE);
    html += "<div class=bar role=toolbar aria-label=Navigation><div class='row left'>";
    let has_page = tab.screen.is_none();
    let button = |html: &mut String, id: &str, icon: &str, label: &str, is_enabled: bool| {
        Button { id, icon, label, is_enabled, is_down: *down == Some(id) }.write(html);
    };
    let has_parent = tab.screen.is_some_and(|screen| screen.parent().is_some());
    let can_go_back = has_parent || tab.state.can_go(-1) || !has_page && tab.state.can_go(0);
    button(&mut html, "back", icons::BACK, "Back", can_go_back);
    button(&mut html, "forward", icons::FORWARD, "Forward", has_page && tab.state.can_go(1));
    if tab.is_loading() {
        button(&mut html, "stop", icons::CROSS, "Stop", true);
    } else {
        button(&mut html, "reload", icons::RELOAD, "Reload", has_page && tab.url().is_some());
    }
    html += "</div>";
    let (x, wide) = field(*width);
    let focused = if typing.is_some() { " focused" } else { "" };
    let _ = write!(
        html,
        "<div class='row field{focused}' id=address role=textbox tabindex=0 aria-readonly=false aria-label=Address \
         style='left:{x}px;width:{wide}px'>"
    );
    match typing {
        Some(typed) => typed.write(&mut html, "Search or type an address"),
        None => {
            write_site(&mut html, look);
            write_tools(&mut html, look);
        }
    }
    html += "</div><div class='row right'>";
    if let Some(progress) = look.downloads {
        button(&mut html, "downloads", icons::DOWNLOAD, "Downloads", true);
        if let Some(part) = progress {
            let _ = write!(
                html,
                "<div class=track><div class=part style='width:{:.0}px'></div></div>",
                part * 18.0
            );
        }
    }
    button(&mut html, "menu", icons::DOTS, "Menu", true);
    html + "</div></div>"
}

/// What is at the end of the field.
fn write_tools(html: &mut String, Look { tab, zoom, is_kept, .. }: &Look) {
    if tab.url().is_none() {
        return;
    }
    *html += "<div class='row tools'>";
    if !tab.blocked.is_empty() {
        let _ =
            write!(html, "<div class='row chip' id=blocked role=button>{} blocked</div>", icon(icons::TABS));
    }
    if *zoom != 1.0 {
        let _ = write!(html, "<div class='row chip' id=zoom role=button>{:.0}%</div>", zoom * 100.0);
    }
    let kept = if *is_kept { " kept" } else { "" };
    let _ = write!(
        html,
        "<div class='icon{kept}' id=star role=button aria-label='Bookmark this page' aria-pressed={is_kept}>\
         {}</div></div>",
        icon(icons::STAR)
    );
}

/// The site and whether the connection to it is secure. The rest of the address
/// only shows while editing, as it could pretend to be another site.
fn write_site(html: &mut String, look: &Look) {
    let tab = look.tab;
    let Some(url) = tab.url() else {
        *html += "<div class=hint>Search or type an address</div>";
        return;
    };
    let is_secure = tab.is_there() && tab.state.failure.is_none() && !tab.is_broken;
    match url.scheme() {
        "https" if is_secure => {
            let _ = write!(html, "<div class=sign role=img aria-label=Secure>{}</div>", icon(icons::LOCK));
        }
        "http" if !spook_engine::is_local(url) => *html += "<div class=warn>Not secure</div>",
        "file" => {
            let _ = write!(html, "<div class=sign role=img aria-label=File>{}</div>", icon(icons::PAGE));
        }
        _ => {}
    }
    let _ = write!(html, "<div class='name cut'>{}</div>", escape(&shortened(name_of(url), look)));
}

/// A name without its start if there is no room for all of it. Whose site it is
/// says the end, and the start can be anything, such as the name of another one.
fn shortened<'a>(name: &'a str, look: &Look) -> Cow<'a, str> {
    // The name is in the middle, so what is at the end counts twice.
    let chips =
        if look.tab.blocked.is_empty() { 0.0 } else { BLOCKED } + if look.zoom == 1.0 { 0.0 } else { ZOOM };
    let room = field(look.width).1 - 2.0 * (STAR + chips) - SIGN;
    if (look.measure)(name) <= room {
        return name.into();
    }
    let starts = name.char_indices().skip(1).map(|(at, _)| format!("…{}", &name[at..]));
    let mut starts = starts.skip_while(|rest| (look.measure)(rest) > room);
    starts.next().unwrap_or_else(|| "…".to_owned()).into()
}
