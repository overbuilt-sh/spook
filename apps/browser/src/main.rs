//! `spook-browser [address or file]...`

mod app;
mod browser;
mod commands;
mod draw;
mod edit;
mod frames;
mod keys;
mod pages;
mod platform;
mod session;
mod store;
mod tabs;
mod ui;

use app::{App, Wake};
use browser::Shared;
use pages::Pages;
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
    let pages = Pages::start(wake, profile.clone())?;
    if !pages.keeps_data {
        eprintln!("the profile is in use, so this window will be forgotten");
    }
    let store = Store::new(profile.filter(|_| pages.keeps_data));
    let addresses = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let display = event_loop.owned_display_handle();
    let proxy = event_loop.create_proxy();
    // This only fails once the event loop is gone.
    platform::listen(move |request| _ = proxy.send_event(Wake::Request(request)));
    let mut app = App::new(display, Shared::new(pages), has_news, store, addresses)?;
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
