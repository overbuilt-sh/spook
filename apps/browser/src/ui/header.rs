//! The controls above the page: moving through the history, and the address.

use super::{Button, Theme, escape, icon, icons};
use crate::edit::Edit;
use crate::tabs::{Tab, name_of};
use std::fmt::Write;

pub const HEIGHT: f32 = 42.0;
const WIDEST: f32 = 560.0;
/// The buttons on each side.
const SIDE: f32 = 108.0;
const PADDING: f32 = 14.0;
pub const FONT_SIZE: f32 = 13.0;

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
    .name{color:var(--text)}\
    .sign{margin-right:6px;color:var(--dim);flex:none}\
    .sign svg{width:12px;height:12px}\
    .warn{color:var(--warn);margin-right:7px;flex:none}\
    .hint{color:var(--dim)}\
    .chip{position:absolute;right:4px;top:3px;height:20px;border-radius:10px;padding:0 9px 0 6px;\
          background:var(--hover);color:var(--soft);font-size:11px;cursor:default}\
    .chip:hover{background:var(--down);color:var(--text)}\
    .chip svg{width:13px;height:13px;margin-right:4px}\
    .text{position:absolute;left:13px;right:13px;top:0;height:26px;overflow:hidden}\
    .line{position:absolute;top:4px;white-space:pre}\
    .mark{background:var(--mark);border-radius:2px}\
    .caret{position:absolute;top:5px;width:1.5px;height:16px;background:var(--accent)}";

/// What is typed in the field.
pub struct Typing<'a> {
    pub edit: &'a Edit,
    /// How far the text is moved to the left, so that the caret shows.
    pub scroll: f32,
    /// Where the caret is in the text.
    pub caret: f32,
}

pub struct Look<'a> {
    pub theme: Theme,
    pub tab: &'a Tab,
    pub width: f32,
    pub typing: Option<Typing<'a>>,
    pub down: Option<&'a str>,
}

pub fn html(look: &Look) -> String {
    let Look { theme, tab, width, typing, down } = look;
    let mut html = theme.head(STYLE);
    html += "<div class=bar><div class='row left'>";
    let has_page = tab.screen.is_none();
    let button = |html: &mut String, id: &str, icon: &str, is_enabled: bool| {
        Button { id, icon, is_enabled, is_down: *down == Some(id) }.write(html);
    };
    button(&mut html, "back", icons::BACK, tab.state.can_go(-1) || !has_page && tab.state.can_go(0));
    button(&mut html, "forward", icons::FORWARD, has_page && tab.state.can_go(1));
    if tab.is_loading() {
        button(&mut html, "stop", icons::CROSS, true);
    } else {
        button(&mut html, "reload", icons::RELOAD, has_page && tab.url().is_some());
    }
    html += "</div>";
    let (x, wide) = field(*width);
    let focused = if typing.is_some() { " focused" } else { "" };
    let _ = write!(html, "<div class='row field{focused}' id=address style='left:{x}px;width:{wide}px'>");
    match typing {
        Some(typing) => write_typing(&mut html, typing),
        None => write_site(&mut html, tab),
    }
    html += "</div><div class='row right'>";
    button(&mut html, "menu", icons::DOTS, true);
    html + "</div></div>"
}

fn write_typing(html: &mut String, Typing { edit, scroll, caret }: &Typing) {
    if edit.text().is_empty() {
        *html += "<div class=text><div class='line hint' style='left:3px'>Search or type an address</div>\
                  <div class=caret style='left:0'></div></div>";
        return;
    }
    let (start, end) = edit.selection();
    let text = edit.text();
    let _ =
        write!(html, "<div class=text><div class=line style='left:{}px'>{}", -scroll, escape(&text[..start]));
    if start != end {
        let _ = write!(html, "<span class=mark>{}</span>", escape(&text[start..end]));
    }
    *html += &escape(&text[end..]);
    *html += "</div>";
    if start == end {
        let _ = write!(html, "<div class=caret style='left:{}px'></div>", caret - scroll);
    }
    *html += "</div>";
}

/// The site and whether the connection to it is secure. The rest of the address
/// only shows while editing, as it could pretend to be another site.
fn write_site(html: &mut String, tab: &Tab) {
    let Some(url) = tab.url() else {
        *html += "<div class=hint>Search or type an address</div>";
        return;
    };
    let is_secure = tab.state.failure.is_none() && !tab.is_broken;
    match url.scheme() {
        "https" if is_secure => {
            let _ = write!(html, "<div class=sign>{}</div>", icon(icons::LOCK));
        }
        "http" if !spook_engine::is_local(url) => *html += "<div class=warn>Not secure</div>",
        "file" => {
            let _ = write!(html, "<div class=sign>{}</div>", icon(icons::PAGE));
        }
        _ => {}
    }
    let _ = write!(html, "<div class='name cut'>{}</div>", escape(name_of(url)));
    if !tab.blocked.is_empty() {
        let _ = write!(html, "<div class='row chip' id=blocked>{} blocked</div>", icon(icons::TABS));
    }
}
