//! What differs between systems. Everything else goes through this.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod menu_bar;
#[cfg(target_os = "macos")]
mod print;
pub mod title_bar;

use crate::commands::Command;
use spook_engine::Key;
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
#[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "only macOS has a menu bar"))]
pub enum Request {
    /// Something was chosen in the menu bar.
    Run(Command),
    /// The keys of an entry in the menu bar were pressed. The page may still
    /// want them for itself.
    Key(Key),
    /// Open these addresses or files, or a window if there are none.
    Open(Vec<String>),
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
pub use macos::{listen, mark_as_foreign, menu_bar, reduces_motion, set_up};
#[cfg(target_os = "macos")]
pub use print::print;

/// Whether the system can show its own dialog for printing. Elsewhere, pages
/// are saved instead, and another program can print them.
pub const CAN_PRINT: bool = cfg!(target_os = "macos");

/// Other systems pass addresses as arguments, and have no menu bar.
#[cfg(not(target_os = "macos"))]
mod other {
    use super::Request;
    use std::path::Path;
    use winit::event_loop::EventLoopBuilder;

    pub fn set_up<T>(_: &mut EventLoopBuilder<T>) {}

    pub fn listen(_: impl Fn(Request) + 'static) {}

    pub fn menu_bar() {}

    pub fn reduces_motion() -> bool {
        false
    }

    pub fn print(_: &winit::window::Window, _: &[u8]) -> bool {
        false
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

#[cfg(not(target_os = "macos"))]
pub use other::{listen, mark_as_foreign, menu_bar, print, reduces_motion, set_up};
