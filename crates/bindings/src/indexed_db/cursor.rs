//! <https://w3c.github.io/IndexedDB/#cursor-interface>

use super::keys;
use super::request::Request;
use super::transaction::{self, Op, Tx, ask, ask_again, check_active, check_writable};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Direction, Entry, Error, Key, KeyPath, Range, Source, Transaction};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The state of an `IDBCursor`.
struct Cursor {
    tx: Rc<Tx>,
    /// The object that it goes through, and what that is.
    source: Value,
    of: Source,
    range: Range,
    direction: Direction,
    with_values: bool,
    request: Cell<Value>,
    /// The key of the record that it is at, and that in the store.
    position: RefCell<Option<(Key, Key)>>,
    /// Whether it is at a record, and not on its way to the next one.
    has_value: Cell<bool>,
    key: Cell<Value>,
    primary: Cell<Value>,
    value: Cell<Value>,
}

impl State for Cursor {
    fn trace(&self, tracer: &mut Tracer) {
        let own = [self.request.get(), self.key.get(), self.primary.get(), self.value.get()];
        own.into_iter().chain([self.source, self.tx.object.get()]).for_each(|value| tracer.value(value));
    }
}

/// Where a cursor should go.
pub struct Step {
    pub cursor: Value,
    count: u32,
    /// Not before this key, and this one in the store.
    target: Option<(Key, Option<Key>)>,
}

pub fn open(
    cx: &mut Cx,
    tx: &Rc<Tx>,
    of: Source,
    range: Range,
    direction: Direction,
    with_values: bool,
) -> JsResult {
    let cursor = Cursor {
        tx: tx.clone(),
        source: cx.this,
        of,
        range,
        direction,
        with_values,
        request: Cell::default(),
        position: RefCell::default(),
        has_value: Cell::new(false),
        key: Cell::default(),
        primary: Cell::default(),
        value: Cell::default(),
    };
    let interface = if with_values { "IDBCursorWithValue" } else { "IDBCursor" };
    let object = cx.in_realm(tx.realm, |cx| cx.create(interface, cursor))?;
    let request = ask(cx, tx, cx.this, Op::Step(Step { cursor: object, count: 1, target: None }))?;
    if let Some(cursor) = cx.state_of::<Cursor>(object) {
        cursor.request.set(request);
    }
    Ok(request)
}

/// Finds the next record: <https://w3c.github.io/IndexedDB/#iterate-a-cursor>
pub fn go(cx: &Cx, data: &Transaction, step: &Step) -> Result<Option<Entry>, Error> {
    let Some(cursor) = cx.state_of::<Cursor>(step.cursor) else { return Ok(None) };
    let mut position = cursor.position.borrow_mut();
    let mut found = None;
    for left in (0..step.count).rev() {
        let from = position.as_ref().map(|(key, primary)| (key, primary));
        let target = step.target.as_ref().map(|(key, primary)| (key, primary.as_ref()));
        let with_value = cursor.with_values && left == 0;
        found = data.next(cursor.of, &cursor.range, cursor.direction, from, target, with_value)?;
        let Some(entry) = &found else { break };
        *position = Some((entry.key.clone(), entry.primary.clone()));
    }
    Ok(found)
}

/// Shows a cursor the record that was found, and is what its request results in.
pub fn show(cx: &mut Cx, object: Value, entry: Option<Entry>) -> JsResult {
    let Some(cursor) = cx.state_of::<Cursor>(object) else { return Ok(Value::Null) };
    let Some(entry) = entry else {
        [&cursor.key, &cursor.primary, &cursor.value].iter().for_each(|cell| cell.set(Value::Undefined));
        return Ok(Value::Null);
    };
    cursor.key.set(keys::value(cx, &entry.key)?);
    let is_store = cursor.of.index.is_none();
    cursor.primary.set(if is_store { cursor.key.get() } else { keys::value(cx, &entry.primary)? });
    if cursor.with_values {
        cursor.value.set(transaction::load(cx, &entry.value)?);
    }
    cursor.has_value.set(true);
    Ok(object)
}

/// This object's state, if its transaction is active and its source there.
fn usable(cx: &mut Cx) -> JsResult<Rc<Cursor>> {
    let cursor = cx.state::<Cursor>()?;
    check_active(cx, &cursor.tx)?;
    if store_of(&cursor).is_none() {
        return cx.throw("InvalidStateError", "The source of the cursor was deleted");
    }
    Ok(cursor)
}

/// The store that a cursor goes through, unless that or the index is gone.
fn store_of(cursor: &Cursor) -> Option<spook_databases::Store> {
    let store = cursor.tx.schema().store(cursor.of.store).cloned()?;
    cursor.of.index.is_none_or(|index| store.index(index).is_some()).then_some(store)
}

fn check_value(cx: &mut Cx, cursor: &Cursor) -> JsResult<(Key, Key)> {
    match cursor.position.borrow().clone().filter(|_| cursor.has_value.get()) {
        Some(position) => Ok(position),
        None => cx.throw("InvalidStateError", "The cursor is not at a record"),
    }
}

fn step(cx: &mut Cx, cursor: &Cursor, count: u32, target: Option<(Key, Option<Key>)>) -> JsResult {
    check_active(cx, &cursor.tx)?;
    cursor.has_value.set(false);
    if let Some(request) = cx.state_of::<Request>(cursor.request.get()) {
        request.is_done.set(false);
    }
    let op = Op::Step(Step { cursor: cx.this, count, target });
    ask_again(cx, &cursor.tx, cursor.request.get(), op)?;
    Ok(Value::Undefined)
}

