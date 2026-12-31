//! How much memory the frames of moving pictures may take, for each page and for
//! all of them together. Those that find no room stay as they are until others let
//! go of some.

use crate::network::{Signal, lock};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

/// A picture as large as any that moves still fits, if nothing else moves.
pub static ROOM: Room = Room::new(128 << 20, 256 << 20);

pub struct Room {
    /// What one page may have. A single picture can be larger than that.
    of_page: usize,
    of_all: usize,
    used: Mutex<Used>,
}

struct Used {
    all: usize,
    /// By the address of its signal, which each share keeps alive.
    pages: BTreeMap<usize, usize>,
    /// Pages with pictures that found no room.
    waiting: Vec<Weak<Signal>>,
}

/// Some of the room, until it is dropped.
pub struct Share {
    room: &'static Room,
    page: Arc<Signal>,
    bytes: usize,
}

fn key(page: &Arc<Signal>) -> usize {
    Arc::as_ptr(page).addr()
}

impl Room {
    pub const fn new(of_page: usize, of_all: usize) -> Self {
        let used = Used { all: 0, pages: BTreeMap::new(), waiting: Vec::new() };
        Self { of_page, of_all, used: Mutex::new(used) }
    }

    /// Has the page woken once there is more, if this is too much now.
    pub fn take(&'static self, page: &Arc<Signal>, bytes: usize) -> Option<Share> {
        let mut used = lock(&self.used);
        let own = used.pages.get(&key(page)).copied().unwrap_or(0);
        if own > 0 && own + bytes > self.of_page || used.all + bytes > self.of_all {
            if !used.waiting.iter().any(|other| std::ptr::eq(other.as_ptr(), Arc::as_ptr(page))) {
                used.waiting.push(Arc::downgrade(page));
            }
            return None;
        }
        used.all += bytes;
        used.pages.insert(key(page), own + bytes);
        Some(Share { room: self, page: page.clone(), bytes })
    }
}

impl Share {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Gives back all but this.
    pub fn shrink(&mut self, to: usize) {
        let less = self.bytes.saturating_sub(to);
        if less == 0 {
            return;
        }
        self.bytes -= less;
        let waiting = {
            let mut used = lock(&self.room.used);
            used.all -= less;
            let key = key(&self.page);
            let own = used.pages.remove(&key).unwrap_or(0).saturating_sub(less);
            if own > 0 {
                used.pages.insert(key, own);
            }
            std::mem::take(&mut used.waiting)
        };
        waiting.iter().filter_map(Weak::upgrade).for_each(|page| page.wake());
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.shrink(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn page() -> (Arc<Signal>, Arc<AtomicUsize>) {
        let (signal, count) = (Arc::new(Signal::default()), Arc::new(AtomicUsize::new(0)));
        let woken = count.clone();
        signal.set_host(Some(Arc::new(move || _ = woken.fetch_add(1, Ordering::SeqCst))));
        (signal, count)
    }

    #[test]
    fn neither_a_page_nor_all_of_them_take_more_than_there_is() {
        static SMALL: Room = Room::new(10, 16);
        let ((one, one_woken), (two, two_woken)) = (page(), page());
        let mut first = SMALL.take(&one, 6).unwrap();
        assert!(SMALL.take(&one, 6).is_none());
        let second = SMALL.take(&one, 4).unwrap();
        assert!(SMALL.take(&two, 7).is_none());
        // Whoever waits hears of it, and only once.
        first.shrink(2);
        assert_eq!([&one_woken, &two_woken].map(|woken| woken.load(Ordering::SeqCst)), [1, 1]);
        assert_eq!((first.bytes(), lock(&SMALL.used).all), (2, 6));
        let third = SMALL.take(&two, 7).unwrap();
        drop((first, second));
        assert_eq!([&one_woken, &two_woken].map(|woken| woken.load(Ordering::SeqCst)), [1, 1]);
        drop(third);
        // One that is larger than what a page has can still move alone.
        assert_eq!(SMALL.take(&one, 16).map(|share| share.bytes()), Some(16));
        assert!(SMALL.take(&one, 17).is_none());
        let used = lock(&SMALL.used);
        assert!(used.pages.is_empty() && used.all == 0);
    }
}
