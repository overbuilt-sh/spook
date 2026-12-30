//! Entries as scripts see them, and where navigations go.

use super::{is_active, load_state, visible};
use crate::embedder::{Entry, State as Stored};
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Tracer, Value};
use spook_net::policies::ReferrerPolicy;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use url::Url;

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationhistoryentry>
pub struct HistoryEntry {
    window: Weak<Window>,
    pub entry: RefCell<Entry>,
    pub(super) listed: Cell<bool>,
}

impl State for HistoryEntry {}

impl HistoryEntry {
    pub fn new(window: &Rc<Window>, mut entry: Entry) -> Self {
        // A retained NavigationHistoryEntry exposes only Navigation API
        // state. It must not pin a disposed entry's classic history payload.
        entry.state = None;
        Self { window: Rc::downgrade(window), entry: RefCell::new(entry), listed: Cell::new(false) }
    }

    /// The entry as it is now, unless the document is gone.
    fn now(&self) -> Option<(Rc<Window>, Entry)> {
        let window = self.window.upgrade().filter(is_active)?;
        // Only listed wrappers receive history updates. An ID can survive
        // beyond an origin boundary or reappear after this object's disposal.
        let entry = self.entry.borrow().clone();
        if entry.origin != window.origin {
            return None;
        }
        Some((window, entry))
    }

    fn index(&self) -> i32 {
        if !self.listed.get() {
            return -1;
        }
        let Some(window) = self.window.upgrade().filter(is_active) else { return -1 };
        let entries = &window.navigable.entries;
        let all = entries.all.borrow();
        let (list, _) = visible(&window, &all, entries.at.get());
        // A replacement can reuse the key, but never the entry's identity.
        let own = self.entry.borrow();
        let place = list.iter().position(|e| e.id == own.id && own.origin == window.origin);
        place.and_then(|place| i32::try_from(place).ok()).unwrap_or(-1)
    }

    fn is_same_document(&self) -> bool {
        self.now().is_some_and(|(window, entry)| entry.document == window.serial)
    }
}

fn text(cx: &mut Cx, get: impl Fn(&Entry) -> &str) -> JsResult {
    let now = cx.state::<HistoryEntry>()?.now();
    cx.new_string(now.as_ref().map_or("", |(_, entry)| get(entry)))
}

pub const ENTRY: Interface = interface("NavigationHistoryEntry").extends("EventTarget").members(&[
    Get("url", |cx| {
        let Some((window, entry)) = cx.state::<HistoryEntry>()?.now() else { return cx.new_string("") };
        // A document that tells nobody its address does not tell those after it.
        let is_hidden = entry.document != window.serial
            && matches!(entry.referrer_policy, ReferrerPolicy::NoReferrer | ReferrerPolicy::Origin);
        cx.nullable((!is_hidden).then_some(entry.url.as_str()))
    }),
    Get("key", |cx| text(cx, |entry| &entry.key)),
    Get("id", |cx| text(cx, |entry| &entry.id)),
    Get("index", |cx| Ok(cx.state::<HistoryEntry>()?.index().into())),
    Get("sameDocument", |cx| Ok(cx.state::<HistoryEntry>()?.is_same_document().into())),
    Method("getState", 0, |cx| {
        let now = cx.state::<HistoryEntry>()?.now();
        load_state(cx, now.and_then(|(_, entry)| entry.own).as_ref())
    }),
    Handler("ondispose"),
]);

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-navigationdestination-interface>
pub struct Destination {
    pub url: RefCell<Url>,
    /// The object of the entry, for a traversal.
    pub entry: Option<Value>,
    pub state: RefCell<Option<Stored>>,
    pub stays: bool,
}

impl State for Destination {
    fn trace(&self, tracer: &mut Tracer) {
        self.entry.iter().for_each(|entry| tracer.value(*entry));
    }
}

fn entry_of(cx: &mut Cx) -> JsResult<Option<Rc<HistoryEntry>>> {
    let entry = cx.state::<Destination>()?.entry;
    Ok(entry.and_then(|entry| cx.state_of::<HistoryEntry>(entry)))
}

pub const DESTINATION: Interface = interface("NavigationDestination").members(&[
    Get("url", |cx| {
        let url = cx.state::<Destination>()?.url.borrow().to_string();
        cx.new_string(&url)
    }),
    Get("key", |cx| {
        let key = entry_of(cx)?.and_then(|entry| Some(entry.now()?.1.key));
        cx.new_string(&key.unwrap_or_default())
    }),
    Get("id", |cx| {
        let id = entry_of(cx)?.and_then(|entry| Some(entry.now()?.1.id));
        cx.new_string(&id.unwrap_or_default())
    }),
    Get("index", |cx| Ok(entry_of(cx)?.map_or(-1, |entry| entry.index()).into())),
    Get("sameDocument", |cx| Ok(cx.state::<Destination>()?.stays.into())),
    Method("getState", 0, |cx| {
        let state = cx.state::<Destination>()?.state.borrow().clone();
        load_state(cx, state.as_ref())
    }),
]);
