//! <https://html.spec.whatwg.org/multipage/webstorage.html>

use crate::dom::collection::is_inherited;
use crate::dom::events;
use crate::html::structured_clone::Text;
use crate::post::Post;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::Window;
use crate::world::World;
use indexmap::IndexMap;
use spook_js::{Flags, HostClass, JsResult, JsString, ObjectId, PropertyKey, Value, Vm};
use spook_net::record;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

/// How much one origin may store, in UTF-16 code units.
const QUOTA: usize = 5 * 1024 * 1024;

type Pairs = IndexMap<JsString, JsString>;

/// The names and values that one origin stored.
pub struct StorageArea {
    /// Tells areas apart, as those of one origin differ from tab to tab.
    id: u64,
    pairs: RefCell<Pairs>,
    /// How long all names and values are together.
    size: Cell<usize>,
    /// Goes up with every change.
    version: Cell<u64>,
}

/// The `sessionStorage` of a tab or window, by origin.
#[derive(Default)]
pub struct SessionAreas {
    areas: RefCell<HashMap<String, Rc<StorageArea>>>,
    /// Those of windows that this one opened.
    opened: RefCell<Vec<Weak<Self>>>,
}

impl SessionAreas {
    pub fn get(&self, key: &str) -> Rc<StorageArea> {
        self.areas.borrow_mut().entry(key.to_owned()).or_default().clone()
    }

    /// What a window starts with that this one opens:
    /// <https://storage.spec.whatwg.org/#copy-a-storage-shed>
    pub fn open(&self, has_opener: bool) -> Rc<Self> {
        let copy = |(key, area): (&String, &Rc<StorageArea>)| {
            (key.clone(), Rc::new(StorageArea::new(area.pairs.borrow().clone())))
        };
        let areas = self.areas.borrow().iter().filter(|_| has_opener).map(copy).collect();
        let new = Rc::new(Self { areas: RefCell::new(areas), opened: RefCell::default() });
        let mut opened = self.opened.borrow_mut();
        opened.retain(|areas| areas.strong_count() > 0);
        opened.push(Rc::downgrade(&new));
        new
    }

    /// What is in there, by key, as [`StorageArea::to_text`] writes it.
    pub fn saved(&self) -> Vec<(String, String)> {
        let areas = self.areas.borrow();
        let used = areas.iter().filter(|(_, area)| area.size.get() > 0);
        used.map(|(key, area)| (key.clone(), area.to_text())).collect()
    }

    /// Takes in what another process had of the same tab.
    pub fn fill(&self, saved: Vec<(String, String)>) {
        let read = |(key, text): (String, String)| (key, Rc::new(StorageArea::from_text(&text)));
        self.areas.borrow_mut().extend(saved.into_iter().map(read));
    }

    /// Empties the areas whose key is asked for.
    pub fn clear(&self, is_unwanted: &dyn Fn(&str) -> bool) {
        for (key, area) in self.areas.borrow().iter() {
            if is_unwanted(key) {
                area.clear();
            }
        }
        let opened: Vec<Rc<Self>> = self.opened.borrow().iter().filter_map(Weak::upgrade).collect();
        opened.iter().for_each(|areas| areas.clear(is_unwanted));
    }
}

impl Default for StorageArea {
    fn default() -> Self {
        Self::new(Pairs::new())
    }
}

/// Something that happened to an area, for other windows.
struct Change {
    /// None if everything went.
    key: Option<JsString>,
    old: Option<JsString>,
    new: Option<JsString>,
}

