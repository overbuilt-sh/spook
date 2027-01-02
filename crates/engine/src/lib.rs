//! Spook's embedding API.
//!
//! A [`Page`] loads a document, lays it out and draws it into a pixel buffer
//! that the host owns. It opens no windows and runs no event loop: the host
//! forwards input, calls [`Page::poll`] when woken, and draws when it likes.
//!
//! ```
//! use spook_engine::Page;
//!
//! let mut page = Page::new(320.0, 200.0);
//! page.load_html("<title>Hi</title><h1>Hello", None);
//! let mut pixels = vec![0; 320 * 200 * 4];
//! assert!(page.render(&mut pixels, 320, 200, 1.0));
//! assert_eq!(page.title(), "Hi");
//! ```
//!
//! A page belongs to the thread that made it, and its scripts run there, during
//! `poll` and input. Loading happens on background threads.
//!
//! There is no process isolation or sandbox yet. Do not use this for anything
//! sensitive.

mod ahead;
mod anchor;
mod backgrounds;
mod bars;
mod border_images;
mod controls;
mod counts;
mod deck;
mod downloads;
mod find;
mod first_paint;
mod geometry;
mod glide;
mod hiding;
mod hits;
mod images;
mod insets;
mod kept_parts;
mod laid;
mod link_header;
mod loader;
mod lookahead;
mod motion;
mod network;
mod onlookers;
mod page;
mod paint;
mod parsed;
mod playing;
mod prefetch;
mod profile;
mod reel;
mod responsive;
mod resting;
mod room;
mod scroll;
mod selecting;
mod services;
mod shapes;
mod sheets;
mod site_data;
mod snaps;
mod source;
mod svg_queries;
mod svg_selecting;
mod thread;
pub mod timing;
mod turning;
mod unseen;
mod vector;
mod view;
mod web_fonts;

pub use ahead::Ahead;
pub use counts::Counts;
pub use downloads::Download;
pub use page::{
    Arrivals, Asker, BlockKey, Borders, Context, Departure, Failure, FailureKind, Finding, NoticeOrder, Page,
    Permits, Picture, SignIn, TellDevices, Visit, Waker, Wish, about, elsewhere, is_file, is_web,
    number_elsewhere, realm,
};
pub use profile::FILES as PROFILE_FILES;
pub use services::{Areas, Browser, Services};
pub use site_data::SiteData;
pub use source::source_of;
pub use spook_accessibility as accessibility;
pub use spook_bindings::Assist;
pub use spook_bindings::gamepad::Sample as Gamepad;
pub use spook_bindings::input::{Key, Landing, Modifiers};
pub use spook_bindings::{
    Can, Choice, ChoiceRequest, ChosenFile, Clip, ClipItem, Dialog, FileRequest, MediaCommand, NewTab,
    NoPlace, Notice, Noticed, NowPlaying, Offer, Permission, Permit, Picker, PickerKind, PickerRequest,
    Place, Problem, Region, Seeker, Tell, TellItem, TellPermit,
};
/// How pages in different tabs talk.
pub use spook_bindings::{Carrier, Mail, Parcel, Tab, TabFrame, count_ports_from, take_in_port};
pub use spook_css::{MouseCursor, Needs};
pub use spook_dom::NodeId;
pub use spook_dom::forms::moments;
pub use spook_graphics::{Rasterizer, Scene};
pub use thread::spawn_for_pages;
/// Where the sound of pages goes.
pub mod media {
    pub use spook_media::{
        Device, DeviceKind, Facing, Feeder, Live, LiveSource, Mixer, Mode, Moment, Opening, Output, Picture,
        RATE, Sound, Source,
    };
    #[cfg(target_os = "macos")]
    pub use spook_media::{picture_in, sound_in};
}
pub use spook_net::{
    Contents, Cookie, Distrust, FILE_KINDS, SameSite, StartsAgain, Url, is_local, kind_of_file, trace,
    trust_only, wire,
};
pub use spook_text::font_paths;
pub use view::{Message, Sheet};

/// Turns what someone typed into an address: a URL, a path to an existing
/// file, or a host name, which gets `https` (or `http` if it is local).
pub fn parse_address(input: &str) -> Option<Url> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if let Ok(path) = std::fs::canonicalize(input)
        && let Ok(url) = Url::from_file_path(path)
    {
        return Some(url);
    }
    // "localhost:80" parses as a URL with the scheme "localhost".
    if let Ok(url) = Url::parse(input)
        && (input.contains("://") || matches!(url.scheme(), "about" | "data" | "mailto"))
    {
        return Some(url);
    }
    let host = input.split(['/', ':', '?']).next().unwrap_or(input);
    let local = host == "localhost" || host.parse::<std::net::Ipv4Addr>().is_ok();
    if host.contains(char::is_whitespace) || !(local || host.contains('.')) {
        return None;
    }
    Url::parse(&format!("{}://{input}", if local { "http" } else { "https" })).ok()
}
