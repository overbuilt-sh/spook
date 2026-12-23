//! <https://w3c.github.io/IndexedDB/#object-store-interface>

use super::transaction::{self, Change, Op, Phase, Tx, Wanted, ask, check_active, check_writable};
use super::{cursor, index, keys, names, range};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Index, KeyPath, Name, Schema, Source};
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// The state of an `IDBObjectStore`.
pub struct Store {
    pub tx: Rc<Tx>,
    /// What it was like when it was last there.
    last: RefCell<spook_databases::Store>,
    /// The indexes that scripts got from this.
    indexes: RefCell<Vec<(u32, Value)>>,
}

impl State for Store {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.tx.object.get());
        self.indexes.borrow().iter().for_each(|(_, index)| tracer.value(*index));
    }
}

/// The object for a store of a transaction, always the same one.
pub fn object(cx: &mut Cx, tx: &Rc<Tx>, id: u32) -> JsResult {
    if let Some((_, store)) = tx.stores.borrow().iter().find(|(known, _)| *known == id) {
        return Ok(*store);
    }
    let Some(last) = tx.schema().store(id).cloned() else {
        return cx.throw("NotFoundError", "There is no such object store");
    };
    let store = Store { tx: tx.clone(), last: RefCell::new(last), indexes: RefCell::default() };
    let object = cx.create("IDBObjectStore", store)?;
    tx.stores.borrow_mut().push((id, object));
    Ok(object)
}

impl Store {
    pub fn id(&self) -> u32 {
        self.last.borrow().id
    }

    /// What it is like now, unless it was deleted.
    pub fn now(&self) -> Option<spook_databases::Store> {
        self.tx.schema().store(self.id()).cloned()
    }

    fn known(&self) -> spook_databases::Store {
        let gone = || spook_databases::Store { indexes: Vec::new(), ..self.last.borrow().clone() };
        self.now().unwrap_or_else(gone)
    }

    fn source(&self) -> Source {
        Source { store: self.id(), index: None }
    }
}

/// This object's state, if the store is still there and its transaction active.
fn usable(cx: &mut Cx) -> JsResult<(Rc<Store>, spook_databases::Store)> {
    let store = cx.state::<Store>()?;
    let Some(now) = store.now() else {
        return cx.throw("InvalidStateError", "The object store was deleted");
    };
    check_active(cx, &store.tx)?;
    Ok((store, now))
}

fn usable_upgrade(cx: &mut Cx) -> JsResult<(Rc<Store>, spook_databases::Store)> {
    let store = cx.state::<Store>()?;
    if store.tx.mode != transaction::Mode::Upgrade {
        return cx.throw("InvalidStateError", "Only a change of the version can do this");
    }
    usable(cx)
}

/// <https://w3c.github.io/IndexedDB/#add-or-put>
fn put(cx: &mut Cx, overwrites: bool) -> JsResult {
    let (store, now) = usable(cx)?;
    check_writable(cx, &store.tx)?;
    let has_path = now.path != KeyPath::None;
    let given = cx.arg(1);
    if has_path && !given.is_undefined() {
        return cx.throw("DataError", "The key is in the value, and cannot be given as well");
    }
    if !has_path && !now.has_generator && given.is_undefined() {
        return cx.throw("DataError", "The key is missing");
    }
    let mut key = if given.is_undefined() { None } else { Some(keys::required(cx, given)?) };
    let value = transaction::clone(cx, &store.tx, cx.arg(0))?;
    if has_path {
        key = transaction::key_in(cx, &value, &now.path)?;
        if key.is_none() {
            let has_room = matches!(&now.path, KeyPath::One(path) if value.can_inject(path));
            if !now.has_generator || !has_room {
                return cx.throw("DataError", "The value has no key at the key path");
            }
        }
    }
    let op = Op::Put { store: now.id, value: Box::new(value), key, overwrites };
    ask(cx, &store.tx, cx.this, op)
}

fn get(cx: &mut Cx, wanted: Wanted) -> JsResult {
    let (store, _) = usable(cx)?;
    let range = range::convert(cx, cx.arg(0), true)?;
    ask(cx, &store.tx, cx.this, Op::Get(store.source(), range, wanted))
}

fn list(cx: &mut Cx, wanted: Wanted) -> JsResult {
    let (store, _) = usable(cx)?;
    let query = range::query(cx)?;
    ask(cx, &store.tx, cx.this, Op::List(store.source(), query, wanted))
}

fn open_cursor(cx: &mut Cx, with_values: bool) -> JsResult {
    let direction = range::direction(cx, Some(cx.arg(1)).filter(|value| !value.is_undefined()))?;
    let (store, _) = usable(cx)?;
    let range = range::convert(cx, cx.arg(0), false)?;
    cursor::open(cx, &store.tx, store.source(), range, direction, with_values)
}

fn rename(cx: &mut Cx) -> JsResult {
    let name = names::units(cx, cx.arg(0))?;
    let (store, now) = usable_upgrade(cx)?;
    if now.name == name {
        return Ok(Value::Undefined);
    }
    if store.tx.schema().store_named(&name).is_some() {
        return cx.throw("ConstraintError", "There is an object store with this name");
    }
    store.last.borrow_mut().name.clone_from(&name);
    let rename = |schema: &mut Schema| {
        if let Some(store) = schema.store_mut(now.id) {
            store.name = name;
        }
    };
    transaction::change_schema(cx, &store.tx, rename, |()| Change::Nothing);
    Ok(Value::Undefined)
}