impl StorageArea {
    fn new(pairs: Pairs) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let size = Cell::new(pairs.iter().map(|(key, value)| key.len() + value.len()).sum());
        Self { id, pairs: RefCell::new(pairs), size, version: Cell::new(0) }
    }

    /// Reads what [`Self::to_text`] wrote.
    pub fn from_text(text: &str) -> Self {
        let pair = |line| <[Vec<u16>; 2]>::try_from(record::read_units(line)).ok();
        let pairs = text.lines().filter_map(pair);
        Self::new(pairs.map(|pair| pair.map(|units| JsString::from_units(&units)).into()).collect())
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (key, value) in self.pairs.borrow().iter() {
            record::write_units(&mut text, [key.units(), value.units()]);
        }
        text
    }

    pub fn version(&self) -> u64 {
        self.version.get()
    }

    /// How much this takes, in bytes.
    pub fn bytes(&self) -> usize {
        self.size.get() * 2
    }

    fn get(&self, key: &JsString) -> Option<JsString> {
        self.pairs.borrow().get(key).cloned()
    }

    fn change(&self, change: impl FnOnce(&mut Pairs)) {
        self.version.set(self.version.get() + 1);
        change(&mut self.pairs.borrow_mut());
    }

    /// Returns what changed, if anything did, or that there is no room.
    fn set(&self, key: JsString, value: JsString) -> Result<Option<Change>, ()> {
        let old = self.get(&key);
        if old.as_ref() == Some(&value) {
            return Ok(None);
        }
        let before = old.as_ref().map_or(0, |old| key.len() + old.len());
        let size = self.size.get() - before + key.len() + value.len();
        // What gets smaller always fits.
        if size > QUOTA && size > self.size.get() {
            return Err(());
        }
        self.size.set(size);
        self.change(|pairs| _ = pairs.insert(key.clone(), value.clone()));
        Ok(Some(Change { key: Some(key), old, new: Some(value) }))
    }

    fn remove(&self, key: JsString) -> Option<Change> {
        let old = self.get(&key)?;
        self.size.set(self.size.get() - key.len() - old.len());
        self.change(|pairs| _ = pairs.shift_remove(&key));
        Some(Change { key: Some(key), old: Some(old), new: None })
    }

    /// Returns whether there was anything.
    pub fn clear(&self) -> bool {
        let had_any = !self.pairs.borrow().is_empty();
        if had_any {
            self.size.set(0);
            self.change(Pairs::clear);
        }
        had_any
    }
}

/// The state of a `Storage`.
struct Area {
    area: Rc<StorageArea>,
    /// The realm of its window, which hears nothing of its own changes.
    realm: u32,
    /// None if this is `sessionStorage`.
    local_key: Option<String>,
}
impl State for Area {}

/// `window.localStorage` and `window.sessionStorage`
pub fn area(cx: &mut Cx, is_session: bool) -> JsResult {
    let name = if is_session { "sessionStorage" } else { "localStorage" };
    let window = cx.window();
    let Some(key) = window.storage_key() else {
        return cx.throw("SecurityError", "This document has no origin to store anything for");
    };
    cx.cached(name, |cx| {
        let area = if is_session {
            window.navigable.session_areas(&cx.world).get(&key)
        } else {
            window.view.local_storage(&key)
        };
        let local_key = (!is_session).then_some(key);
        cx.create("Storage", Area { area, realm: window.realm, local_key })
    })
}

/// <https://html.spec.whatwg.org/multipage/webstorage.html#concept-storage-broadcast>
fn tell(world: &Rc<World>, own: &Area, change: Change) {
    let window = world.window_of(own.realm);
    let url = world.info(window.document.get()).url.borrow().to_string();
    let texts = [change.key, change.old, change.new].map(|text| text.map(Text::from));
    let (area, realm) = (own.area.id, own.realm);
    let letter = |local_key: Option<String>, realm: Option<u32>| {
        let (texts, url) = (texts.clone(), url.clone());
        move |world: &Rc<World>, _: &mut Vm| {
            let has_area = |window: &Rc<Window>| match &local_key {
                Some(key) => window.storage_key().as_ref() == Some(key),
                None => {
                    let key = window.storage_key();
                    key.is_some_and(|key| window.navigable.session_areas(world).get(&key).id == area)
                }
            };
            for window in world.open_windows() {
                if Some(window.realm) != realm && has_area(&window) {
                    let (texts, url, is_session) = (texts.clone(), url.clone(), local_key.is_none());
                    world.queue_for(Some(&window), Vec::new(), move |cx, _| {
                        fire(cx, &texts, &url, is_session);
                    });
                }
            }
        }
    };
    world.post.send(letter(own.local_key.clone(), Some(realm)));
    if own.local_key.is_some() {
        let is_other = |post: &std::sync::Arc<Post>| !std::sync::Arc::ptr_eq(post, &world.post);
        for post in window.view.posts().into_iter().filter(is_other) {
            post.send_if_awake(letter(own.local_key.clone(), None));
        }
    }
}

fn fire(cx: &mut Cx, texts: &[Option<Text>; 3], url: &str, is_session: bool) {
    // The window has only one object for each area.
    let window = cx.window();
    cx.this = window.this.into();
    let Ok(area) = area(cx, is_session) else { return };
    let texts = texts.each_ref().map(|text| match text {
        Some(text) => cx.vm.new_js_string(text.make()),
        None => Value::Null,
    });
    let url = cx.vm.new_string(url);
    let names = ["key", "oldValue", "newValue"];
    let mut fields = vec![("url", url), ("storageArea", area)];
    fields.extend(names.into_iter().zip(texts));
    let event = events::create(cx, "StorageEvent", "storage", [false; 3], &fields);
    events::dispatch(cx, window.this.into(), event);
}

fn js_string(cx: &mut Cx, index: usize) -> JsResult<JsString> {
    let value = cx.arg(index);
    cx.vm.to_js_string(value)
}

