//! <https://w3c.github.io/IndexedDB/#transaction>

use super::cursor::{self, Step};
use super::database::Connection;
use super::names;
use super::request::{self, Request};
use super::store;
use crate::dom::events;
use crate::html::structured_clone::{Found, Stored};
use crate::jobs;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Entry, Key, KeyPath, Name, Range, Schema, Source, Transaction};
use spook_js::{JsResult, Tracer, Value};
use spook_net::Contents;
use spook_storage::QUOTA;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

pub use spook_databases::Mode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Takes requests.
    Active,
    Inactive,
    /// Takes no more requests, but may still work on some.
    Committing,
    Finished,
}

/// Which parts of records a request wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    Key,
    /// Of an index, the key in the store.
    Primary,
    Value,
    All,
}

/// Something to do in a transaction, in order.
pub enum Op {
    /// Stores and indexes are different from here on.
    Schema(Arc<Schema>, Change),
    Put {
        store: u32,
        value: Box<Stored>,
        /// Nothing if it has to be made up.
        key: Option<Key>,
        overwrites: bool,
    },
    Delete(u32, Range),
    Clear(u32),
    Get(Source, Range, Wanted),
    List(Source, super::range::Query, Wanted),
    Count(Source, Range),
    Step(Step),
    /// Something that turned out to be impossible.
    Fail(Fault),
}

/// What a change of the schema does to records.
pub enum Change {
    Nothing,
    WipeStore(u32),
    WipeIndex(u32, u32),
    /// An index of a store is new.
    Fill(u32, u32),
}

/// What a request found.
enum Answer {
    Nothing,
    Key(Key),
    Count(u32),
    One(Option<Entry>, Wanted),
    Many(Vec<Entry>, Wanted),
    Cursor(Value, Option<Entry>),
}

