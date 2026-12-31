//! Documents that are kept for going back and forward without loading them
//! again. All tabs share one limit, and those that were left first go first.

use super::{Shown, Url};
use spook_bindings::{Filled, Spot, fill_in, filled, has_custom_state, history_document, restore_custom};
use spook_net::policies::Sandbox;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How many documents all tabs together keep, how large these may be, and for
/// how long. The last one that was left may be larger.
const MAX_KEPT: usize = 8;
const MAX_BYTES: usize = 192 << 20;
const MAX_TIME: Duration = Duration::from_secs(10 * 60);
/// About what an element or a text takes, with its style. Boxes are not kept.
const NODE_BYTES: usize = 1024;

/// Has the documents of all tabs.
#[derive(Default)]
pub struct Shelf {
    /// The first is the one that was left first.
    all: RefCell<Vec<Kept>>,
    tabs: Cell<u64>,
}

struct Kept {
    tab: u64,
    shown: Shown,
    bytes: usize,
    since: Instant,
}

/// The part of a tab. It is empty once the tab is gone.
pub struct Place {
    shelf: Rc<Shelf>,
    tab: u64,
}

impl Shelf {
    pub fn place(self: &Rc<Self>) -> Place {
        self.tabs.set(self.tabs.get() + 1);
        Place { shelf: self.clone(), tab: self.tabs.get() }
    }

    /// Lets go of what is too much or was here for too long. Returns when to do
    /// that again.
    pub fn tidy(&self, now: Instant) -> Option<Instant> {
        let is_old = |kept: &Kept| now.duration_since(kept.since) >= MAX_TIME;
        let gone = self.remove(|all| {
            let (mut count, mut bytes) = (0, 0);
            // From the last one that was left to the first.
            let is_over: Vec<bool> = all
                .iter()
                .rev()
                .map(|kept| {
                    (count, bytes) = (count + 1, bytes + kept.bytes);
                    is_old(kept) || count > MAX_KEPT || (count > 1 && bytes > MAX_BYTES)
                })
                .collect();
            is_over.into_iter().rev().collect()
        });
        gone.iter().for_each(|kept| kept.shown.leave());
        self.all.borrow().first().map(|kept| kept.since + MAX_TIME)
    }

    /// Takes out those that `choose` says so of. Ending their scripts can lead
    /// anywhere, so they are only dropped once nothing is borrowed.
    fn remove(&self, choose: impl FnOnce(&[Kept]) -> Vec<bool>) -> Vec<Kept> {
        let mut all = self.all.borrow_mut();
        let chosen = choose(&all);
        let places = (0..all.len()).rev().filter(|index| chosen[*index]);
        places.map(|index| all.remove(index)).collect()
    }
}

impl Place {
    pub fn shelf(&self) -> Rc<Shelf> {
        self.shelf.clone()
    }

    /// Returns when something has to be let go again.
    pub fn put(&self, mut shown: Shown) -> Option<Instant> {
        shown.view.drop_boxes();
        shown.view.rest_pictures();
        // The host supplies a fresh Past before pageshow. Keep the entry
        // identities for reconciliation, but don't pin old serialized state
        // from every visit in every cached page. Child histories belong to
        // the cached page itself, and reachable JS wrappers own snapshots.
        if let Some(scripts) = &shown.scripts {
            for entry in scripts.world.main().entries.all.borrow_mut().iter_mut() {
                entry.state = None;
                entry.own = None;
            }
        } else {
            shown.coming.past = None;
        }
        let (bytes, since) = (shown.bytes(), Instant::now());
        self.shelf.all.borrow_mut().push(Kept { tab: self.tab, shown, bytes, since });
        self.shelf.tidy(since)
    }

    pub fn has(&self, document: u64) -> bool {
        self.find(document).is_some()
    }

    fn find(&self, document: u64) -> Option<usize> {
        let all = self.shelf.all.borrow();
        all.iter().position(|kept| (kept.tab, kept.shown.id) == (self.tab, document))
    }

    pub fn take(&self, document: u64) -> Option<Shown> {
        let index = self.find(document)?;
        Some(self.shelf.all.borrow_mut().remove(index).shown)
    }

    pub fn title(&self, document: u64) -> Option<String> {
        let index = self.find(document)?;
        Some(self.shelf.all.borrow()[index].shown.title.clone())
    }

    pub fn retain(&self, is_needed: impl Fn(u64) -> bool) {
        let is_gone = |kept: &Kept| kept.tab == self.tab && !is_needed(kept.shown.id);
        drop(self.shelf.remove(|all| all.iter().map(is_gone).collect()));
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.retain(|_| false);
    }
}

