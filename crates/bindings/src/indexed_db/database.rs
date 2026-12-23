//! <https://w3c.github.io/IndexedDB/#database-interface>

use super::transaction::{self, Change, Mode, Plan, Tx};
use super::{keys, names, store};
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Held, KeyPath, Schema};
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// The state of an `IDBDatabase`.
pub struct Connection {
    pub held: Arc<Held>,
    /// The number of the request that opened it.
    client: u64,
    /// What a transaction that changes it has made of it so far.
    pub schema: RefCell<Arc<Schema>>,
    pub is_closing: Cell<bool>,
    /// The transaction that changes the version, while there is one.
    pub upgrade: RefCell<Option<Rc<Tx>>>,
}

impl State for Connection {}

/// Makes the object for a connection.
pub fn connect(cx: &mut Cx, client: u64, held: Arc<Held>, schema: Arc<Schema>) -> Option<Rc<Connection>> {
    let schema = RefCell::new(schema);
    let connection =
        Connection { held, client, schema, is_closing: Cell::new(false), upgrade: RefCell::default() };
    let object = cx.create("IDBDatabase", connection).ok()?;
    let platform = cx.world.platform(cx.vm, object)?;
    cx.world.databases.add_connection(client, object.as_object()?, platform);
    cx.state_of(object)
}

/// The transaction that has to be there and active to change the database.
fn upgrade(cx: &mut Cx) -> JsResult<Rc<Tx>> {
    let tx = cx.state::<Connection>()?.upgrade.borrow().clone();
    let Some(tx) = tx else {
        return cx.throw("InvalidStateError", "Only a change of the version can do this");
    };
    transaction::check_active(cx, &tx)?;
    Ok(tx)
}

fn create_store(cx: &mut Cx) -> JsResult {
    let name = names::units(cx, cx.arg(0))?;
    let options = cx.dict(1)?;
    let has_generator = cx.member_bool(options, "autoIncrement")?;
    let path = match cx.member(options, "keyPath")? {
        None | Some(Value::Null) => KeyPath::None,
        Some(path) => keys::read_path(cx, path)?,
    };
    let tx = upgrade(cx)?;
    if !keys::is_valid(&path) {
        return cx.throw("SyntaxError", "The key path is not valid");
    }
    if tx.schema().store_named(&name).is_some() {
        return cx.throw("ConstraintError", "There is an object store with this name");
    }
    let cannot_generate = matches!(&path, KeyPath::Many(_)) || path == KeyPath::One(Vec::new());
    if has_generator && cannot_generate {
        return cx.throw("InvalidAccessError", "Generated keys have no place in this key path");
    }
    let add = |schema: &mut Schema| schema.add_store(name, path, has_generator).id;
    let id = transaction::change_schema(cx, &tx, add, |_| Change::Nothing);
    store::object(cx, &tx, id)
}

fn delete_store(cx: &mut Cx) -> JsResult {
    let name = names::units(cx, cx.arg(0))?;
    let tx = upgrade(cx)?;
    let Some(id) = tx.schema().store_named(&name).map(|store| store.id) else {
        return cx.throw("NotFoundError", "There is no such object store");
    };
    let remove = |schema: &mut Schema| schema.stores.retain(|store| store.id != id);
    transaction::change_schema(cx, &tx, remove, |()| Change::WipeStore(id));
    Ok(Value::Undefined)
}

fn begin(cx: &mut Cx) -> JsResult {
    let wanted = match names::one_or_many(cx, cx.arg(0))? {
        Ok(name) => vec![name],
        Err(mut names) => {
            names.sort_unstable();
            names.dedup();
            names
        }
    };
    let mode = match cx.string_or(1, "readonly")?.as_str() {
        "readonly" => Mode::ReadOnly,
        "readwrite" => Mode::ReadWrite,
        "versionchange" => Mode::Upgrade,
        _ => return cx.type_error("There is no such mode"),
    };
    let options = cx.dict(2)?;
    let durability = match cx.member_string(options, "durability")?.as_deref() {
        None | Some("default") => "default",
        Some("strict") => "strict",
        Some("relaxed") => "relaxed",
        Some(_) => return cx.type_error("There is no such durability"),
    };
    let connection = cx.state::<Connection>()?;
    if connection.upgrade.borrow().is_some() {
        return cx.throw("InvalidStateError", "The version is being changed");
    }
    if connection.is_closing.get() {
        return cx.throw("InvalidStateError", "The connection is closed");
    }
    let schema = connection.schema.borrow().clone();
    let mut scope = Vec::new();
    for name in wanted {
        let Some(id) = schema.store_named(&name).map(|store| store.id) else {
            return cx.throw("NotFoundError", "There is no such object store");
        };
        scope.push((name, id));
    }
    if scope.is_empty() {
        return cx.throw("InvalidAccessError", "The transaction has no object stores");
    }
    if mode == Mode::Upgrade {
        return cx.type_error("Scripts cannot begin such a transaction");
    }
    let plan = Plan { database: cx.this, mode, durability, scope, upgrade: None };
    let tx = transaction::create(cx, connection, plan)?;
    transaction::begin(cx, &tx);
    Ok(tx.object.get())
}

pub const DATABASE: Interface = interface("IDBDatabase").everywhere().extends("EventTarget").members(&[
    Get("name", |cx| {
        let connection = cx.state::<Connection>()?;
        Ok(names::text(cx, &connection.held.name))
    }),
    Get("version", |cx| Ok((cx.state::<Connection>()?.schema.borrow().version as f64).into())),
    Get("objectStoreNames", |cx| {
        let schema = cx.state::<Connection>()?.schema.borrow().clone();
        names::list(cx, schema.stores.iter().map(|store| store.name.clone()).collect())
    }),
    Method("transaction", 1, begin),
    Method("close", 0, |cx| {
        let connection = cx.state::<Connection>()?;
        if !connection.is_closing.replace(true) {
            cx.world.databases.connection_closed(connection.client);
            connection.held.origin.close(&connection.held.name, connection.held.id, false);
        }
        Ok(Value::Undefined)
    }),
    Method("createObjectStore", 1, create_store),
    Method("deleteObjectStore", 1, delete_store),
    Handler("onabort"),
    Handler("onclose"),
    Handler("onerror"),
    Handler("onversionchange"),
]);
