//! <https://w3c.github.io/IndexedDB/#index-interface>

use super::store::Store;
use super::transaction::{self, Change, Op, Wanted, ask, check_active};
use super::{cursor, keys, names, range};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Schema, Source};
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// The state of an `IDBIndex`.
pub struct Index {
    store: Value,
    pub of: Rc<Store>,
    /// What it was like when it was last there.
    last: RefCell<spook_databases::Index>,
}

impl State for Index {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.store);
    }
}

pub fn object(cx: &mut Cx, store: Value, of: Rc<Store>, index: spook_databases::Index) -> JsResult {
    cx.create("IDBIndex", Index { store, of, last: RefCell::new(index) })
}

impl Index {
    fn now(&self) -> Option<spook_databases::Index> {
        self.of.now()?.index(self.last.borrow().id).cloned()
    }

    fn known(&self) -> spook_databases::Index {
        self.now().unwrap_or_else(|| self.last.borrow().clone())
    }

    fn source(&self) -> Source {
        Source { store: self.of.id(), index: Some(self.last.borrow().id) }
    }
}

fn usable(cx: &mut Cx) -> JsResult<Rc<Index>> {
    let index = cx.state::<Index>()?;
    if index.now().is_none() {
        return cx.throw("InvalidStateError", "The index or its object store was deleted");
    }
    check_active(cx, &index.of.tx)?;
    Ok(index)
}

fn get(cx: &mut Cx, wanted: Wanted) -> JsResult {
    let index = usable(cx)?;
    let range = range::convert(cx, cx.arg(0), true)?;
    ask(cx, &index.of.tx, cx.this, Op::Get(index.source(), range, wanted))
}

fn list(cx: &mut Cx, wanted: Wanted) -> JsResult {
    let index = usable(cx)?;
    let query = range::query(cx)?;
    ask(cx, &index.of.tx, cx.this, Op::List(index.source(), query, wanted))
}

fn open_cursor(cx: &mut Cx, with_values: bool) -> JsResult {
    let direction = range::direction(cx, Some(cx.arg(1)).filter(|value| !value.is_undefined()))?;
    let index = usable(cx)?;
    let range = range::convert(cx, cx.arg(0), false)?;
    cursor::open(cx, &index.of.tx, index.source(), range, direction, with_values)
}

fn rename(cx: &mut Cx) -> JsResult {
    let (name, index) = (names::units(cx, cx.arg(0))?, cx.state::<Index>()?);
    if index.of.tx.mode != transaction::Mode::Upgrade {
        return cx.throw("InvalidStateError", "Only a change of the version can do this");
    }
    let (index, source) = (usable(cx)?, index.source());
    if index.known().name == name {
        return Ok(Value::Undefined);
    }
    if index.of.now().is_some_and(|store| store.index_named(&name).is_some()) {
        return cx.throw("ConstraintError", "There is an index with this name");
    }
    index.last.borrow_mut().name.clone_from(&name);
    let rename = |schema: &mut Schema| {
        let indexes = schema.store_mut(source.store).map(|store| &mut store.indexes);
        if let Some(index) = indexes.into_iter().flatten().find(|index| Some(index.id) == source.index) {
            index.name = name;
        }
    };
    transaction::change_schema(cx, &index.of.tx, rename, |()| Change::Nothing);
    Ok(Value::Undefined)
}

pub const INDEX: Interface = interface("IDBIndex").everywhere().members(&[
    Attr(
        "name",
        |cx| {
            let name = cx.state::<Index>()?.known().name;
            Ok(names::text(cx, &name))
        },
        rename,
    ),
    Get("objectStore", |cx| Ok(cx.state::<Index>()?.store)),
    Get("keyPath", |cx| {
        let path = cx.state::<Index>()?.last.borrow().path.clone();
        keys::show_path(cx, &path)
    }),
    Get("multiEntry", |cx| Ok(cx.state::<Index>()?.last.borrow().is_multi_entry.into())),
    Get("unique", |cx| Ok(cx.state::<Index>()?.last.borrow().is_unique.into())),
    Method("get", 1, |cx| get(cx, Wanted::Value)),
    Method("getKey", 1, |cx| get(cx, Wanted::Primary)),
    Method("getAll", 0, |cx| list(cx, Wanted::Value)),
    Method("getAllKeys", 0, |cx| list(cx, Wanted::Primary)),
    Method("getAllRecords", 0, |cx| {
        let options = range::options(cx)?;
        let index = usable(cx)?;
        let query = range::query_of(cx, options)?;
        ask(cx, &index.of.tx, cx.this, Op::List(index.source(), query, Wanted::All))
    }),
    Method("count", 0, |cx| {
        let index = usable(cx)?;
        let range = range::convert(cx, cx.arg(0), false)?;
        ask(cx, &index.of.tx, cx.this, Op::Count(index.source(), range))
    }),
    Method("openCursor", 0, |cx| open_cursor(cx, true)),
    Method("openKeyCursor", 0, |cx| open_cursor(cx, false)),
]);
