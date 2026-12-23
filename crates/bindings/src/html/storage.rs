//! <https://html.spec.whatwg.org/multipage/webstorage.html>

use crate::dom::collection::is_inherited;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How much one origin may store, in bytes.
const QUOTA: usize = 5 * 1024 * 1024;

/// The names and values that one origin stored.
#[derive(Default)]
pub struct StorageArea {
    pub pairs: RefCell<Vec<(String, String)>>,
    /// Goes up with every change.
    pub version: Cell<u64>,
}

impl StorageArea {
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        Self { pairs: RefCell::new(pairs), version: Cell::new(0) }
    }

    fn change<T>(&self, change: impl FnOnce(&mut Vec<(String, String)>) -> T) -> T {
        self.version.set(self.version.get() + 1);
        change(&mut self.pairs.borrow_mut())
    }
}

type Pairs = Rc<StorageArea>;

struct Area(Pairs);
impl State for Area {}

pub fn area(cx: &mut Cx, session: bool) -> JsResult {
    let name = if session { "sessionStorage" } else { "localStorage" };
    cx.cached(name, |cx| {
        let document = cx.world.window(cx.vm).document.get();
        let origin = cx.world.info(document).url.borrow().origin();
        if !origin.is_tuple() {
            return cx.throw("SecurityError", "This document has no origin to store anything for");
        }
        let pairs = cx.world.embedder.storage(&origin.ascii_serialization(), session);
        cx.create("Storage", Area(pairs))
    })
}

fn pairs(cx: &mut Cx) -> JsResult<Pairs> {
    Ok(cx.state::<Area>()?.0.clone())
}

fn get(pairs: &Pairs, key: &str) -> Option<String> {
    pairs.pairs.borrow().iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn set(cx: &mut Cx, pairs: &Pairs, key: String, value: String) -> JsResult<()> {
    let list = pairs.pairs.borrow();
    let others = list.iter().filter(|(k, _)| *k != key).map(|(k, v)| k.len() + v.len()).sum::<usize>();
    if others + key.len() + value.len() > QUOTA {
        return cx.throw("QuotaExceededError", "The storage is full");
    }
    drop(list);
    pairs.change(|list| match list.iter_mut().find(|(k, _)| *k == key) {
        Some((_, known)) => *known = value,
        None => list.push((key, value)),
    });
    Ok(())
}

pub const STORAGE: Interface = interface("Storage").class(|| Rc::new(Names)).members(&[
    Get("length", |cx| Ok(pairs(cx)?.pairs.borrow().len().into())),
    Method("key", 1, |cx| {
        let (index, pairs) = (cx.ulong(0)?, pairs(cx)?);
        let key = pairs.pairs.borrow().get(index as usize).map(|(key, _)| key.clone());
        cx.nullable(key.as_deref())
    }),
    Method("getItem", 1, |cx| {
        let (key, pairs) = (cx.string(0)?, pairs(cx)?);
        cx.nullable(get(&pairs, &key).as_deref())
    }),
    Method("setItem", 2, |cx| {
        let (key, value, pairs) = (cx.string(0)?, cx.string(1)?, pairs(cx)?);
        set(cx, &pairs, key, value)?;
        Ok(Value::Undefined)
    }),
    Method("removeItem", 1, |cx| {
        let (key, pairs) = (cx.string(0)?, pairs(cx)?);
        pairs.change(|list| list.retain(|(k, _)| *k != key));
        Ok(Value::Undefined)
    }),
    Method("clear", 0, |cx| {
        pairs(cx)?.change(Vec::clear);
        Ok(Value::Undefined)
    }),
]);

struct Names;

fn open(vm: &mut Vm, object: ObjectId, key: PropertyKey) -> Option<(Cx<'_>, Pairs, String)> {
    if vm.is_symbol(key) {
        return None;
    }
    let world = world_of(vm)?;
    let name = vm.key_name(key).to_string();
    let cx = Cx::new(vm, &world);
    let pairs = cx.state_of::<Area>(object.into())?.0.clone();
    Some((cx, pairs, name))
}

impl HostClass for Names {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some((cx, pairs, name)) = open(vm, object, key) else { return Ok(None) };
        let Some(value) = get(&pairs, &name).filter(|_| !is_inherited(cx.vm, object, key)) else {
            return Ok(None);
        };
        Ok(Some((cx.vm.new_string(&value), Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let Some((mut cx, pairs, name)) = open(vm, object, key) else { return Ok(None) };
        let value = cx.text(value)?;
        set(&mut cx, &pairs, name, value)?;
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        let Some((_, pairs, name)) = open(vm, object, key) else { return Ok(None) };
        if get(&pairs, &name).is_none() {
            return Ok(None);
        }
        pairs.change(|list| list.retain(|(k, _)| *k != name));
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let Some(area) = cx.state_of::<Area>(object.into()) else { return Ok(Vec::new()) };
        let names: Vec<String> = area.0.pairs.borrow().iter().map(|(key, _)| key.clone()).collect();
        Ok(names.iter().map(|name| cx.vm.key(name)).collect())
    }
}