#[test]
fn cached_main_history_releases_payloads_but_keeps_ids_until_eviction() {
    let mut page = crate::Page::new(200.0, 100.0);
    page.load_html("<body>page", Some(Url::parse("https://example.org/").unwrap()));
    page.evaluate(
        "history.pushState({classic:1},'','#one');
         navigation.updateCurrentEntry({state:{own:2}});
         history.pushState(null,'','#two'); 0",
    )
    .unwrap();
    let main = page.shown.scripts().world.main();
    let entry = main.entries.all.borrow()[1].clone();
    assert!(entry.state.is_some() && entry.own.is_some());
    let weak = Rc::downgrade(&main);
    let id = page.shown.id;
    page.kept.put(page.shown);
    let cached = main.entries.all.borrow()[1].clone();
    assert_eq!(cached.id, entry.id);
    assert!(cached.state.is_none() && cached.own.is_none());
    drop(main);
    assert!(page.kept.has(id));
    page.kept.shelf().tidy(Instant::now() + MAX_TIME);
    assert!(!page.kept.has(id));
    assert!(weak.upgrade().is_none());
}

/// What the history knows of a document that is not there anymore.
#[derive(Default)]
pub struct Remains {
    pub title: String,
    /// What the user filled in, and how far boxes were scrolled.
    filled: Vec<Filled>,
    source: Option<Url>,
    scrolled: Vec<(Spot, [f32; 2])>,
}

impl Remains {
    pub fn titled(title: String) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self { title, ..Self::default() }))
    }
}

impl Shown {
    /// Cross-document matching is only for the same resource. File pages
    /// already support restoring an exact local path; reject opaque web origins.
    fn history_address(&self) -> Option<&Url> {
        let url = self.url.as_ref()?;
        if self.failure.is_some()
            || url.as_str().len() > 8192
            || !self.view.policies().sandbox().allows(Sandbox::SAME_ORIGIN)
        {
            return None;
        }
        if url.scheme() != "file" && !url.origin().is_tuple() {
            return None;
        }
        if let Some(scripts) = &self.scripts
            && !history_document(&scripts.world.window(&scripts.vm), url)
        {
            return None;
        }
        Some(url)
    }

    pub(super) fn matches_resource(&self, address: &Url) -> bool {
        self.history_address()
            .is_some_and(|url| url.as_str().split('#').next() == address.as_str().split('#').next())
    }

    pub(super) fn watch_old_boxes(&self) {
        self.view.watch_box_requests(!self.remains.borrow().scrolled.is_empty());
    }

    /// Notes what the history needs to know once this is gone.
    fn leave(&self) {
        let document = self.view.document.borrow();
        let root = self.view.root;
        let offsets = self.view.scrolled_boxes();
        let source = self.history_address().cloned();
        let spot = |(node, offset)| {
            source.as_ref()?;
            Some((Spot::of(&document, root, node)?, offset))
        };
        self.remains.replace(Remains {
            title: self.title.clone(),
            filled: if source.is_some() { filled(&document, root) } else { Vec::new() },
            scrolled: offsets.into_iter().filter_map(spot).collect(),
            source,
        });
    }

    /// About how much memory this takes.
    fn bytes(&self) -> usize {
        let scripts = self.scripts.as_ref().map_or(0, |scripts| scripts.vm.memory());
        scripts + self.view.document.borrow().len() * NODE_BYTES + self.view.picture_bytes()
    }

    /// Makes a document that was loaded again look as the user left it: controls
    /// once the parser is done, and again for those that scripts made by the
    /// time all is there. Boxes can be too short before that.
    pub(super) fn fill_in(&mut self, is_complete: bool, entry: Option<&super::Entry>) {
        let root = self.view.root;
        let same = self.remains.borrow().source.as_ref().is_some_and(|url| self.matches_resource(url));
        if !same {
            let mut left = self.remains.borrow_mut();
            left.filled.clear();
            left.scrolled.clear();
            self.view.watch_box_requests(false);
            return;
        }
        if !std::mem::replace(&mut self.is_filled, true) || is_complete {
            let mut controls = std::mem::take(&mut self.remains.borrow_mut().filled);
            fill_in(&mut self.view.document.borrow_mut(), root, &mut controls);
            if has_custom_state(&controls)
                && let Some(scripts) = &mut self.scripts
            {
                scripts.world.task(&mut scripts.vm, |cx| restore_custom(cx, root, &mut controls));
            }
            if !is_complete {
                self.remains.borrow_mut().filled = controls;
            }
        }
        // Form callbacks may have switched to manual scrolling or navigated.
        if !entry.is_some_and(|entry| {
            entry.place.document == self.id
                && !entry.place.manual_scroll.get()
                && self.view.is_current_entry(&entry.place.id)
                && self.matches_resource(&entry.place.url)
        }) {
            self.remains.borrow_mut().scrolled.clear();
            self.view.watch_box_requests(false);
        } else if is_complete {
            let scrolled = std::mem::take(&mut self.remains.borrow_mut().scrolled);
            for (spot, offset) in scrolled {
                let node = spot.find(&self.view.document.borrow(), root);
                if let Some(node) = node.filter(|&node| self.view.may_restore_box(node)) {
                    self.view.scroll_target(Some(node), offset, false);
                }
            }
            self.view.watch_box_requests(false);
        }
    }

    pub(super) fn wants_filling(&self) -> bool {
        let left = self.remains.borrow();
        !(left.filled.is_empty() && left.scrolled.is_empty())
    }
}
