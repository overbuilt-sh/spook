//! <https://w3c.github.io/IndexedDB/#factory-interface>

use super::request::{self, Outcome, Request};
use super::transaction::{self, Mode, Plan};
use super::{database, keys, live, names};
use crate::dom::events;
use crate::webidl::Member::{self, Async, Method};
use crate::webidl::{Cx, Field, Interface, interface};
use spook_databases::{Held, Name, Origin, Schema};
use spook_js::{JsResult, Value};
use std::sync::Arc;

/// `indexedDB`
pub fn factory(cx: &mut Cx) -> JsResult {
    cx.cached("indexedDB", |cx| cx.create("IDBFactory", ()))
}

fn origin(cx: &mut Cx) -> JsResult<Arc<Origin>> {
    let window = cx.window();
    match window.storage_key() {
        Some(key) => Ok(window.view.stores().databases.origin(&key)),
        None => cx.throw("SecurityError", "This document has no origin to store anything for"),
    }
}

/// Makes a request to open or delete a database.
fn ask(cx: &mut Cx, send: impl FnOnce(&Arc<Origin>, Name, spook_databases::Listener)) -> JsResult {
    let name = names::units(cx, cx.arg(0))?;
    let origin = origin(cx)?;
    let request = cx.create("IDBOpenDBRequest", Request::new(Value::Null, Value::Null))?;
    let id = cx.world.next_id();
    cx.world.databases.add_request(id, cx.window().realm, request, (origin.clone(), name.clone()));
    send(&origin, name, live::listener(&cx.world, id));
    Ok(request)
}

pub fn fire_version_change(cx: &mut Cx, target: Value, kind: &str, old: u64, new: Option<u64>) -> Outcome {
    let new = new.map_or(Value::Null, |new| (new as f64).into());
    let values = [("oldVersion", (old as f64).into()), ("newVersion", new)];
    let event = events::create(cx, "IDBVersionChangeEvent", kind, [false; 3], &values);
    request::dispatch(cx, target, event)
}

pub fn deleted(cx: &mut Cx, request: Value, old: u64) {
    if let Some(state) = cx.state_of::<Request>(request) {
        state.finish(Ok(Value::Undefined));
        fire_version_change(cx, request, "success", old, None);
    }
}

/// <https://w3c.github.io/IndexedDB/#upgrade-a-database>
pub fn upgrade(
    cx: &mut Cx,
    client: u64,
    request: Value,
    held: Arc<Held>,
    transaction: u64,
    old: u64,
    schema: Arc<Schema>,
) {
    let new = schema.version;
    let before = Arc::new(Schema { version: old, ..(*schema).clone() });
    let Some(connection) = database::connect(cx, client, held, schema) else { return };
    let Some(state) = cx.state_of::<Request>(request) else { return };
    let database = cx.world.databases.database(client);
    let plan = Plan {
        database,
        mode: Mode::Upgrade,
        durability: "default",
        scope: Vec::new(),
        upgrade: Some((request, before)),
    };
    let Ok(tx) = transaction::create(cx, connection.clone(), plan) else { return };
    tx.id.set(transaction);
    cx.world.databases.upgrades.borrow_mut().insert(client, tx.clone());
    *connection.upgrade.borrow_mut() = Some(tx.clone());
    state.finish(Ok(database));
    state.transaction.set(tx.object.get());
    transaction::tell_upgrade(cx, &tx, |cx| {
        fire_version_change(cx, request, "upgradeneeded", old, Some(new))
    });
    transaction::start(cx, &tx);
}

pub const FACTORY: Interface = interface("IDBFactory").everywhere().members(&[
    Method("open", 1, |cx| {
        let version = match cx.arg(1) {
            Value::Undefined => None,
            version => {
                // The name is converted first.
                names::units(cx, cx.arg(0))?;
                Some(cx.whole(version)? as u64)
            }
        };
        if version == Some(0) {
            return cx.type_error("The version must not be 0");
        }
        ask(cx, |origin, name, listener| origin.open(name, version, listener))
    }),
    Method("deleteDatabase", 1, |cx| ask(cx, |origin, name, listener| origin.delete(name, listener))),
    Async("databases", 0, |cx| {
        let origin = origin(cx)?;
        let (id, promise) = (cx.world.next_id(), cx.vm.new_host_promise());
        cx.world.databases.add_list(id, promise);
        origin.list(live::listener(&cx.world, id));
        Ok(promise.into())
    }),
    Method("cmp", 2, |cx| {
        let first = keys::required(cx, cx.arg(0))?;
        let second = keys::required(cx, cx.arg(1))?;
        Ok((first.to_bytes().cmp(&second.to_bytes()) as i32).into())
    }),
]);

pub const VERSION_CHANGE_EVENT: Interface = events::event(
    "IDBVersionChangeEvent",
    &[Member::Field("oldVersion", Field::Double(0.0)), Member::Field("newVersion", Field::Any)],
)
.everywhere();