/// Whether a key comes after another in the direction of a cursor.
fn is_after(cursor: &Cursor, key: &Key, other: &Key) -> std::cmp::Ordering {
    let order = key.to_bytes().cmp(&other.to_bytes());
    if cursor.direction.is_back() { order.reverse() } else { order }
}

fn advance(cx: &mut Cx) -> JsResult {
    let count = cx.whole(cx.arg(0))?;
    let Some(count) = u32::try_from(count).ok().filter(|count| *count > 0) else {
        return cx.type_error("The count is out of range");
    };
    let cursor = usable(cx)?;
    check_value(cx, &cursor)?;
    step(cx, &cursor, count, None)
}

fn go_on(cx: &mut Cx) -> JsResult {
    let cursor = usable(cx)?;
    let (position, _) = check_value(cx, &cursor)?;
    if !cx.has(0) {
        return step(cx, &cursor, 1, None);
    }
    let key = keys::required(cx, cx.arg(0))?;
    if is_after(&cursor, &key, &position).is_le() {
        return cx.throw("DataError", "The cursor is past this key");
    }
    step(cx, &cursor, 1, Some((key, None)))
}

fn continue_primary(cx: &mut Cx) -> JsResult {
    let cursor = usable(cx)?;
    if cursor.of.index.is_none() || cursor.direction.is_unique() {
        return cx.throw("InvalidAccessError", "Only cursors through all entries of an index can do this");
    }
    let (position, in_store) = check_value(cx, &cursor)?;
    let (key, primary) = (keys::required(cx, cx.arg(0))?, keys::required(cx, cx.arg(1))?);
    let order = is_after(&cursor, &key, &position).then_with(|| is_after(&cursor, &primary, &in_store));
    if order.is_le() {
        return cx.throw("DataError", "The cursor is past this key");
    }
    step(cx, &cursor, 1, Some((key, Some(primary))))
}

/// What `update()` and `delete()` check first. Returns the store as well as
/// the key there.
fn writable(cx: &mut Cx) -> JsResult<(Rc<Cursor>, spook_databases::Store, Key)> {
    let cursor = cx.state::<Cursor>()?;
    check_active(cx, &cursor.tx)?;
    check_writable(cx, &cursor.tx)?;
    let Some(store) = store_of(&cursor) else {
        return cx.throw("InvalidStateError", "The source of the cursor was deleted");
    };
    let (_, primary) = check_value(cx, &cursor)?;
    if !cursor.with_values {
        return cx.throw("InvalidStateError", "The cursor has only keys");
    }
    Ok((cursor, store, primary))
}

fn update(cx: &mut Cx) -> JsResult {
    let (cursor, store, primary) = writable(cx)?;
    let value = transaction::clone(cx, &cursor.tx, cx.arg(0))?;
    if store.path != KeyPath::None && transaction::key_in(cx, &value, &store.path)? != Some(primary.clone()) {
        return cx.throw("DataError", "The value has another key than the record");
    }
    let op = Op::Put { store: store.id, value: Box::new(value), key: Some(primary), overwrites: true };
    ask(cx, &cursor.tx, cx.this, op)
}

pub const CURSOR: Interface = interface("IDBCursor").everywhere().members(&[
    Get("source", |cx| Ok(cx.state::<Cursor>()?.source)),
    Get("direction", |cx| {
        let direction = match cx.state::<Cursor>()?.direction {
            Direction::Next => "next",
            Direction::NextUnique => "nextunique",
            Direction::Prev => "prev",
            Direction::PrevUnique => "prevunique",
        };
        cx.new_string(direction)
    }),
    Get("key", |cx| Ok(cx.state::<Cursor>()?.key.get())),
    Get("primaryKey", |cx| Ok(cx.state::<Cursor>()?.primary.get())),
    Get("request", |cx| Ok(cx.state::<Cursor>()?.request.get())),
    Method("advance", 1, advance),
    Method("continue", 0, go_on),
    Method("continuePrimaryKey", 2, continue_primary),
    Method("update", 1, update),
    Method("delete", 0, |cx| {
        let (cursor, store, primary) = writable(cx)?;
        ask(cx, &cursor.tx, cx.this, Op::Delete(store.id, Range::only(primary)))
    }),
]);

pub const CURSOR_WITH_VALUE: Interface = interface("IDBCursorWithValue")
    .everywhere()
    .extends("IDBCursor")
    .members(&[Get("value", |cx| Ok(cx.state::<Cursor>()?.value.get()))]);

/// The state of an `IDBRecord`.
struct Record([Value; 3]);

impl State for Record {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.iter().for_each(|value| tracer.value(*value));
    }
}

pub fn record(cx: &mut Cx, entry: &Entry) -> JsResult {
    let (key, primary) = (keys::value(cx, &entry.key)?, keys::value(cx, &entry.primary)?);
    let value = transaction::load(cx, &entry.value)?;
    cx.create("IDBRecord", Record([key, primary, value]))
}

pub const RECORD: Interface = interface("IDBRecord").everywhere().members(&[
    Get("key", |cx| Ok(cx.state::<Record>()?.0[0])),
    Get("primaryKey", |cx| Ok(cx.state::<Record>()?.0[1])),
    Get("value", |cx| Ok(cx.state::<Record>()?.0[2])),
]);