fn create_index(cx: &mut Cx) -> JsResult {
    let (name, path) = (names::units(cx, cx.arg(0))?, keys::read_path(cx, cx.arg(1))?);
    let options = cx.dict(2)?;
    let is_multi_entry = cx.member_bool(options, "multiEntry")?;
    let is_unique = cx.member_bool(options, "unique")?;
    let (store, now) = usable_upgrade(cx)?;
    if now.index_named(&name).is_some() {
        return cx.throw("ConstraintError", "There is an index with this name");
    }
    if !keys::is_valid(&path) {
        return cx.throw("SyntaxError", "The key path is not valid");
    }
    if is_multi_entry && matches!(path, KeyPath::Many(_)) {
        return cx.throw("InvalidAccessError", "An index with many entries has only one key path");
    }
    let id = now.next_index;
    let add = |schema: &mut Schema| {
        if let Some(store) = schema.store_mut(now.id) {
            store.next_index += 1;
            store.indexes.push(Index { id, name, path, is_unique, is_multi_entry });
        }
    };
    transaction::change_schema(cx, &store.tx, add, |()| Change::Fill(now.id, id));
    index_object(cx, &store, id)
}

fn delete_index(cx: &mut Cx) -> JsResult {
    let name = names::units(cx, cx.arg(0))?;
    let (store, now) = usable_upgrade(cx)?;
    let Some(id) = now.index_named(&name).map(|index| index.id) else {
        return cx.throw("NotFoundError", "There is no such index");
    };
    let remove = |schema: &mut Schema| {
        if let Some(store) = schema.store_mut(now.id) {
            store.indexes.retain(|index| index.id != id);
        }
    };
    transaction::change_schema(cx, &store.tx, remove, |()| Change::WipeIndex(now.id, id));
    Ok(Value::Undefined)
}

/// The object for an index, always the same one.
fn index_object(cx: &mut Cx, store: &Rc<Store>, id: u32) -> JsResult {
    if let Some((_, index)) = store.indexes.borrow().iter().find(|(known, _)| *known == id) {
        return Ok(*index);
    }
    let Some(index) = store.now().and_then(|now| now.index(id).cloned()) else {
        return cx.throw("NotFoundError", "There is no such index");
    };
    let object = index::object(cx, cx.this, store.clone(), index)?;
    store.indexes.borrow_mut().push((id, object));
    Ok(object)
}

pub const OBJECT_STORE: Interface = interface("IDBObjectStore").everywhere().members(&[
    Attr(
        "name",
        |cx| {
            let name: Name = cx.state::<Store>()?.known().name;
            Ok(names::text(cx, &name))
        },
        rename,
    ),
    Get("keyPath", |cx| {
        let path = cx.state::<Store>()?.last.borrow().path.clone();
        keys::show_path(cx, &path)
    }),
    Get("indexNames", |cx| {
        let known = cx.state::<Store>()?.known();
        names::list(cx, known.indexes.into_iter().map(|index| index.name).collect())
    }),
    Get("transaction", |cx| Ok(cx.state::<Store>()?.tx.object.get())),
    Get("autoIncrement", |cx| Ok(cx.state::<Store>()?.last.borrow().has_generator.into())),
    Method("put", 1, |cx| put(cx, true)),
    Method("add", 1, |cx| put(cx, false)),
    Method("delete", 1, |cx| {
        let (store, now) = usable(cx)?;
        check_writable(cx, &store.tx)?;
        let range = range::convert(cx, cx.arg(0), true)?;
        ask(cx, &store.tx, cx.this, Op::Delete(now.id, range))
    }),
    Method("clear", 0, |cx| {
        let (store, now) = usable(cx)?;
        check_writable(cx, &store.tx)?;
        ask(cx, &store.tx, cx.this, Op::Clear(now.id))
    }),
    Method("get", 1, |cx| get(cx, Wanted::Value)),
    Method("getKey", 1, |cx| get(cx, Wanted::Key)),
    Method("getAll", 0, |cx| list(cx, Wanted::Value)),
    Method("getAllKeys", 0, |cx| list(cx, Wanted::Key)),
    Method("getAllRecords", 0, |cx| {
        let options = range::options(cx)?;
        let (store, _) = usable(cx)?;
        let query = range::query_of(cx, options)?;
        ask(cx, &store.tx, cx.this, Op::List(store.source(), query, Wanted::All))
    }),
    Method("count", 0, |cx| {
        let (store, _) = usable(cx)?;
        let range = range::convert(cx, cx.arg(0), false)?;
        ask(cx, &store.tx, cx.this, Op::Count(store.source(), range))
    }),
    Method("openCursor", 0, |cx| open_cursor(cx, true)),
    Method("openKeyCursor", 0, |cx| open_cursor(cx, false)),
    Method("index", 1, |cx| {
        let (name, store) = (names::units(cx, cx.arg(0))?, cx.state::<Store>()?);
        let Some(now) = store.now().filter(|_| store.tx.phase.get() != Phase::Finished) else {
            return cx.throw("InvalidStateError", "The object store is not there any more");
        };
        match now.index_named(&name) {
            Some(index) => index_object(cx, &store, index.id),
            None => cx.throw("NotFoundError", "There is no such index"),
        }
    }),
    Method("createIndex", 2, create_index),
    Method("deleteIndex", 1, delete_index),
]);
