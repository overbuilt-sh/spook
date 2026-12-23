//! <https://html.spec.whatwg.org/multipage/webstorage.html>

use crate::dom::collection::is_inherited;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use std::cell::RefCell;
use std::rc::Rc;

/// How much one origin may store, in bytes.
const QUOTA: usize = 5 * 1024 * 1024;

type Pairs = Rc<RefCell<Vec<(String, String)>>>;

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
    pairs.borrow().iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn set(cx: &mut Cx, pairs: &Pairs, key: String, value: String) -> JsResult<()> {
    let mut list = pairs.borrow_mut();
    let others = list.iter().filter(|(k, _)| *k != key).map(|(k, v)| k.len() + v.len()).sum::<usize>();
    if others + key.len() + value.len() > QUOTA {
        return cx.throw("QuotaExceededError", "The storage is full");
    }
    match list.iter_mut().find(|(k, _)| *k == key) {
        Some((_, known)) => *known = value,
        None => list.push((key, value)),
    }
    Ok(())
}

pub const STORAGE: Interface = interface("Storage").class(|| Rc::new(Names)).members(&[
    Get("length", |cx| Ok(pairs(cx)?.borrow().len().into())),
    Method("key", 1, |cx| {
        let (index, pairs) = (cx.ulong(0)?, pairs(cx)?);
        let key = pairs.borrow().get(index as usize).map(|(key, _)| key.clone());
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
        pairs.borrow_mut().retain(|(k, _)| *k != key);
        Ok(Value::Undefined)
    }),
    Method("clear", 0, |cx| {
        pairs(cx)?.borrow_mut().clear();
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
        pairs.borrow_mut().retain(|(k, _)| *k != name);
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let Some(area) = cx.state_of::<Area>(object.into()) else { return Ok(Vec::new()) };
        let names: Vec<String> = area.0.borrow().iter().map(|(key, _)| key.clone()).collect();
        Ok(names.iter().map(|name| cx.vm.key(name)).collect())
    }
}
