//! What the address field offers while someone types.

use super::{Html, Theme, icon, icons, tile};
use crate::commands::Command;
use crate::history::marked;
use spook_engine::Url;

pub const ROW: f32 = 34.0;
const PADDING: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Search,
    Address,
    /// A page that is open already.
    Tab,
    Bookmark,
    Seen,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub kind: Kind,
    pub title: String,
    /// Where it leads.
    pub detail: String,
    pub url: Option<Url>,
    pub command: Command,
}

pub fn height(count: usize) -> f32 {
    count as f32 * ROW + 2.0 * PADDING
}

pub fn html(out: &mut Html, theme: Theme, list: &[Suggestion], chosen: usize, words: &[String]) {
    const STYLE: &str = "\
        body{background:var(--pane)}\
        .all{padding:6px}\
        .item{height:34px;box-sizing:border-box;padding:0 12px;border-radius:8px;gap:10px}\
        .item:hover{background:var(--hover)}\
        .item.chosen,.item.down{background:var(--down)}\
        .item b{font-weight:650}\
        .kind{width:16px;flex:none;color:var(--dim)}\
        .title{flex:0 1 auto}\
        .title:empty{display:none}\
        .detail{flex:1 1 0;color:var(--dim);font-size:12px}\
        .detail.alone{color:var(--text);font-size:13px}\
        .tag{flex:none;color:var(--accent);font-size:12px;font-weight:600}";
    out.add(&theme.head(STYLE)).add("<div class=all role=listbox aria-label=Suggestions>");
    for (index, Suggestion { kind, title, detail, url, command }) in list.iter().enumerate() {
        let class = if index == chosen { "row item chosen" } else { "row item" };
        let more = format!("role=option aria-selected={}", index == chosen);
        out.start(class, &more, command.clone()).add("<div class=kind>");
        match kind {
            Kind::Search => out.add(&icon(icons::SEARCH)),
            Kind::Bookmark => out.add(&icon(icons::STAR)),
            _ => out.add(&tile(None, url.as_ref(), title)),
        };
        out.add("</div><div class='title cut'>");
        match kind {
            Kind::Search | Kind::Address => out.say(title),
            _ => out.add(&marked(title, words)),
        };
        let alone = if title.is_empty() { " alone" } else { "" };
        out.add(&format!("</div><div class='detail cut{alone}'>"));
        match kind {
            Kind::Search | Kind::Address => out.say(detail),
            _ => out.add(&marked(detail, words)),
        };
        out.end();
        if *kind == Kind::Tab {
            out.add("<div class=tag>Switch to tab</div>");
        }
        out.end();
    }
    out.end();
}
