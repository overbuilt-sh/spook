//! The browser's own interface, written in HTML and drawn by the engine.
//!
//! Each part of the window is a page of its own, so that only those parts are
//! drawn again that changed. They share nothing with web pages, not even the
//! thread, run no scripts and have no address. What the mouse is over is found
//! by element id, see [`crate::browser::Browser::control`]. Screen readers go by
//! the roles and names in it, so all that can be clicked needs both.

pub mod calendar;
pub mod colors;
pub mod column;
pub mod downloads;
pub mod find;
pub mod header;
mod html;
pub mod library;
pub mod menu;
pub mod offers;
pub mod panel;
pub mod popup;
pub mod screens;
pub mod settings;
pub mod sheet;
pub mod spaces;
pub mod start;
pub mod strip;
pub mod suggestions;
mod theme;

pub use html::{FIELD_PADDING, Html, Typed};
pub use panel::Panel;
pub use screens::Screen;
pub use theme::Theme;

use crate::tabs::name_of;
use spook_engine::Url;
use std::fmt::Write;

pub const LOGO: &str = include_str!("../../assets/spook.svg");

/// Drawings for 16 by 16 pixels, in lines.
pub mod icons {
    pub const COLUMN: &str = "M4.6 3h6.8A1.6 1.6 0 0 1 13 4.6v6.8a1.6 1.6 0 0 1-1.6 1.6H4.6A1.6 1.6 0 0 1 3 11.4V4.6A1.6 1.6 0 0 1 4.6 3zM6.8 3v10";
    pub const PIN: &str = "M6 2.8h4M6.6 2.8v4L4.8 9.2h6.4L9.4 6.8v-4M8 9.2v4";
    pub const CAMERA: &str = "M3.6 4.6h5.6a1 1 0 0 1 1 1v4.8a1 1 0 0 1-1 1H3.6a1 1 0 0 1-1-1V5.6a1 1 0 0 1 1-1zM10.2 7.4l3.2-2v5.2l-3.2-2";
    pub const MICROPHONE: &str = "M8 2.4a1.9 1.9 0 0 1 1.9 1.9v3.2a1.9 1.9 0 0 1-3.8 0V4.3A1.9 1.9 0 0 1 8 2.4zM4 7.4a4 4 0 0 0 8 0M8 11.4v2.2";
    pub const PLUS: &str = "M8 3v10M3 8h10";
    pub const CROSS: &str = "M4 4l8 8M12 4l-8 8";
    pub const BACK: &str = "M9.8 3.5L5.3 8l4.5 4.5";
    pub const FORWARD: &str = "M6.2 3.5L10.7 8l-4.5 4.5";
    pub const DOWN: &str = "M4 6.2L8 10.2l4-4";
    pub const UP: &str = "M4 9.8L8 5.8l4 4";
    pub const RELOAD: &str = "M12.8 8a4.8 4.8 0 1 1-1.5-3.5M12.9 2.4v2.7h-2.7";
    pub const CHECK: &str = "M3.6 8.4l3 3 5.8-6.6";
    pub const DOTS: &str = "M3.5 8h.01M8 8h.01M12.5 8h.01";
    pub const LOCK: &str = "M5.2 7V5.4a2.8 2.8 0 0 1 5.6 0V7M4.6 7h6.8a.9.9 0 0 1 .9.9v4a.9.9 0 0 1-.9.9H4.6a.9.9 0 0 1-.9-.9v-4a.9.9 0 0 1 .9-.9z";
    pub const WARNING: &str = "M8 2.8l5.7 10H2.3zM8 6.6v2.8M8 11.2h.01";
    pub const PAGE: &str = "M4.2 2.5h4.6l3 3v8H4.2zM8.8 2.5v3h3";
    pub const SEARCH: &str = "M7.2 2.9a4.3 4.3 0 1 1 0 8.6a4.3 4.3 0 0 1 0-8.6zM10.4 10.4l2.9 2.9";
    pub const STAR: &str = "M8 2.4l1.7 3.6 3.9.5-2.9 2.7.8 3.9L8 11.2l-3.5 1.9.8-3.9L2.4 6.5 6.3 6z";
    pub const FOLDER: &str = "M2.5 12.2V4.3a.8.8 0 0 1 .8-.8h3l1.5 1.7h4.9a.8.8 0 0 1 .8.8v6.2a.8.8 0 0 1-.8.8H3.3a.8.8 0 0 1-.8-.8z";
    pub const TABS: &str = "M5.5 5.5v-2h7v7h-2M3.5 5.5h7v7h-7z";
    pub const DOWNLOAD: &str = "M8 2.8v7M5 7l3 3 3-3M3.2 12.8h9.6";
    /// A part of a circle, which is turned while something loads.
    pub const ARC: &str = "M8 2.6a5.4 5.4 0 1 1-5 3.4";
}

