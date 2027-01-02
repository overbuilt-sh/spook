//! What differs between systems. Everything else goes through this.

#[cfg(all(target_os = "macos", not(test)))]
mod capture;
#[cfg(target_os = "macos")]
mod clipboard;
pub mod devices;
#[cfg(target_os = "macos")]
mod location;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod media_keys;
#[cfg(target_os = "macos")]
mod menu_bar;
#[cfg(target_os = "linux")]
mod needs;
#[cfg(target_os = "macos")]
mod notices;
#[cfg(target_os = "macos")]
mod print;
#[cfg(all(target_os = "macos", not(test)))]
mod screen;
#[cfg(target_os = "macos")]
pub mod surfaces;
pub mod title_bar;
#[cfg(all(target_os = "macos", not(test)))]
mod voice;

use crate::commands::Command;
use crate::pages::TabId;
use spook_engine::{Key, MediaCommand, Noticed, Permission};
use std::path::Path;
use std::process;

/// Waits for something that a system does in the background.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::sync::Arc::new(Unpark(std::thread::current())).into();
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(result) => return result,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

/// What the system wants from the browser.
#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "only macOS tells most of this"))]
pub enum Request {
    /// Something was chosen in the menu bar.
    Run(Command),
    /// The keys of an entry in the menu bar were pressed. The page may still
    /// want them for itself.
    Key(Key),
    /// Open these addresses or files, or a window if there are none.
    Open(Vec<String>),
    /// A camera or microphone was plugged in or taken out.
    #[cfg_attr(
        all(target_os = "macos", test),
        expect(dead_code, reason = "tests never listen to real devices")
    )]
    Devices,
    /// What became of something that the page in this tab has shown.
    Noticed(TabId, u64, Noticed),
    /// A media key, or what stands for one in the control center.
    Media(MediaCommand),
    /// The user may have asked the system for something else.
    #[cfg_attr(
        target_os = "macos",
        expect(dead_code, reason = "windows ask for them there once they are used again")
    )]
    Needs,
}

/// Has the system open a file with whatever is meant for it.
pub fn open(path: &Path) -> std::io::Result<()> {
    let program = match () {
        () if cfg!(target_os = "macos") => "/usr/bin/open",
        () if cfg!(windows) => "explorer",
        () => "xdg-open",
    };
    run(process::Command::new(program).arg(path))
}

/// Shows a file in its directory.
pub fn reveal(path: &Path) -> std::io::Result<()> {
    if cfg!(target_os = "macos") {
        return run(process::Command::new("/usr/bin/open").arg("-R").arg(path));
    }
    if cfg!(windows) {
        return run(process::Command::new("explorer").arg("/select,").arg(path));
    }
    open(path.parent().unwrap_or(path))
}

/// Starts something, and waits for it elsewhere so that nothing is left of it.
fn run(command: &mut process::Command) -> std::io::Result<()> {
    let mut child = command.stdin(process::Stdio::null()).spawn()?;
    // Whether it worked is up to the system to show.
    std::thread::spawn(move || _ = child.wait());
    Ok(())
}

#[cfg(target_os = "macos")]
pub use clipboard::{clip_item, put_clip_item};
#[cfg(target_os = "macos")]
pub use location::locate;
#[cfg(target_os = "macos")]
pub use macos::{listen, mark_as_foreign, menu_bar, needs, set_up};
#[cfg(target_os = "macos")]
pub use media_keys::show_playing;
#[cfg(target_os = "macos")]
pub use notices::{close as close_notice, show as show_notice};
#[cfg(target_os = "macos")]
pub use print::print;
#[cfg(target_os = "macos")]
pub use title_bar::{pointer, set_seen};

/// Whether the system can show its own dialog for printing. Elsewhere, pages
/// are saved instead, and another program can print them.
pub const CAN_PRINT: bool = cfg!(target_os = "macos");

/// Whether pictures can go into the clipboard along with text and markup, and
/// come out of it. Without this, pages hear that only text can be copied.
/// Nothing gets as far as the system in tests.
pub const HAS_CLIP_ITEMS: bool = cfg!(any(target_os = "macos", test));

/// Whether the system can do this for a page. If not, sites hear that they may
/// not, and the user is not asked for nothing.
pub fn can(permission: Permission) -> bool {
    if matches!(permission, Permission::Camera | Permission::Microphone) {
        return devices::can_open();
    }
    #[cfg(target_os = "macos")]
    if notices::is_application() {
        return true;
    }
    // Nothing gets that far in tests.
    cfg!(test)
}

/// All that it can do.
pub fn permissions() -> Vec<Permission> {
    let all = [Permission::Location, Permission::Notifications, Permission::Camera, Permission::Microphone];
    all.into_iter().filter(|which| can(*which)).collect()
}

/// Other systems pass addresses as arguments, and have no menu bar.
#[cfg(not(target_os = "macos"))]
mod other {
    use super::Request;
    use crate::pages::TabId;
    use spook_engine::{ClipItem, NoPlace, Notice, NowPlaying, Seeker};
    use std::path::Path;
    use winit::event_loop::EventLoopBuilder;

    pub fn set_up<T>(_: &mut EventLoopBuilder<T>) {}

    #[cfg(target_os = "linux")]
    pub fn listen(send: impl Fn(Request) + Send + Sync + 'static) {
        super::needs::listen(send);
    }

    #[cfg(not(target_os = "linux"))]
    pub fn listen(_: impl Fn(Request) + Send + Sync + 'static) {}

    /// Pages are not allowed to ask for this and the next one.
    pub fn locate(seeker: Seeker) {
        seeker.tell(Err(NoPlace::Unavailable));
    }

    /// Pages do not get to this and the next one, see [`super::HAS_CLIP_ITEMS`].
    pub fn put_clip_item(_: &ClipItem) -> bool {
        false
    }

    pub fn clip_item() -> ClipItem {
        ClipItem::default()
    }

    pub fn show_notice(_: TabId, _: String, _: Notice) {}

    pub fn close_notice(_: TabId, _id: u64) {}

    /// Known gap: Linux has MPRIS for this, and Windows its own.
    pub fn show_playing(_: Option<&(TabId, NowPlaying)>) {}

    pub fn menu_bar() {}

    #[cfg(not(target_os = "linux"))]
    pub fn needs() -> spook_engine::Needs {
        spook_engine::Needs::default()
    }

    pub fn print(_: &winit::window::Window, _: &[u8]) -> bool {
        false
    }

    /// Windows hear where the mouse is in them, which is enough.
    pub fn pointer() -> Option<(f64, f64)> {
        None
    }

    pub fn set_seen(window: &winit::window::Window, is_seen: bool) {
        window.set_visible(is_seen);
    }

    /// Windows asks before it runs a file with this next to it, see
    /// <https://learn.microsoft.com/openspecs/windows_protocols/ms-fscc/6e3f7352-d11c-4d76-8c39-2516a9df36e8>.
    /// Linux has nothing like it, but files cannot be run right away there.
    pub fn mark_as_foreign(path: &Path) -> std::io::Result<()> {
        if cfg!(windows) {
            let mut stream = path.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub use needs::needs;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use other::needs;
#[cfg(not(target_os = "macos"))]
pub use other::{
    clip_item, close_notice, listen, locate, mark_as_foreign, menu_bar, pointer, print, put_clip_item,
    set_seen, set_up, show_notice, show_playing,
};
