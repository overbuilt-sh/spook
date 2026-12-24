//! The browser's own interface, written in HTML and drawn by the engine.
//!
//! Each part of the window is a page of its own, so that only those parts are
//! drawn again that changed. They share nothing with web pages, not even the
//! thread, run no scripts and have no address. What the mouse is over is found
//! by element id, see [`crate::browser::Browser::control`].

pub mod header;
pub mod menu;
pub mod panel;
pub mod screens;
pub mod strip;
mod theme;

pub use panel::Panel;
pub use screens::Screen;
pub use theme::Theme;

use crate::tabs::name_of;
use spook_engine::Url;
use std::fmt::Write;

pub const LOGO: &str = include_str!("../../assets/spook.svg");

/// Drawings for 16 by 16 pixels, in lines.
pub mod icons {
    pub const PLUS: &str = "M8 3v10M3 8h10";
    pub const CROSS: &str = "M4 4l8 8M12 4l-8 8";
    pub const BACK: &str = "M9.8 3.5L5.3 8l4.5 4.5";
    pub const FORWARD: &str = "M6.2 3.5L10.7 8l-4.5 4.5";
    pub const RELOAD: &str = "M12.8 8a4.8 4.8 0 1 1-1.5-3.5M12.9 2.4v2.7h-2.7";
    pub const DOTS: &str = "M3.5 8h.01M8 8h.01M12.5 8h.01";
    pub const LOCK: &str = "M5.2 7V5.4a2.8 2.8 0 0 1 5.6 0V7M4.6 7h6.8a.9.9 0 0 1 .9.9v4a.9.9 0 0 1-.9.9H4.6a.9.9 0 0 1-.9-.9v-4a.9.9 0 0 1 .9-.9z";
    pub const WARNING: &str = "M8 2.8l5.7 10H2.3zM8 6.6v2.8M8 11.2h.01";
    pub const PAGE: &str = "M4.2 2.5h4.6l3 3v8H4.2zM8.8 2.5v3h3";
    pub const TABS: &str = "M5.5 5.5v-2h7v7h-2M3.5 5.5h7v7h-7z";
    /// A part of a circle, which is turned while something loads.
    pub const ARC: &str = "M8 2.6a5.4 5.4 0 1 1-5 3.4";
}

pub fn icon(lines: &str) -> String {
    let width = if lines == icons::DOTS { 2.2 } else { 1.4 };
    format!(
        "<svg viewBox='0 0 16 16' width=16 height=16 fill=none stroke=currentColor stroke-width={width} \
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
/// know it by, or a letter on a color.
pub fn tile(icon: Option<&str>, url: Option<&Url>, title: &str) -> String {
    if let Some(name) = icon {
        return format!("<div class=tile><img src='picture:{}' width=16 height=16></div>", escape(name));
    }
    let Some(url) = url else { return format!("<div class='tile logo'>{LOGO}</div>") };
    let name = if url.host_str().is_some() { name_of(url) } else { title };
    let Some(initial) = name.chars().find(|c| c.is_alphanumeric()) else {
        return format!("<div class='tile plain'>{}</div>", self::icon(icons::PAGE));
    };
    const COLORS: [&str; 7] = ["#d9552d", "#2f74e0", "#17855a", "#9544e0", "#c93a7f", "#a8730c", "#0c7a90"];
    let hash = name.bytes().fold(0usize, |hash, b| hash.wrapping_mul(31).wrapping_add(b.into()));
    let color = COLORS[hash % COLORS.len()];
    format!("<div class='tile letter' style='background:{color}'>{}</div>", initial.to_uppercase())
}

pub struct Button<'a> {
    pub id: &'a str,
    pub icon: &'a str,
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
        let _ = write!(html, "<div class='{class}' id={}>{}</div>", self.id, icon(self.icon));
    }
}