/// The style of the browser's own pages.
const PAGE: &str = "\
    body{background:var(--pane)}\
    .page{max-width:760px;margin:0 auto;padding:34px 28px 60px}\
    .top{gap:8px;margin-bottom:18px}\
    h1{font-size:22px;line-height:28px;font-weight:650;margin:0}\
    h2{font-size:12px;line-height:18px;font-weight:600;color:var(--dim);margin:22px 0 6px}\
    .search{flex:1;max-width:280px;margin-left:auto}\
    .more{display:flex;justify-content:center;margin-top:20px}";

pub fn icon(lines: &str) -> String {
    let width = if lines == icons::DOTS { 2.2 } else { 1.4 };
    format!(
        "<svg aria-hidden=true viewBox='0 0 16 16' width=16 height=16 fill=none stroke=currentColor stroke-width={width} \
         stroke-linecap=round stroke-linejoin=round><path d='{lines}'/></svg>"
    )
}

/// Text that comes from anywhere else has to go through this.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            // Some turn the direction of what follows, or cannot be seen.
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}' | '\u{FEFF}' => {}
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// What stands for a site: its icon, by the name that pages of the interface
/// know it by, or a letter on a color. Its name is always next to it.
pub fn tile(icon: Option<&str>, url: Option<&Url>, title: &str) -> String {
    if let Some(name) = icon {
        return format!(
            "<div class=tile aria-hidden=true><img src='picture:{}' width=16 height=16></div>",
            escape(name)
        );
    }
    let Some(url) = url else { return format!("<div class='tile logo' aria-hidden=true>{LOGO}</div>") };
    let name = if url.host_str().is_some() { name_of(url) } else { title };
    let Some(initial) = name.chars().find(|c| c.is_alphanumeric()) else {
        return format!("<div class='tile plain' aria-hidden=true>{}</div>", self::icon(icons::PAGE));
    };
    const COLORS: [&str; 7] = ["#d9552d", "#2f74e0", "#17855a", "#9544e0", "#c93a7f", "#a8730c", "#0c7a90"];
    let hash = name.bytes().fold(0usize, |hash, b| hash.wrapping_mul(31).wrapping_add(b.into()));
    let color = COLORS[hash % COLORS.len()];
    format!(
        "<div class='tile letter' aria-hidden=true style='background:{color}'>{}</div>",
        initial.to_uppercase()
    )
}

pub struct Button<'a> {
    pub id: &'a str,
    pub icon: &'a str,
    /// Its name, for those who cannot see the icon.
    pub label: &'a str,
    pub is_enabled: bool,
    pub is_down: bool,
}

impl Button<'_> {
    pub fn write(&self, html: &mut String) {
        let class = match self {
            Self { is_enabled: false, .. } => "icon off",
            Self { is_down: true, .. } => "icon down",
            _ => "icon",
        };
        let _ = write!(
            html,
            "<div class='{class}' id={} role=button aria-label='{}' aria-disabled={}>{}</div>",
            self.id,
            escape(self.label),
            !self.is_enabled,
            icon(self.icon)
        );
    }
}
