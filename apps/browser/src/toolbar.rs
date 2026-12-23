//! The browser's own controls, written in HTML and drawn by the engine.
//! Clicks are matched to commands by element id.

use crate::browser::{Browser, Command, HEADER_HEIGHT, MARGIN, RADIUS};
use spook_engine::{Page, Url};
use std::fmt::Write;

const LOGO: &str = include_str!("../assets/spook.svg");

const MAX_TAB_WIDTH: f32 = 240.0;
const MAX_FIELD_WIDTH: f32 = 560.0;
/// Average width of a character at 13px, on the generous side. Text is cut to
/// fit with it, as `overflow` and `text-overflow` are not supported yet.
const CHARACTER: f32 = 6.9;

const STYLE: &str = "\
    body{margin:0;background:#f9f9fa;font:13px/18px system-ui;color:#1d1d1f;white-space:nowrap}\
    i,b{font-style:normal;font-weight:400}\
    i{color:#98989d}\
    svg{flex:none}\
    .row{display:flex;align-items:center}\
    .bar{box-sizing:border-box;padding-right:12px}\
    .logo svg{width:22px;height:22px}\
    .label{padding:0 16px 0 9px;font-size:12px;line-height:14px;color:#4a4a4f;font-weight:600}\
    .label div+div{font-size:10.5px;line-height:12px;color:#98989d;font-weight:400}\
    .track{border-radius:16px;background:#f0f0f2;flex:0 1 auto;min-width:0}\
    .tab{height:32px;box-sizing:border-box;padding:0 9px 0 10px;border:1px solid #f0f0f2;\
         border-radius:16px;color:#56565b;gap:8px;min-width:0}\
    .active{background:white;border-color:#d8dbe0;color:#1d1d1f}\
    .rule{width:1px;height:16px;background:#d9d9dd;flex:none}\
    .gap{background:none}\
    .tile{width:20px;height:20px;line-height:20px;border-radius:5px;text-align:center;color:white;\
          font-size:11px;font-weight:700;flex:none}\
    .tile svg{width:20px;height:20px}\
    .title{flex:1;min-width:0}\
    .icon{width:30px;height:28px;display:flex;align-items:center;justify-content:center;color:#55555a;flex:none}\
    .off{color:#c9c9cd}\
    .hover{background:#ececef;border-radius:8px}\
    .tab.hover{background:#e6e6ea;border-color:#e6e6ea;border-radius:16px}\
    .field.hover{background:#ececef;border-color:#ececef;border-radius:14px}\
    .icon svg{width:16px;height:16px}\
    .close{width:18px;height:18px;color:#a2a2a8}\
    .close svg{width:10px;height:10px}\
    .push{margin-left:auto}\
    .pane{box-sizing:border-box;background:white;border:1px solid #e4e4e7}\
    .side{width:92px;flex:none}\
    .middle{flex:1;justify-content:center;min-width:0}\
    .field{height:28px;box-sizing:border-box;border:1px solid #f3f3f5;border-radius:14px;background:#f3f3f5;\
           padding:0 14px;justify-content:center}\
    .focused{background:white;border-color:#a78bfa;justify-content:flex-start}\
    .selected{background:#ddd3ff}\
    .caret{width:1px;height:16px;background:#7c5cff;flex:none}\
    .field i,.field b{white-space:pre}";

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

fn hover(hovered: bool) -> &'static str {
    if hovered { " hover" } else { "" }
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
    host_of(page.url())
}

fn host_of(url: Option<&Url>) -> &str {
    url.and_then(|u| u.host_str()).map_or("", |h| h.strip_prefix("www.").unwrap_or(h))
}

/// A page's icon: the logo for our own pages, or a colored initial.
fn tile(page: &Page) -> String {
    let name = if host(page).is_empty() { page.title() } else { host(page) };
    let initial = name.chars().find(|c| c.is_alphanumeric());
    let (Some(initial), Some(_)) = (initial, page.url()) else {
        return format!("<div class=tile>{LOGO}</div>");
    };
    const COLORS: [&str; 7] = ["#e8643c", "#3b82f6", "#1f9d66", "#a855f7", "#d9468f", "#c98a12", "#0f8fa8"];
    let hash = name.bytes().fold(0usize, |hash, b| hash.wrapping_mul(31).wrapping_add(b.into()));
    let color = COLORS[hash % COLORS.len()];
    format!("<div class=tile style='background:{color}'>{}</div>", initial.to_uppercase())
}

