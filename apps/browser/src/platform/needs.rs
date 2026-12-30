//! What the user asked for in the settings of a Linux desktop:
//! <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Settings.html>

use super::{Request, block_on};
use futures_core::Stream;
use spook_engine::Needs;
use std::pin::Pin;
use std::sync::Mutex;
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";

/// Desktops only answer after a while, and windows cannot wait for that.
static LAST: Mutex<Needs> =
    Mutex::new(Needs { less_motion: false, more_contrast: false, forced_colors: false });

pub fn needs() -> Needs {
    *LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Says when something may be different, for as long as the desktop is there.
pub fn listen(send: impl Fn(Request) + Send + 'static) {
    // Without a desktop that has settings, nobody asked for anything.
    let run = move || _ = watch(&send);
    if let Err(error) = std::thread::Builder::new().name("settings".into()).spawn(run) {
        eprintln!("cannot read the settings of the desktop: {error}");
    }
}

fn watch(send: &dyn Fn(Request)) -> zbus::Result<()> {
    let session = block_on(Connection::session())?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .path(PATH)
        .interface(SETTINGS)
        .member("SettingChanged")
        .build()?;
    let mut changes = block_on(MessageStream::for_match_rule(rule, &session, None))?;
    loop {
        let now = read(&session);
        let before =
            std::mem::replace(&mut *LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner), now);
        if before != now {
            send(Request::Needs);
        }
        if block_on(std::future::poll_fn(|cx| Pin::new(&mut changes).poll_next(cx))).is_none() {
            return Ok(());
        }
    }
}

fn read(session: &Connection) -> Needs {
    let get = |group: &str, name: &str| {
        let what = (group, name);
        let call = session.call_method(Some(PORTAL), PATH, Some(SETTINGS), "ReadOne", &what);
        block_on(call).ok()?.body().deserialize::<OwnedVariant>().ok()
    };
    let is_one =
        |name| get(APPEARANCE, name).and_then(|value| u32::try_from(value).ok()).map(|value| value == 1);
    // Not every desktop has the first one yet.
    let moves = || bool::try_from(get("org.gnome.desktop.interface", "enable-animations")?).ok();
    Needs {
        less_motion: is_one("reduced-motion").or_else(|| moves().map(|moves| !moves)).unwrap_or(false),
        more_contrast: is_one("contrast").unwrap_or(false),
        forced_colors: false,
    }
}
