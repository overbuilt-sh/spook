//! `spook-browser [address or file]...`

mod app;
mod bookmarks;
mod browser;
mod commands;
mod downloads;
mod draw;
mod edit;
mod files;
mod frames;
mod history;
mod instance;
mod keys;
mod pages;
mod painter;
mod platform;
mod search;
mod session;
mod settings;
mod store;
mod tabs;
mod ui;

use app::{App, Wake};
use bookmarks::Bookmarks;
use browser::Shared;
use history::History;
use pages::Pages;
use platform::Request;
use settings::Settings;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use store::Store;
use winit::event_loop::EventLoop;

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(feature = "replay")]
    if let Some(path) = std::env::var_os("SPOOK_TRUST_ONLY") {
        spook_engine::trust_only(&std::fs::read(path)?, Vec::new());
    }
    let mut builder = EventLoop::<Wake>::with_user_event();
    platform::set_up(&mut builder);
    let event_loop = builder.build()?;
    let proxy = event_loop.create_proxy();
    let profile = store::profile();
    let has_news = Arc::new(AtomicBool::new(false));
    let is_woken = has_news.clone();
    let wake = Arc::new(move || {
        // One message is enough until someone looks.
        if !is_woken.swap(true, Ordering::AcqRel) {
            // This only fails once the event loop is gone.
            let _ = proxy.send_event(Wake::News);
        }
    });
    let addresses = std::env::args().skip(1).filter(|argument| !argument.starts_with('-'));
    let addresses: Vec<String> = addresses.map(instance::complete).collect();
    let pages = Pages::start(wake, profile.clone())?;
    if let Some(profile) = &profile {
        let proxy = event_loop.create_proxy();
        // This only fails once the event loop is gone.
        let open = move |addresses| _ = proxy.send_event(Wake::Request(Request::Open(addresses)));
        if !pages.keeps_data {
            if instance::hand_over(profile, &addresses) {
                return Ok(());
            }
            eprintln!("the profile is in use, so this window will be forgotten");
        } else if let Err(error) = instance::listen(profile, open) {
            eprintln!("links will not open in this browser: {error}");
        }
    }
    let store = Store::new(profile.filter(|_| pages.keeps_data));
    let settings = store.load(settings::FILE, Settings::from_text);
    let history = store.load(history::FILE, History::from_text);
    let bookmarks = store.load(bookmarks::FILE, Bookmarks::from_text);
    let display = event_loop.owned_display_handle();
    let proxy = event_loop.create_proxy();
    let own = proxy.clone();
    // This only fails once the event loop is gone.
    platform::listen(move |request| _ = proxy.send_event(Wake::Request(request)));
    let mut app =
        App::new(display, own, Shared::new(pages, settings, history, bookmarks), has_news, store, addresses)?;
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
