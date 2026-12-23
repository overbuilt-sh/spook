//! The browser's own controls, written in HTML and drawn by the engine.
//! Clicks are matched to commands by element id.
//!
//! There is no flexbox yet, so widths are worked out here, and rows are centered
//! with `vertical-align: middle`. That centers on lowercase letters, which is
//! [`DROP`] below the middle of the line, so lines are made shorter by twice that.

use crate::browser::{Browser, Command, HEADER_HEIGHT, MARGIN, RADIUS};
use spook_engine::Page;
use std::fmt::Write;

const LOGO: &str = include_str!("../assets/spook.svg");

const MAX_TAB_WIDTH: f32 = 240.0;
const LABEL_WIDTH: f32 = 68.0;
const ICON_WIDTH: f32 = 30.0;
/// Average width of a character at 13px, on the generous side.
const CHARACTER: f32 = 6.9;

const DROP: f32 = 1.5;

const STYLE: &str = "\
    body{margin:0;background:#f9f9fa;font:13px system-ui;color:#1d1d1f;white-space:nowrap}\
    span{display:inline-block;vertical-align:middle}\
    svg{vertical-align:middle}\
    .logo svg{width:22px;height:22px}\
    .label{padding-left:9px;font-size:12px;line-height:14px;color:#4a4a4f;font-weight:600}\
    .label div+div{font-size:10.5px;line-height:12px;color:#98989d;font-weight:400}\
    .track{height:32px;line-height:28px;border-radius:16px;background:#f0f0f2}\
    .tab{height:32px;line-height:27px;box-sizing:border-box;padding-left:11px;border:1px solid #f0f0f2;\
         border-radius:16px;color:#56565b}\
    .active{background:white;border-color:#d8dbe0;color:#1d1d1f}\
    .rule{width:1px;height:16px;background:#d9d9dd}\
    .gap{width:1px;height:16px}\
    .tile{width:20px;height:20px;line-height:20px;border-radius:5px;text-align:center;color:white;\
          font-size:11px;font-weight:700}\
    .tile svg{width:20px;height:20px}\
    .ghost{line-height:14px}\
    .title{padding-left:8px;box-sizing:border-box}\
    i{font-style:normal;color:#98989d}\
    .icon{width:30px;height:28px;line-height:25px;text-align:center;color:#55555a}\
    .off{color:#c9c9cd}\
    .icon svg{width:16px;height:16px}\
    .close{width:20px;height:20px;line-height:17px;text-align:center;color:#a2a2a8}\
    .close svg{width:10px;height:10px}\
    .pane{box-sizing:border-box;background:white;border:1px solid #e4e4e7}\
    .editing{color:#1d1d1f}\
    b{font-weight:400;color:#7c5cff}";

fn icon(paths: &str) -> String {
    format!(
        "<svg viewBox='0 0 16 16' fill=none stroke=currentColor stroke-width=1.3 stroke-linecap=round \
         stroke-linejoin=round><path d='{paths}'/></svg>"
    )
}

const PLUS: &str = "M8 2.5v11M2.5 8h11";
const CROSS: &str = "M3 3l10 10M13 3L3 13";
const BACK: &str = "M10 3L5 8l5 5";
const FORWARD: &str = "M6 3l5 5-5 5";
const RELOAD: &str = "M13 8a5 5 0 1 1-1.6-3.7M13 2v3h-3";

/// The page shown in a new tab.
pub fn new_tab() -> String {
    format!(
        "<title>New tab</title><style>body{{font:14px system-ui;text-align:center;margin:26vh 0 0;\
         color:#98989d}}svg{{width:84px;height:84px}}p{{margin:14px 0}}</style>{LOGO}<p>Type an address to start"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    text.chars().take(limit.saturating_sub(1)).chain(['…']).collect()
}

/// The end of `text`, so that the caret stays in view.
fn tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(limit)).collect()
}

fn host(page: &Page) -> &str {
    page.url().and_then(|u| u.host_str()).map_or("", |h| h.strip_prefix("www.").unwrap_or(h))
}

/// A page's icon: the logo for our own pages, or a colored initial.
fn tile(page: &Page) -> String {
    let name = if host(page).is_empty() { page.title() } else { host(page) };
    let initial = name.chars().find(|c| c.is_alphanumeric());
    let (Some(initial), Some(_)) = (initial, page.url()) else {
        return format!("<span class='tile ghost'>{LOGO}</span>");
    };
    const COLORS: [&str; 7] = ["#e8643c", "#3b82f6", "#1f9d66", "#a855f7", "#d9468f", "#c98a12", "#0f8fa8"];
    let hash = name.bytes().fold(0usize, |hash, b| hash.wrapping_mul(31).wrapping_add(b.into()));
    let color = COLORS[hash % COLORS.len()];
    format!("<span class=tile style='background:{color}'>{}</span>", initial.to_uppercase())
}

