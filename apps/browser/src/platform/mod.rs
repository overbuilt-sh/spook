//! What differs between systems. Everything else goes through this.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod menu_bar;
pub mod title_bar;

use crate::commands::Command;
use spook_engine::Key;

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
#[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "only macOS asks"))]
pub enum Request {
    /// Something was chosen in the menu bar.
    Run(Command),
    /// The keys of an entry in the menu bar were pressed. The page may still
    /// want them for itself.
    Key(Key),
    /// Open these addresses or files.
    Open(Vec<String>),
}

#[cfg(target_os = "macos")]
pub use macos::{listen, menu_bar, reduces_motion, set_up};

/// Other systems pass addresses as arguments, and have no menu bar.
#[cfg(not(target_os = "macos"))]
mod other {
    use super::Request;
    use winit::event_loop::EventLoopBuilder;

    pub fn set_up<T>(_: &mut EventLoopBuilder<T>) {}

    pub fn listen(_: impl Fn(Request) + 'static) {}

    pub fn menu_bar() {}

    pub fn reduces_motion() -> bool {
        false
    }
}

#[cfg(not(target_os = "macos"))]
pub use other::{listen, menu_bar, reduces_motion, set_up};