fn tab(html: &mut String, page: &Page, index: usize, active: bool, width: f32, hovered: Option<Command>) {
    // Padding, icon and gap, then the same for the close button.
    let used = 21.0 + 28.0 + if active { 26.0 } else { 0.0 };
    let room = ((width - used) / CHARACTER).max(0.0) as usize;
    let title = match page.title() {
        // The old title stays until there is a new one.
        _ if page.is_loading() && page.url().is_none() => "Loading…",
        "" if host(page).is_empty() => "Untitled",
        "" => host(page),
        title => title,
    };
    let short = shorten(title, room);
    // Like a path in a terminal tab, the host follows if it fits.
    let left = room.saturating_sub(short.chars().count() + 1);
    let host = Some(host(page)).filter(|h| !h.is_empty() && *h != title && h.chars().count() <= left);
    let host = host.map(|h| format!(" <i>{}</i>", escape(h))).unwrap_or_default();
    let class = match hovered {
        _ if active => "row tab active",
        Some(Command::SelectTab(tab)) if tab == index => "row tab hover",
        _ => "row tab",
    };
    let _ = write!(
        html,
        "<div class='{class}' id=tab-{index} style='width:{MAX_TAB_WIDTH}px'>{}<div class=title>{}{host}</div>",
        tile(page),
        escape(&short),
    );
    if active {
        let _ = write!(
            html,
            "<div class='icon close{}' id=close-{index}>{}</div>",
            hover(hovered == Some(Command::CloseTab(index))),
            icon(CROSS)
        );
    }
    html.push_str("</div>");
}

pub fn html(browser: &Browser) -> String {
    let (width, height) = browser.size();
    let bar = browser.title_bar();
    let count = browser.tabs.len();
    let mut html = format!("<style>{STYLE}</style>");

    // The title bar: logo, tabs, and the new tab button at the far end.
    let _ = write!(
        html,
        "<div class='row bar' style='height:{}px;padding-left:{}px'><div class='row logo'>{LOGO}</div>\
         <div class=label><div>Spook</div><div>{count} {}</div></div><div class='row track'>",
        bar.height,
        bar.inset,
        if count == 1 { "tab" } else { "tabs" },
    );
    // Roughly what flexbox will give each tab, to know how much text fits.
    let tab_width = ((width - bar.inset - 145.0) / count as f32 - 1.0).clamp(0.0, MAX_TAB_WIDTH);
    for (index, page) in browser.tabs.iter().enumerate() {
        if index > 0 {
            let beside_active = index == browser.active || index - 1 == browser.active;
            let _ = write!(html, "<div class='rule{}'></div>", if beside_active { " gap" } else { "" });
        }
        tab(&mut html, page, index, index == browser.active, tab_width, browser.hovered);
    }
    let _ = write!(
        html,
        "</div><div class='icon push{}' id=new>{}</div></div>",
        hover(browser.hovered == Some(Command::NewTab)),
        icon(PLUS)
    );

    // The pane: a header with the controls. The page is drawn over the rest.
    let page = &browser.tabs[browser.active];
    let _ = write!(
        html,
        "<div class=pane style='margin:0 {MARGIN}px;height:{}px;border-radius:{RADIUS}px'>\
         <div class=row style='height:{HEADER_HEIGHT}px;padding:0 8px'><div class='row side'>",
        (height - bar.height - MARGIN).max(0.0),
    );
    let mut button = |id: &str, paths: &str, enabled: bool| {
        let class = if enabled { hover(browser.hovered == command(id)) } else { " off" };
        let _ = write!(html, "<div class='icon{class}' id={id}>{}</div>", icon(paths));
    };
    button("back", BACK, page.can_go_back());
    button("forward", FORWARD, page.can_go_forward());
    if page.is_loading() {
        button("stop", CROSS, true);
    } else {
        button("reload", RELOAD, page.url().is_some());
    }
    let field_width = (width - 2.0 * MARGIN - 18.0 - 2.0 * 92.0).clamp(0.0, MAX_FIELD_WIDTH);
    let room = ((field_width - 30.0) / (CHARACTER + 0.3)).max(0.0) as usize;
    let focused = match browser.editing {
        Some(_) => " focused",
        None => hover(browser.hovered == Some(Command::EditAddress)),
    };
    // An empty side of the same width keeps the field in the middle.
    let _ = write!(
        html,
        "</div><div class='row middle'><div class='row field{focused}' id=address \
         style='flex:0 1 {MAX_FIELD_WIDTH}px'>{}</div></div><div class=side></div></div></div>",
        address(browser, page, room),
    );
    html
}

fn address(browser: &Browser, page: &Page, limit: usize) -> String {
    const CARET: &str = "<div class=caret></div>";
    // Show where a navigation is going as soon as it starts.
    let url = page.loading().map(|(url, _)| url).or(page.url());
    match (&browser.editing, url) {
        (Some(edit), _) if edit.text.is_empty() => format!("{CARET}<i>Type an address</i>"),
        (Some(edit), _) if edit.selected => {
            format!("<b class=selected>{}</b>", escape(&shorten(&edit.text, limit)))
        }
        (Some(edit), _) => format!("<b>{}</b>{CARET}", escape(&tail(&edit.text, limit))),
        (None, None) => "<i>Type an address</i>".to_owned(),
        // The path only shows while editing.
        (None, Some(url)) => {
            let insecure =
                if url.scheme() == "http" { "<i style='margin-right:6px'>Not secure</i>" } else { "" };
            let name = match host_of(Some(url)) {
                "" => url.path_segments().and_then(|mut s| s.next_back()).unwrap_or(url.as_str()),
                host => host,
            };
            format!("{insecure}<b>{}</b>", escape(&shorten(name, limit)))
        }
    }
}

pub fn command(id: &str) -> Option<Command> {
    Some(match id {
        "new" => Command::NewTab,
        "back" => Command::Back,
        "forward" => Command::Forward,
        "reload" => Command::Reload,
        "stop" => Command::Stop,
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