/// The name and message of an exception.
type Fault = (&'static str, String);

struct Job {
    /// Undefined if no script waits for this.
    request: Value,
    op: Op,
}

/// The state of an `IDBTransaction`.
pub struct Tx {
    /// Its number for the databases, and that for this world.
    pub id: Cell<u64>,
    listener: u64,
    pub realm: u32,
    pub object: Cell<Value>,
    database: Value,
    pub connection: Rc<Connection>,
    pub mode: Mode,
    durability: &'static str,
    /// The stores that it uses, by name and number.
    scope: Vec<(Name, u32)>,
    pub phase: Cell<Phase>,
    /// Set once it started.
    data: RefCell<Option<Transaction>>,
    /// How much there was when it started.
    size: Cell<u64>,
    jobs: RefCell<VecDeque<Job>>,
    /// Whether a task for the next job is on its way.
    is_scheduled: Cell<bool>,
    error: Cell<Value>,
    /// The stores that scripts got from this.
    pub stores: RefCell<Vec<(u32, Value)>>,
    /// If this changes the version, the request for that and what there was.
    upgrade: Option<(Value, Arc<Schema>)>,
}

impl State for Tx {
    fn trace(&self, tracer: &mut Tracer) {
        [self.object.get(), self.database, self.error.get()].into_iter().for_each(|v| tracer.value(v));
        self.jobs.borrow().iter().for_each(|job| {
            tracer.value(job.request);
            if let Op::Step(step) = &job.op {
                tracer.value(step.cursor);
            }
        });
        self.stores.borrow().iter().for_each(|(_, store)| tracer.value(*store));
        if let Some((request, _)) = &self.upgrade {
            tracer.value(*request);
        }
    }

    fn event_parent(&self) -> Option<Value> {
        Some(self.database)
    }
}

/// What a new transaction is for.
pub struct Plan {
    pub database: Value,
    pub mode: Mode,
    pub durability: &'static str,
    pub scope: Vec<(Name, u32)>,
    pub upgrade: Option<(Value, Arc<Schema>)>,
}

/// Makes the object, and has the world remember it.
pub fn create(cx: &mut Cx, connection: Rc<Connection>, plan: Plan) -> JsResult<Rc<Tx>> {
    let is_upgrade = plan.upgrade.is_some();
    let listener = cx.world.next_id();
    let object = cx.create(
        "IDBTransaction",
        Tx {
            id: Cell::new(0),
            listener,
            realm: cx.window().realm,
            object: Cell::default(),
            database: plan.database,
            connection,
            mode: plan.mode,
            durability: plan.durability,
            scope: plan.scope,
            phase: Cell::new(if is_upgrade { Phase::Inactive } else { Phase::Active }),
            data: RefCell::default(),
            size: Cell::new(0),
            jobs: RefCell::default(),
            is_scheduled: Cell::new(false),
            error: Cell::new(Value::Null),
            stores: RefCell::default(),
            upgrade: plan.upgrade,
        },
    )?;
    let Some(tx) = cx.state_of::<Tx>(object) else { return cx.type_error("There is no transaction") };
    tx.object.set(object);
    cx.world.databases.add_transaction(listener, tx.clone());
    Ok(tx)
}

/// Asks the databases for a transaction, which stays active until the script ends.
pub fn begin(cx: &Cx, tx: &Rc<Tx>) {
    let held = &tx.connection.held;
    let listener = super::live::listener(&cx.world, tx.listener);
    let stores = tx.scope.iter().map(|(_, id)| *id).collect();
    tx.id.set(held.origin.begin(&held.name, held.id, tx.mode, stores, listener));
    cx.world.databases.fresh.borrow_mut().push(tx.clone());
}

/// What the running script began is not active any more after it:
/// <https://w3c.github.io/IndexedDB/#cleanup-indexed-database-transactions>
pub fn deactivate(cx: &mut Cx) {
    if cx.world.databases.fresh.borrow().is_empty() {
        return;
    }
    for tx in cx.world.databases.fresh.take() {
        if tx.phase.get() == Phase::Active {
            tx.phase.set(Phase::Inactive);
        }
        go_on(cx, &tx);
    }
}

/// It is the turn of a transaction.
pub fn start(cx: &mut Cx, tx: &Rc<Tx>) {
    if tx.phase.get() == Phase::Finished {
        return;
    }
    let held = &tx.connection.held;
    let schema = match &tx.upgrade {
        Some((_, old)) => old.clone(),
        None => tx.connection.schema.borrow().clone(),
    };
    // Everything that a site stores has the same limit.
    let window = cx.world.window_of(tx.realm);
    let others = window.storage_key().map_or(0, |key| window.view.stores().beside_databases(&key));
    let result = held.origin.transaction(&held.name, schema).and_then(|data| {
        let size =
            if tx.mode == Mode::ReadOnly { 0 } else { others + data.size().map_err(|e| e.to_string())? };
        Ok((data, size))
    });
    match result {
        Ok((data, size)) => {
            *tx.data.borrow_mut() = Some(data);
            tx.size.set(size);
            go_on(cx, tx);
        }
        Err(problem) => {
            let error = cx.new_exception("UnknownError", &problem);
            abort(cx, tx, error);
        }
    }
}

/// Makes sure that the next job runs, or commits if there is none and none can
/// follow.
fn go_on(cx: &mut Cx, tx: &Rc<Tx>) {
    if tx.data.borrow().is_none() || tx.is_scheduled.get() {
        return;
    }
    if !tx.jobs.borrow().is_empty() {
        tx.is_scheduled.set(true);
        let (window, own) = (cx.world.window_of(tx.realm), tx.clone());
        return cx.world.queue_for(Some(&window), vec![tx.object.get()], move |cx, _| {
            own.is_scheduled.set(false);
            run_next(cx, &own);
        });
    }
    if !matches!(tx.phase.get(), Phase::Inactive | Phase::Committing) {
        return;
    }
    tx.phase.set(Phase::Committing);
    let Some(data) = tx.data.take() else { return };
    let (changes, _) = data.into_changes();
    let held = &tx.connection.held;
    if tx.upgrade.is_none() && changes.is_empty() {
        held.origin.finish(&held.name, tx.id.get());
        return done(cx, tx);
    }
    let schema = tx.upgrade.as_ref().map(|_| tx.connection.schema.borrow().clone());
    held.origin.commit(held.name.clone(), tx.id.get(), changes, schema, tx.durability == "strict");
}

/// Everything is written.
pub fn done(cx: &mut Cx, tx: &Rc<Tx>) {
    if tx.phase.replace(Phase::Finished) == Phase::Finished {
        return;
    }
    cx.world.databases.transaction_done(tx.listener);
    tx.connection.upgrade.take();
    events::fire(cx, tx.object.get(), "complete", false, false);
    if let Some((request, _)) = &tx.upgrade
        && let Some(request) = cx.state_of::<Request>(*request)
    {
        request.transaction.set(Value::Null);
    }
}

/// <https://w3c.github.io/IndexedDB/#abort-a-transaction>
pub fn abort(cx: &mut Cx, tx: &Rc<Tx>, error: Value) {
    if tx.phase.replace(Phase::Finished) == Phase::Finished {
        return;
    }
    tx.error.set(error);
    tx.data.take();
    if let Some((_, old)) = &tx.upgrade {
        tx.connection.schema.borrow_mut().clone_from(old);
    }
    let window = cx.world.window_of(tx.realm);
    for job in tx.jobs.take().into_iter().filter(|job| job.request.is_object()) {
        cx.world.queue_for(Some(&window), vec![job.request], |cx, values| {
            let error = cx.new_exception("AbortError", "The transaction was aborted");
            request::tell(cx, values[0], Err(error));
        });
    }
    let own = tx.clone();
    cx.world.queue_for(Some(&window), vec![tx.object.get()], move |cx, values| {
        own.connection.upgrade.take();
        cx.world.databases.transaction_done(own.listener);
        events::fire(cx, values[0], "abort", true, false);
        if let Some((request, _)) = &own.upgrade
            && let Some(request) = cx.state_of::<Request>(*request)
        {
            request.transaction.set(Value::Null);
        }
    });
    let held = &tx.connection.held;
    held.origin.abort(&held.name, tx.id.get());
}

impl Tx {
    /// The window is gone, and nobody will hear of this.
    pub fn forget(&self) {
        self.phase.set(Phase::Finished);
        self.jobs.take();
        self.data.take();
    }

    /// Stores and indexes as scripts see them now.
    pub fn schema(&self) -> Arc<Schema> {
        self.connection.schema.borrow().clone()
    }

    pub fn is_active(&self) -> bool {
        self.phase.get() == Phase::Active
    }
}

/// Changes stores and indexes, for scripts at once and for records in turn.
pub fn change_schema<T>(
    cx: &mut Cx,
    tx: &Rc<Tx>,
    change: impl FnOnce(&mut Schema) -> T,
    records: impl FnOnce(&T) -> Change,
) -> T {
    let (result, schema) = {
        let mut schema = tx.connection.schema.borrow_mut();
        (change(Arc::make_mut(&mut schema)), schema.clone())
    };
    let op = Op::Schema(schema, records(&result));
    tx.jobs.borrow_mut().push_back(Job { request: Value::Undefined, op });
    go_on(cx, tx);
    result
}

pub fn check_active(cx: &mut Cx, tx: &Tx) -> JsResult<()> {
    if tx.is_active() {
        return Ok(());
    }
    cx.throw("TransactionInactiveError", "The transaction is not active")
}

pub fn check_writable(cx: &mut Cx, tx: &Tx) -> JsResult<()> {
    if tx.mode != Mode::ReadOnly {
        return Ok(());
    }
    cx.throw("ReadOnlyError", "The transaction only reads")
}

/// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
pub fn ask(cx: &mut Cx, tx: &Rc<Tx>, source: Value, op: Op) -> JsResult {
    let state = Request::new(source, tx.object.get());
    let request = cx.in_realm(tx.realm, |cx| cx.create("IDBRequest", state))?;
    ask_again(cx, tx, request, op)?;
    Ok(request)
}

/// The same for a request that was done.
pub fn ask_again(cx: &mut Cx, tx: &Rc<Tx>, request: Value, op: Op) -> JsResult<()> {
    // A getter of an argument may have ended it.
    check_active(cx, tx)?;
    tx.jobs.borrow_mut().push_back(Job { request, op });
    go_on(cx, tx);
    Ok(())
}

/// Whether files of the next value have to be read first. Another thread does
/// that, and everything after it waits, as requests are done in order.
fn waits_for_files(cx: &Cx, tx: &Rc<Tx>) -> bool {
    let files: Vec<Contents> = match tx.jobs.borrow_mut().front_mut() {
        Some(Job { op: Op::Put { value, .. }, .. }) => value.files().map(|blob| blob.bytes.clone()).collect(),
        _ => return false,
    };
    if files.is_empty() {
        return false;
    }
    tx.is_scheduled.set(true);
    let work = move || files.iter().map(Contents::read).collect::<Result<Vec<_>, _>>().ok();
    let (window, own) = (cx.world.window_of(tx.realm), tx.clone());
    jobs::start_for(&cx.world, &window, vec![tx.object.get()], work, move |cx, _, all| {
        own.is_scheduled.set(false);
        // There is none if the transaction was aborted.
        if let Some(Job { op, .. }) = own.jobs.borrow_mut().front_mut() {
            match all.flatten() {
                Some(all) => {
                    if let Op::Put { value, .. } = op {
                        value.files().zip(all).for_each(|(blob, bytes)| blob.bytes = bytes.into());
                    }
                }
                None => *op = Op::Fail(("NotReadableError", "A file was changed or is gone".to_owned())),
            }
        }
        run_next(cx, &own);
    });
    true
}

fn run_next(cx: &mut Cx, tx: &Rc<Tx>) {
    loop {
        if waits_for_files(cx, tx) {
            return;
        }
        let Some(Job { request, op }) = tx.jobs.borrow_mut().pop_front() else { break };
        let result = match &mut *tx.data.borrow_mut() {
            Some(data) => run(cx, tx, data, op),
            None => return,
        };
        if !request.is_object() {
            if let Err((name, message)) = result {
                let error = cx.new_exception(name, &message);
                return abort(cx, tx, error);
            }
            continue;
        }
        cx.hold(&[request]);
        let result = match result {
            Ok(answer) => show(cx, answer).map_err(|error| match error {
                spook_js::Error::Exception(error) => error,
                _ => Value::Undefined,
            }),
            Err((name, message)) => Err(cx.new_exception(name, &message)),
        };
        tell(cx, tx, request, result);
        break;
    }
    go_on(cx, tx);
}

/// <https://w3c.github.io/IndexedDB/#fire-a-success-event> and
/// <https://w3c.github.io/IndexedDB/#fire-an-error-event>
fn tell(cx: &mut Cx, tx: &Rc<Tx>, request: Value, result: Result<Value, Value>) {
    if tx.phase.get() == Phase::Inactive {
        tx.phase.set(Phase::Active);
    }
    let outcome = request::tell(cx, request, result);
    if tx.is_active() {
        tx.phase.set(Phase::Inactive);
        if outcome.has_thrown {
            let error = cx.new_exception("AbortError", "A listener threw an exception");
            return abort(cx, tx, error);
        }
    }
    if let Err(error) = result
        && !outcome.is_canceled
    {
        abort(cx, tx, error);
    }
}

/// Lets a transaction be active while something is told that it began with.
pub fn tell_upgrade(cx: &mut Cx, tx: &Rc<Tx>, tell: impl FnOnce(&mut Cx) -> request::Outcome) {
    tx.phase.set(Phase::Active);
    let outcome = tell(cx);
    if tx.is_active() {
        tx.phase.set(Phase::Inactive);
        if outcome.has_thrown {
            let error = cx.new_exception("AbortError", "A listener threw an exception");
            return abort(cx, tx, error);
        }
    }
    go_on(cx, tx);
}

fn run(cx: &mut Cx, tx: &Tx, data: &mut Transaction, op: Op) -> Result<Answer, Fault> {
    let unknown = |error: spook_databases::Error| ("UnknownError", error.to_string());
    let taken = |_| ("ConstraintError", "Another record has the same key".to_owned());
    let done = |()| Answer::Nothing;
    match op {
        Op::Schema(schema, change) => {
            data.schema = schema;
            match change {
                Change::Nothing => Ok(()),
                Change::WipeStore(store) => data.wipe_store(store),
                Change::WipeIndex(store, index) => data.wipe_index(store, index),
                Change::Fill(store, index) => {
                    let schema = data.schema.clone();
                    let Some(index) = schema.store(store).and_then(|store| store.index(index)) else {
                        return Ok(Answer::Nothing);
                    };
                    let keys = |value: &[u8]| {
                        let value = Stored::from_bytes(value);
                        value.map_or_else(Vec::new, |v| v.index_keys(&index.path, index.is_multi_entry))
                    };
                    let filled = data.fill_index(store, index.id, &keys).map_err(unknown)?;
                    return filled.map(done).map_err(taken);
                }
            }
            .map(done)
            .map_err(unknown)
        }
        Op::Put { store, mut value, key, overwrites } => {
            let schema = data.schema.clone();
            let Some(own) = schema.store(store) else { return Ok(Answer::Nothing) };
            let generator = data.generator(store).map_err(unknown)?;
            let key = match key {
                Some(key) => {
                    if own.has_generator {
                        data.skip_generated(store, &key).map_err(unknown)?;
                    }
                    key
                }
                None => {
                    let Some(key) = data.generate(store).map_err(unknown)? else {
                        return Err(("ConstraintError", "There are no more generated keys".to_owned()));
                    };
                    if let (KeyPath::One(path), Key::Number(number)) = (&own.path, &key) {
                        value.inject(path, *number);
                    }
                    key
                }
            };
            let mut in_indexes = Vec::new();
            for index in &own.indexes {
                let keys = value.index_keys(&index.path, index.is_multi_entry);
                in_indexes.extend(keys.into_iter().map(|key| (index.id, key)));
            }
            let bytes = value.to_bytes();
            let wanted = tx.size.get() + data.written() + bytes.len() as u64;
            if wanted > QUOTA {
                return Err(("QuotaExceededError", "There is no more room".to_owned()));
            }
            let result = data.put(store, &key, &bytes, &in_indexes, overwrites).map_err(unknown)?;
            if result.is_err() && own.has_generator {
                // Nothing of what failed stays.
                data.set_generator(store, generator);
            }
            result.map_err(taken)?;
            Ok(Answer::Key(key))
        }
        Op::Delete(store, range) => data.delete(store, &range).map(done).map_err(unknown),
        Op::Clear(store) => data.clear(store).map(done).map_err(unknown),
        Op::Get(source, range, wanted) => {
            let with_values = wanted == Wanted::Value;
            let next = spook_databases::Direction::Next;
            let mut found = data.list(source, &range, next, 1, with_values).map_err(unknown)?;
            Ok(Answer::One(found.pop(), wanted))
        }
        Op::List(source, query, wanted) => {
            let most = if query.most == 0 { usize::MAX } else { query.most };
            let with_values = matches!(wanted, Wanted::Value | Wanted::All);
            let found = data.list(source, &query.range, query.direction, most, with_values);
            Ok(Answer::Many(found.map_err(unknown)?, wanted))
        }
        Op::Count(source, range) => data.count(source, &range).map(Answer::Count).map_err(unknown),
        Op::Step(step) => {
            let found = cursor::go(cx, data, &step).map_err(unknown)?;
            Ok(Answer::Cursor(step.cursor, found))
        }
        Op::Fail(fault) => Err(fault),
    }
}

pub fn load(cx: &mut Cx, bytes: &[u8]) -> JsResult {
    match Stored::from_bytes(bytes) {
        Some(stored) => crate::html::structured_clone::load(cx, &stored),
        None => cx.throw("DataError", "The value is damaged"),
    }
}

fn show_entry(cx: &mut Cx, entry: &Entry, wanted: Wanted) -> JsResult {
    match wanted {
        Wanted::Key => super::keys::value(cx, &entry.key),
        Wanted::Primary => super::keys::value(cx, &entry.primary),
        Wanted::Value => load(cx, &entry.value),
        Wanted::All => cursor::record(cx, entry),
    }
}

fn show(cx: &mut Cx, answer: Answer) -> JsResult {
    Ok(match answer {
        Answer::Nothing | Answer::One(None, _) => Value::Undefined,
        Answer::Key(key) => super::keys::value(cx, &key)?,
        Answer::Count(count) => count.into(),
        Answer::One(Some(entry), wanted) => show_entry(cx, &entry, wanted)?,
        Answer::Many(entries, wanted) => {
            let values = entries.iter().map(|entry| show_entry(cx, entry, wanted));
            let values = values.collect::<JsResult<Vec<_>>>()?;
            cx.vm.new_array(values).into()
        }
        Answer::Cursor(object, entry) => cursor::show(cx, object, entry)?,
    })
}

/// Copies a value for a store, while the transaction takes no requests:
/// <https://w3c.github.io/IndexedDB/#clone>
pub fn clone(cx: &mut Cx, tx: &Tx, value: Value) -> JsResult<Stored> {
    tx.phase.set(Phase::Inactive);
    let stored = crate::html::structured_clone::store_for_storage(cx, value);
    if tx.phase.get() == Phase::Inactive {
        tx.phase.set(Phase::Active);
    }
    let stored = stored?;
    check_active(cx, tx)?;
    Ok(stored)
}

/// The key that a value has at the path of its store, if there is one.
pub fn key_in(cx: &mut Cx, value: &Stored, path: &KeyPath) -> JsResult<Option<Key>> {
    match value.key_at(path) {
        Found::Key(key) => Ok(Some(key)),
        Found::Nothing => Ok(None),
        Found::Invalid => cx.throw("DataError", "The value has no valid key at the key path"),
    }
}

pub const TRANSACTION: Interface =
    interface("IDBTransaction").everywhere().extends("EventTarget").members(&[
        Get("objectStoreNames", |cx| {
            let tx = cx.state::<Tx>()?;
            let names = match &tx.upgrade {
                Some(_) => tx.schema().stores.iter().map(|store| store.name.clone()).collect(),
                None => tx.scope.iter().map(|(name, _)| name.clone()).collect(),
            };
            names::list(cx, names)
        }),
        Get("mode", |cx| {
            let mode = match cx.state::<Tx>()?.mode {
                Mode::ReadOnly => "readonly",
                Mode::ReadWrite => "readwrite",
                Mode::Upgrade => "versionchange",
            };
            cx.new_string(mode)
        }),
        Get("durability", |cx| {
            let durability = cx.state::<Tx>()?.durability;
            cx.new_string(durability)
        }),
        Get("db", |cx| Ok(cx.state::<Tx>()?.database)),
        Get("error", |cx| Ok(cx.state::<Tx>()?.error.get())),
        Method("objectStore", 1, |cx| {
            let (name, tx) = (names::units(cx, cx.arg(0))?, cx.state::<Tx>()?);
            if tx.phase.get() == Phase::Finished {
                return cx.throw("InvalidStateError", "The transaction is finished");
            }
            let id = match &tx.upgrade {
                Some(_) => tx.schema().store_named(&name).map(|store| store.id),
                None => tx.scope.iter().find(|(known, _)| *known == name).map(|(_, id)| *id),
            };
            match id {
                Some(id) => store::object(cx, &tx, id),
                None => cx.throw("NotFoundError", "The transaction has no such object store"),
            }
        }),
        Method("commit", 0, |cx| {
            let tx = cx.state::<Tx>()?;
            if !tx.is_active() {
                return cx.throw("InvalidStateError", "The transaction is not active");
            }
            tx.phase.set(Phase::Committing);
            go_on(cx, &tx);
            Ok(Value::Undefined)
        }),
        Method("abort", 0, |cx| {
            let tx = cx.state::<Tx>()?;
            if matches!(tx.phase.get(), Phase::Committing | Phase::Finished) {
                return cx.throw("InvalidStateError", "The transaction is finished");
            }
            abort(cx, &tx, Value::Null);
            Ok(Value::Undefined)
        }),
        Handler("onabort"),
        Handler("oncomplete"),
        Handler("onerror"),
    ]);
