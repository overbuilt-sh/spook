//! A limit for how much is asked of one server at once.
//!
//! Without it, a page with many pictures opens as many connections. That is
//! slow, and some servers and routers then answer none of them.

use std::collections::HashMap;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use url::{Origin, Url};

/// As many as other browsers have.
pub const MAX: usize = 6;

/// How many requests each server has to answer at the moment.
static BUSY: LazyLock<Mutex<HashMap<Origin, usize>>> = LazyLock::new(Mutex::default);
static FREED: Condvar = Condvar::new();

fn busy() -> MutexGuard<'static, HashMap<Origin, usize>> {
    BUSY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The right to ask a server, until this is dropped.
pub struct Slot(Origin);

impl Slot {
    /// Waits until a server has less than `MAX` requests to answer.
    pub fn take(url: &Url) -> Self {
        let origin = url.origin();
        let is_full = |busy: &mut HashMap<Origin, usize>| busy.get(&origin).is_some_and(|n| *n >= MAX);
        let mut busy = FREED.wait_while(busy(), is_full).unwrap_or_else(PoisonError::into_inner);
        *busy.entry(origin.clone()).or_default() += 1;
        Self(origin)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut busy = busy();
        if let Some(count) = busy.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                busy.remove(&self.0);
            }
        }
        FREED.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn servers_are_asked_little_at_once() {
        let url = Url::parse("https://slots.example/a").unwrap();
        let mut slots: Vec<Slot> = (0..MAX).map(|_| Slot::take(&url)).collect();
        let (sender, taken) = channel();
        let same = url.join("/b").unwrap();
        std::thread::spawn(move || {
            let _slot = Slot::take(&same);
            sender.send(()).unwrap();
        });
        // Other servers do not have to wait.
        drop(Slot::take(&Url::parse("https://other.example/").unwrap()));
        assert!(taken.recv_timeout(Duration::from_millis(50)).is_err());
        slots.pop();
        assert!(taken.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