fn tab(html: &mut String, page: &Page, index: usize, active: bool, width: f32) {
    let title_width = (width - 11.0 - 20.0 - 26.0 - 2.0).max(0.0);
    let room = ((title_width - 8.0) / CHARACTER).max(0.0) as usize;
    let title = match page.title() {
        _ if page.is_loading() => "Loading…",
        "" if host(page).is_empty() => "Untitled",
        "" => host(page),
        title => title,
    };
    let short = shorten(title, room);
    // Like a path in a terminal tab, the host follows if it fits.
    let left = room.saturating_sub(short.chars().count() + 1);
    let host = Some(host(page)).filter(|h| !h.is_empty() && *h != title && h.chars().count() <= left);
    let host = host.map(|h| format!(" <i>{}</i>", escape(h))).unwrap_or_default();
    let class = if active { "tab active" } else { "tab" };
    let _ = write!(
        html,
        "<span class='{class}' id=tab-{index} style='width:{width}px'>{}\
         <span class=title style='width:{title_width}px'>{}{host}</span>",
        tile(page),
        escape(&short),
    );
    if active {
        let _ = write!(html, "<span class=close id=close-{index}>{}</span>", icon(CROSS));
    }
    html.push_str("</span>");
}

pub fn html(browser: &Browser) -> String {
    let (width, height) = browser.size();
    let bar = browser.title_bar();
    let count = browser.tabs.len();
    let mut html = format!("<style>{STYLE}</style>");

    // The title bar: logo, tabs, and the new tab button at the far end.
    let before = bar.inset + 22.0 + LABEL_WIDTH;
    let after = ICON_WIDTH + 2.0 * MARGIN;
    let available = (width - before - after).max(60.0);
    let tab_width = (available / count as f32 - 1.0).clamp(1.0, MAX_TAB_WIDTH).floor();
    let track = (tab_width + 1.0) * count as f32 - 1.0;
    let _ = write!(
        html,
        "<div style='height:{0}px;line-height:{4}px'><span style='width:{1}px'></span>\
         <span class=logo>{LOGO}</span>\
         <span class=label style='width:{2}px'><div>Spook</div><div>{count} {3}</div></span>\
         <span class=track style='width:{track}px'>",
        bar.height,
        bar.inset,
        LABEL_WIDTH - 9.0,
        if count == 1 { "tab" } else { "tabs" },
        bar.height - 2.0 * DROP,
    );
    for (index, page) in browser.tabs.iter().enumerate() {
        if index > 0 {
            let beside_active = index == browser.active || index - 1 == browser.active;
            let _ = write!(html, "<span class={}></span>", if beside_active { "gap" } else { "rule" });
        }
        tab(&mut html, page, index, index == browser.active, tab_width);
    }
    let _ = write!(
        html,
        "</span><span style='width:{}px'></span><span class=icon id=new>{}</span></div>",
        (width - before - track - after + MARGIN).max(0.0),
        icon(PLUS),
    );

    // The pane: a header with the address and controls. The page is drawn over
    // the rest of it.
    let pane_width = width - 2.0 * MARGIN;
    let address_width = (pane_width - 2.0 - 12.0 - 20.0 - 4.0 * ICON_WIDTH - 6.0).max(0.0);
    let page = &browser.tabs[browser.active];
    let _ = write!(
        html,
        "<div class=pane style='margin:0 {MARGIN}px;height:{}px;border-radius:{RADIUS}px'>\
         <div style='height:{HEADER_HEIGHT}px;line-height:{}px'><span style='width:12px'></span>{}\
         <span class='title{}' id=address style='width:{address_width}px;line-height:28px'>{}</span>",
        (height - bar.height - MARGIN).max(0.0),
        HEADER_HEIGHT - 2.0 * DROP,
        tile(page),
        if browser.editing.is_some() { " editing" } else { "" },
        address(browser, page, (address_width / (CHARACTER + 0.3)) as usize),
    );
    let mut button = |id: &str, paths: &str, enabled: bool| {
        let class = if enabled { "icon" } else { "icon off" };
        let _ = write!(html, "<span class='{class}' id={id}>{}</span>", icon(paths));
    };
    button("back", BACK, page.can_go_back());
    button("forward", FORWARD, page.can_go_forward());
    button("reload", RELOAD, page.url().is_some());
    button(&format!("close-{}", browser.active), CROSS, true);
    html.push_str("</div></div>");
    html
}

fn address(browser: &Browser, page: &Page, limit: usize) -> String {
    match (&browser.editing, page.url()) {
        (Some(text), _) if text.is_empty() => "<b>|</b><i>Type an address</i>".to_owned(),
        (Some(text), _) => format!("{}<b>|</b>", escape(&tail(text, limit))),
        (None, None) => "<i>Type an address</i>".to_owned(),
        (None, Some(url)) => {
            // The host matters most, so the rest is dimmed.
            let host = host(page);
            let full = url.as_str();
            let rest = match full.find(host).filter(|_| !host.is_empty()) {
                Some(at) => &full[at + host.len()..],
                None => full.strip_prefix("file://").unwrap_or(full),
            };
            let insecure = if url.scheme() == "http" { "<i>Not secure — </i>" } else { "" };
            let rest = if rest == "/" { "" } else { rest };
            let room = limit.saturating_sub(host.chars().count());
            format!("{insecure}{}<i>{}</i>", escape(host), escape(&shorten(rest, room)))
        }
    }
}

pub fn command(id: &str) -> Option<Command> {
    Some(match id {
        "new" => Command::NewTab,
        "back" => Command::Back,
        "forward" => Command::Forward,
        "reload" => Command::Reload,
        "address" => Command::EditAddress,
        _ => {
            let (kind, index) = id.split_once('-')?;
            let index = index.parse().ok()?;
            match kind {
                "tab" => Command::SelectTab(index),
                "close" => Command::CloseTab(index),
                _ => return None,
            }
        }
    })
}
