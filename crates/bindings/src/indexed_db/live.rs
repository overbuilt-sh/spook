//! What waits for the databases, and hears from them.

use super::database::{self, Connection};
use super::factory;
use super::names;
use super::transaction::{self, Tx};
use crate::webidl::{Cx, Platform};
use crate::window::Window;
use crate::world::World;
use spook_databases::{Failure, Listener, Name, Notice, Origin};
use spook_js::{ObjectId, Tracer, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Objects of a world that the databases may tell something.
#[derive(Default)]
pub struct Live {
    /// Requests to open or delete, and the connections that they made.
    clients: RefCell<HashMap<u64, Client>>,
    /// Those that change a version, by the request for that.
    pub upgrades: RefCell<HashMap<u64, Rc<Tx>>>,
    /// Those that are not finished.
    transactions: RefCell<HashMap<u64, Rc<Tx>>>,
    /// Promises for the names of all databases.
    lists: RefCell<HashMap<u64, ObjectId>>,
    /// Transactions that are active until the running script ends.
    pub fresh: RefCell<Vec<Rc<Tx>>>,
}

#[derive(Clone)]
struct Client {
    realm: u32,
    /// Until it is done.
    request: Value,
    /// The connection, if it is open.
    database: Option<(ObjectId, Rc<Platform>)>,
    /// What this is a request for.
    place: Rc<(Arc<Origin>, Name)>,
    /// Whether the request heard that other connections are in its way.
    was_blocked: bool,
}

impl Client {
    /// Whether the databases still work on its request, and not only wait until
    /// another connection closes.
    fn is_waiting(&self) -> bool {
        let (origin, name) = &*self.place;
        // That connection may be closed by the time that the request hears of it.
        self.request.is_object() && !(self.was_blocked && origin.is_blocked(name))
    }
}

impl Live {
    pub fn trace(&self, tracer: &mut Tracer) {
        for client in self.clients.borrow().values() {
            tracer.value(client.request);
            // Without listeners, nobody misses a connection that nothing refers to.
            if let Some((object, platform)) = &client.database
                && !platform.listeners.borrow().is_empty()
            {
                tracer.object(*object);
            }
        }
        self.transactions.borrow().values().for_each(|tx| tracer.value(tx.object.get()));
        self.lists.borrow().values().for_each(|promise| tracer.object(*promise));
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.clients.borrow_mut().retain(|_, client| {
            client.request.is_object() || client.database.as_ref().is_some_and(|(object, _)| is_live(*object))
        });
    }

    /// Lets go of what windows have that `is_over` finds.
    pub fn close(&self, is_over: impl Fn(u32) -> bool) {
        let ended: Vec<Client> = {
            let mut clients = self.clients.borrow_mut();
            clients.extract_if(|_, client| is_over(client.realm)).map(|(_, client)| client).collect()
        };
        for (_, platform) in ended.into_iter().filter_map(|client| client.database) {
            if let Ok(connection) = (platform.state.clone() as Rc<dyn std::any::Any>).downcast::<Connection>()
            {
                connection.is_closing.set(true);
                connection.held.close_soon();
            }
        }
        let is_over = |tx: &Rc<Tx>| is_over(tx.realm);
        let ended: Vec<Rc<Tx>> = {
            let mut transactions = self.transactions.borrow_mut();
            transactions.extract_if(|_, tx| is_over(tx)).map(|(_, tx)| tx).collect()
        };
        ended.iter().for_each(|tx| tx.forget());
        self.upgrades.borrow_mut().retain(|_, tx| !is_over(tx));
        self.fresh.borrow_mut().retain(|tx| !is_over(tx));
    }

    pub fn add_request(&self, id: u64, realm: u32, request: Value, place: (Arc<Origin>, Name)) {
        let client = Client { realm, request, database: None, place: Rc::new(place), was_blocked: false };
        self.clients.borrow_mut().insert(id, client);
    }

    /// Whether the databases still work on something for this world.
    pub fn is_busy(&self) -> bool {
        !self.transactions.borrow().is_empty()
            || !self.lists.borrow().is_empty()
            || self.clients.borrow().values().any(Client::is_waiting)
    }

    fn client(&self, id: u64) -> Option<Client> {
        self.clients.borrow().get(&id).cloned()
    }

    /// The request of a client is done.
    pub fn request_done(&self, id: u64) {
        let mut clients = self.clients.borrow_mut();
        if let Some(client) = clients.get_mut(&id) {
            client.request = Value::Null;
            if client.database.is_none() {
                clients.remove(&id);
            }
        }
    }

    pub fn add_connection(&self, id: u64, object: ObjectId, platform: Rc<Platform>) {
        if let Some(client) = self.clients.borrow_mut().get_mut(&id) {
            client.database = Some((object, platform));
        }
    }

    /// A connection was closed, and needs to hear nothing any more.
    pub fn connection_closed(&self, id: u64) {
        let mut clients = self.clients.borrow_mut();
        if let Some(client) = clients.get_mut(&id) {
            client.database = None;
            if !client.request.is_object() {
                clients.remove(&id);
            }
        }
    }

    pub fn add_transaction(&self, id: u64, tx: Rc<Tx>) {
        self.transactions.borrow_mut().insert(id, tx);
    }

    pub fn transaction_done(&self, id: u64) {
        self.transactions.borrow_mut().remove(&id);
    }

    pub fn add_list(&self, id: u64, promise: ObjectId) {
        self.lists.borrow_mut().insert(id, promise);
    }

    /// The object for a client's connection.
    pub fn database(&self, id: u64) -> Value {
        self.client(id).and_then(|client| client.database).map_or(Value::Null, |(object, _)| object.into())
    }

    /// The transactions of a connection that are not finished.
    fn of(&self, connection: &Rc<Connection>) -> Vec<Rc<Tx>> {
        let transactions = self.transactions.borrow();
        transactions.values().filter(|tx| Rc::ptr_eq(&tx.connection, connection)).cloned().collect()
    }
}

/// Takes notices for something with a number to the thread of its world.
pub fn listener(world: &Rc<World>, id: u64) -> Listener {
    let post = world.post.clone();
    Arc::new(move |notice| {
        let is_heard = post.is_attentive();
        post.send(move |world, _| hear(world, id, notice));
        is_heard
    })
}

fn hear(world: &Rc<World>, id: u64, notice: Notice) {
    let live = &world.databases;
    if let Some(tx) = live.transactions.borrow().get(&id).cloned() {
        let window = world.window_of(tx.realm);
        world.queue_for(Some(&window), Vec::new(), move |cx, _| match notice {
            Notice::Started => transaction::start(cx, &tx),
            Notice::Done => transaction::done(cx, &tx),
            Notice::Undone(failure) => {
                let error = exception(cx, &failure);
                transaction::abort(cx, &tx, error);
            }
            _ => {}
        });
    } else if let Some(client) = live.client(id) {
        let window = world.window_of(client.realm);
        world.queue_for(Some(&window), Vec::new(), move |cx, _| react(cx, id, notice));
    } else if let Some(promise) = live.lists.borrow_mut().remove(&id) {
        let window: Option<Rc<Window>> = Some(world.window_of(0));
        world.queue_for(window.as_ref(), vec![promise.into()], move |cx, _| match notice {
            Notice::List(list) => {
                let result = databases(cx, list);
                cx.vm.settle_promise(promise, Ok(result));
            }
            Notice::Failed(failure) => {
                let error = exception(cx, &failure);
                cx.vm.settle_promise(promise, Err(error));
            }
            _ => {}
        });
    }
    // Otherwise the page is not interested any more, and dropping the notice
    // closes what it may have opened.
}

fn databases(cx: &mut Cx, list: Vec<(Vec<u16>, u64)>) -> Value {
    let mut infos = Vec::new();
    for (name, version) in list {
        let (info, name) = (cx.vm.new_object(), names::text(cx, &name));
        cx.put(info, "name", name);
        cx.put(info, "version", (version as f64).into());
        infos.push(info.into());
    }
    cx.vm.new_array(infos).into()
}

pub fn exception(cx: &mut Cx, failure: &Failure) -> Value {
    match failure {
        Failure::Version => cx.new_exception("VersionError", "The database has a higher version"),
        Failure::Aborted => cx.new_exception("AbortError", "This was aborted"),
        Failure::Unknown(problem) => cx.new_exception("UnknownError", problem),
    }
}

/// Something happened to a request to open or delete, or to its connection.
fn react(cx: &mut Cx, id: u64, notice: Notice) {
    let world = cx.world.clone();
    let Some(client) = world.databases.client(id) else { return };
    let database = client.database.as_ref().map(|(object, _)| Value::from(*object));
    let connection = database.and_then(|database| cx.state_of::<Connection>(database));
    match notice {
        Notice::Upgrade { connection, transaction, old, schema } => {
            factory::upgrade(cx, id, client.request, connection, transaction, old, schema);
        }
        Notice::Opened { connection: held, schema } => {
            if let Some(held) = held {
                database::connect(cx, id, held, schema);
            }
            let database = world.databases.database(id);
            world.databases.request_done(id);
            super::request::tell(cx, client.request, Ok(database));
        }
        Notice::Deleted { old } => {
            world.databases.request_done(id);
            factory::deleted(cx, client.request, old);
        }
        Notice::Failed(failure) => {
            world.databases.connection_closed(id);
            world.databases.request_done(id);
            let error = exception(cx, &failure);
            super::request::tell(cx, client.request, Err(error));
        }
        Notice::Blocked { old, new } => {
            if let Some(client) = world.databases.clients.borrow_mut().get_mut(&id) {
                client.was_blocked = true;
            }
            factory::fire_version_change(cx, client.request, "blocked", old, new);
        }
        Notice::VersionChange { old, new, told } => {
            if let (Some(database), Some(connection)) = (database, connection)
                && !connection.is_closing.get()
            {
                factory::fire_version_change(cx, database, "versionchange", old, new);
            }
            // The page may close it in its next task.
            told.tell();
        }
        Notice::Closed => {
            let (Some(database), Some(connection)) = (database, connection) else { return };
            if !connection.is_closing.replace(true) {
                for tx in world.databases.of(&connection) {
                    let error = exception(cx, &Failure::Aborted);
                    transaction::abort(cx, &tx, error);
                }
                world.databases.connection_closed(id);
                cx.queue(vec![database], |cx, values| {
                    crate::dom::events::fire(cx, values[0], "close", false, false);
                });
            }
        }
        // A change of the version has no listener of its own.
        Notice::Done | Notice::Undone(_) => {
            let tx = world.databases.upgrades.borrow_mut().remove(&id);
            match (tx, notice) {
                (Some(tx), Notice::Undone(failure)) => {
                    let error = exception(cx, &failure);
                    transaction::abort(cx, &tx, error);
                }
                (Some(tx), _) => transaction::done(cx, &tx),
                (None, _) => {}
            }
        }
        Notice::Started | Notice::List(_) => {}
    }
}