fn nullable(cx: &mut Cx, text: Option<JsString>) -> JsResult {
    Ok(text.map_or(Value::Null, |text| cx.vm.new_js_string(text)))
}

fn set(cx: &mut Cx, own: &Area, key: JsString, value: JsString) -> JsResult<()> {
    match own.area.set(key, value) {
        Ok(change) => change.into_iter().for_each(|change| tell(&cx.world, own, change)),
        Err(()) => return cx.throw("QuotaExceededError", "The storage is full"),
    }
    Ok(())
}

fn remove(cx: &Cx, own: &Area, key: JsString) {
    if let Some(change) = own.area.remove(key) {
        tell(&cx.world, own, change);
    }
}

pub const STORAGE: Interface = interface("Storage").class(|| Rc::new(Names)).members(&[
    Get("length", |cx| Ok(cx.state::<Area>()?.area.pairs.borrow().len().into())),
    Method("key", 1, |cx| {
        let (index, own) = (cx.ulong(0)?, cx.state::<Area>()?);
        let key = own.area.pairs.borrow().get_index(index as usize).map(|(key, _)| key.clone());
        nullable(cx, key)
    }),
    Method("getItem", 1, |cx| {
        let (key, own) = (js_string(cx, 0)?, cx.state::<Area>()?);
        nullable(cx, own.area.get(&key))
    }),
    Method("setItem", 2, |cx| {
        let (key, value, own) = (js_string(cx, 0)?, js_string(cx, 1)?, cx.state::<Area>()?);
        set(cx, &own, key, value)?;
        Ok(Value::Undefined)
    }),
    Method("removeItem", 1, |cx| {
        let (key, own) = (js_string(cx, 0)?, cx.state::<Area>()?);
        remove(cx, &own, key);
        Ok(Value::Undefined)
    }),
    Method("clear", 0, |cx| {
        let own = cx.state::<Area>()?;
        if own.area.clear() {
            tell(&cx.world, &own, Change { key: None, old: None, new: None });
        }
        Ok(Value::Undefined)
    }),
]);

struct Names;

fn open(vm: &mut Vm, object: ObjectId, key: PropertyKey) -> Option<(Cx<'_>, Rc<Area>, JsString)> {
    if vm.is_symbol(key) {
        return None;
    }
    let world = world_of(vm)?;
    let name = vm.key_name(key);
    let cx = Cx::new(vm, &world);
    let own = cx.state_of::<Area>(object.into())?;
    Some((cx, own, name))
}

impl HostClass for Names {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some((cx, own, name)) = open(vm, object, key) else { return Ok(None) };
        let Some(value) = own.area.get(&name).filter(|_| !is_inherited(cx.vm, object, key)) else {
            return Ok(None);
        };
        Ok(Some((cx.vm.new_js_string(value), Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let Some((mut cx, own, name)) = open(vm, object, key) else { return Ok(None) };
        let value = cx.vm.to_js_string(value)?;
        set(&mut cx, &own, name, value)?;
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        let Some((cx, own, name)) = open(vm, object, key) else { return Ok(None) };
        if own.area.get(&name).is_none() {
            return Ok(None);
        }
        remove(&cx, &own, name);
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let Some(own) = cx.state_of::<Area>(object.into()) else { return Ok(Vec::new()) };
        let names: Vec<JsString> = own.area.pairs.borrow().keys().cloned().collect();
        Ok(names.iter().map(|name| cx.vm.js_key(name)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_can_be_saved() {
        let area = StorageArea::default();
        let odd = JsString::from_units(&[0x61, 0xD800, 0x5C, 0x0A, 0xD83C, 0xDF4D]);
        assert!(area.set(odd.clone(), "\t\\u".into()).is_ok());
        assert!(area.set("b".into(), JsString::empty()).is_ok());
        let text = area.to_text();
        assert_eq!(text.lines().count(), 2);
        let restored = StorageArea::from_text(&text);
        assert!(restored.get(&odd).is_some_and(|value| value.is("\t\\u")));
        assert_eq!((restored.bytes(), restored.to_text()), (area.bytes(), text));
    }

    #[test]
    fn areas_have_a_limit() {
        let area = StorageArea::default();
        let long = || JsString::from("a".repeat(QUOTA - 1).as_str());
        assert!(area.set("a".into(), long()).is_ok_and(|change| change.is_some()));
        assert!(area.set("a".into(), long()).is_ok_and(|change| change.is_none()));
        assert!(area.set("b".into(), JsString::empty()).is_err());
        assert!(area.remove("a".into()).is_some());
        assert!(area.set("b".into(), JsString::empty()).is_ok());
        assert_eq!(area.bytes(), 2);
    }
}
