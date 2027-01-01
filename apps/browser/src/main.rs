//! `spook-browser [--separate-pages] [address or file]...`
//!
//! With `--separate-pages`, web pages are in processes of their own that have
//! neither files nor connections, see `docs/decisions/0015-process-isolation.md`.

mod accessible;
mod apart;
mod app;
mod bookmarks;
mod browser;
mod commands;
mod downloads;
mod edit;
mod files;
mod frames;
mod gamepads;
mod history;
mod instance;
mod keys;
mod output;
mod pages;
mod painter;
mod platform;
mod playing;
mod powers;
mod printing;
mod process;
mod search;
mod session;
mod settings;
mod sound;
mod spaces;
mod store;
mod tabs;
mod trace;
mod ui;

use app::{App, Wake};
use browser::Shared;
use instance::Offer;
use pages::{Pages, Waker};
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use store::Store;
use winit::event_loop::EventLoop;

/// The one of the system keeps most of what a closed page had. This one is also
/// faster, and gives memory back by itself, from a thread of its own.
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// How long to try to give addresses to a browser that has the profile.
const PATIENCE: Duration = Duration::from_secs(15);

/// Starts the engine, or returns nothing if another browser has the profile and
/// took the addresses.
fn start(
    wake: &Waker,
    profile: Option<&Path>,
    addresses: &[String],
) -> Result<Option<Pages>, Box<dyn Error>> {
    let end = Instant::now() + PATIENCE;
    let offer = profile.map(|profile| Offer::new(profile, addresses)).transpose()?;
    loop {
        let pages = Pages::start(wake.clone(), profile.map(Path::to_owned), Some(sound::speakers()))?;
        let Some(offer) = offer.as_ref().filter(|_| !pages.keeps_data) else { return Ok(Some(pages)) };
        if offer.make() {
            return Ok(None);
        }
        if Instant::now() > end {
            eprintln!("the profile is in use, so this window will be forgotten");
            return Ok(Some(pages));
        }
        // The other one may be about to start, or to end and leave the profile.
        drop(pages);
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--cli")) {
        return browser::cli::run();
    }
    if std::env::args().any(|argument| process::ARGUMENTS == [argument.as_str()]) {
        return process::main();
    }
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
    let wake: Waker = Arc::new(move || {
        // One message is enough until someone looks.
        if !is_woken.swap(true, Ordering::AcqRel) {
            // This only fails once the event loop is gone.
            let _ = proxy.send_event(Wake::News);
        }
    });
    let addresses = std::env::args().skip(1).filter(|argument| !argument.starts_with('-'));
    let addresses: Vec<String> = addresses.map(instance::complete).collect();
    let Some(pages) = start(&wake, profile.as_deref(), &addresses)? else { return Ok(()) };
    if let Some(profile) = profile.as_deref().filter(|_| pages.keeps_data) {
        let proxy = event_loop.create_proxy();
        // If the event loop is gone, whoever waits for an answer notices.
        let open = move |new| _ = proxy.send_event(Wake::HandOver(new));
        if let Err(error) = instance::listen(profile, open) {
            eprintln!("links will not open in this browser: {error}");
        }
    }
    let store = Store::new(profile.filter(|_| pages.keeps_data));
    let display = event_loop.owned_display_handle();
    let proxy = event_loop.create_proxy();
    let own = proxy.clone();
    // This only fails once the event loop is gone.
    platform::listen(move |request| _ = proxy.send_event(Wake::Request(request)));
    #[cfg(feature = "live-styles")]
    {
        let proxy = event_loop.create_proxy();
        ui::styles::live::watch(move || proxy.send_event(Wake::Restyled).is_ok());
    }
    let mut app = App::new(display, own, Shared::new(pages, store), has_news, addresses)?;
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
