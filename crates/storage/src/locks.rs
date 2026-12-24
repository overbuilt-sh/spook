//! Locks that the pages and workers of a site share:
//! <https://w3c.github.io/web-locks/>
//!
//! They are only in memory, and end with who holds them.

use crate::lock;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// What a lock is for, and whose it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockInfo {
    /// In UTF-16, which need not be well-formed.
    pub name: Vec<u16>,
    pub is_shared: bool,
    pub client: String,
}

/// What to do if a lock cannot be had at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Otherwise {
    Wait,
    GiveUp,
    /// Take it from those that have it.
    Steal,
}

/// What became of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    Granted,
    Refused,
    /// Someone else took the lock.
    Stolen,
}

/// Must not ask for anything here, as it is called while others wait.
type Tell = Box<dyn Fn(News) + Send>;

struct Request {
    id: u64,
    info: LockInfo,
    tell: Tell,
}

/// The locks with the same name, in the order that they were asked for.
#[derive(Default)]
struct Queue {
    held: Vec<Request>,
    waiting: VecDeque<Request>,
}

impl Queue {
    fn is_grantable(&self, is_shared: bool) -> bool {
        if is_shared { self.held.iter().all(|lock| lock.info.is_shared) } else { self.held.is_empty() }
    }

    fn process(&mut self) {
        while let Some(next) = self.waiting.front()
            && self.is_grantable(next.info.is_shared)
            && let Some(next) = self.waiting.pop_front()
        {
            (next.tell)(News::Granted);
            self.held.push(next);
        }
    }
}

/// The locks of every storage key.
#[derive(Default)]
pub struct Locks {
    keys: Mutex<HashMap<String, BTreeMap<Vec<u16>, Queue>>>,
    last: AtomicU64,
}

impl Locks {
    /// Asks for a lock. Returns a number for [`Self::release`].
    pub fn request(
        &self,
        key: &str,
        info: LockInfo,
        otherwise: Otherwise,
        tell: impl Fn(News) + Send + 'static,
    ) -> u64 {
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let mut keys = lock(&self.keys);
        let queue = keys.entry(key.to_owned()).or_default().entry(info.name.clone()).or_default();
        let is_free = queue.waiting.is_empty() && queue.is_grantable(info.is_shared);
        let request = Request { id, info, tell: Box::new(tell) };
        match otherwise {
            Otherwise::GiveUp if !is_free => {
                (request.tell)(News::Refused);
                return id;
            }
            Otherwise::Steal => {
                queue.held.drain(..).for_each(|lock| (lock.tell)(News::Stolen));
                queue.waiting.push_front(request);
            }
            _ => queue.waiting.push_back(request),
        }
        queue.process();
        id
    }

    /// Gives up a lock, or the request for it.
    pub fn release(&self, key: &str, name: &[u16], id: u64) {
        let mut keys = lock(&self.keys);
        let Some(names) = keys.get_mut(key) else { return };
        let Some(queue) = names.get_mut(name) else { return };
        queue.held.retain(|lock| lock.id != id);
        queue.waiting.retain(|request| request.id != id);
        queue.process();
        if queue.held.is_empty() && queue.waiting.is_empty() {
            names.remove(name);
            if names.is_empty() {
                keys.remove(key);
            }
        }
    }

    /// The locks that are held, and those that are waited for.
    pub fn list(&self, key: &str) -> [Vec<LockInfo>; 2] {
        let keys = lock(&self.keys);
        let queues = || keys.get(key).into_iter().flat_map(BTreeMap::values);
        [
            queues().flat_map(|queue| &queue.held).map(|lock| lock.info.clone()).collect(),
            queues().flat_map(|queue| &queue.waiting).map(|request| request.info.clone()).collect(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn locks_are_given_in_order() {
        let (locks, log) = (Locks::default(), Arc::new(Mutex::new(Vec::new())));
        let ask = |who: &'static str, is_shared, otherwise| {
            let log = log.clone();
            let info = LockInfo { name: vec![97], is_shared, client: who.to_owned() };
            locks.request("site", info, otherwise, move |news| lock(&log).push((who, news)))
        };
        let news = || std::mem::take(&mut *lock(&log));
        use News::*;
        let first = ask("1", true, Otherwise::Wait);
        let second = ask("2", true, Otherwise::Wait);
        let third = ask("3", false, Otherwise::Wait);
        // This one is behind the third, although it could share.
        let fourth = ask("4", true, Otherwise::Wait);
        ask("5", true, Otherwise::GiveUp);
        assert_eq!(news(), [("1", Granted), ("2", Granted), ("5", Refused)]);
        assert_eq!(locks.list("site").map(|list| list.len()), [2, 2]);
        assert_eq!(locks.list("other").map(|list| list.len()), [0, 0]);
        locks.release("site", &[97], first);
        assert_eq!(news(), []);
        locks.release("site", &[97], second);
        assert_eq!(news(), [("3", Granted)]);
        let sixth = ask("6", false, Otherwise::Steal);
        assert_eq!(news(), [("3", Stolen), ("6", Granted)]);
        locks.release("site", &[97], third);
        assert_eq!(news(), []);
        locks.release("site", &[97], sixth);
        assert_eq!(news(), [("4", Granted)]);
        locks.release("site", &[97], fourth);
        assert!(lock(&locks.keys).is_empty());
    }
}
