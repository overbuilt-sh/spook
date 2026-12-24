//! `navigator.locks`: <https://w3c.github.io/web-locks/>

use crate::dom::abort;
use crate::streams;
use crate::webidl::Member::{self, Async, Get, Secure};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::{Error, JsResult, JsString, Tracer, Value};
use spook_storage::{LockInfo, News, Otherwise, Stores};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// A lock that this thread has or waits for.
struct Entry {
    window: Weak<Window>,
    stores: Arc<Stores>,
    key: String,
    info: LockInfo,
    /// The number that everybody knows it by, once it has one.
    id: Cell<u64>,
    callback: Value,
    promise: Value,
    signal: Option<(Value, u64)>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.stores.locks.release(&self.key, &self.info.name, self.id.get());
    }
}

/// The locks of one thread.
#[derive(Default)]
pub struct Locks {
    entries: RefCell<HashMap<u64, Rc<Entry>>>,
    last: Cell<u64>,
}

impl Locks {
    pub fn trace(&self, tracer: &mut Tracer) {
        for entry in self.entries.borrow().values() {
            tracer.value(entry.callback);
            tracer.value(entry.promise);
            entry.signal.iter().for_each(|(signal, _)| tracer.value(*signal));
        }
    }

    /// Gives up the locks of a window, or all of them.
    pub fn close(&self, window: Option<&Rc<Window>>) {
        let is_own = |entry: &Entry| {
            window.is_none_or(|window| entry.window.upgrade().is_none_or(|of| Rc::ptr_eq(&of, window)))
        };
        let ended: Vec<Rc<Entry>> =
            self.entries.borrow_mut().extract_if(|_, entry| is_own(entry)).map(|(_, entry)| entry).collect();
        drop(ended);
    }

    fn remove(&self, number: u64) -> Option<Rc<Entry>> {
        self.entries.borrow_mut().remove(&number)
    }
}

/// Where the locks of a document are, unless it may have none.
fn place(cx: &mut Cx) -> JsResult<(Arc<Stores>, String)> {
    let window = cx.window();
    if window.is_closed.get() {
        return cx.throw("InvalidStateError", "The document is not active");
    }
    match window.storage_key() {
        Some(key) => Ok((cx.view().stores(), key)),
        None => cx.throw("SecurityError", "This document has no origin that could have locks"),
    }
}

/// What service workers know the window by too.
fn client(cx: &mut Cx) -> JsResult<String> {
    let window = cx.window();
    let client = &window.services.client;
    if client.get().is_none() {
        let Some(id) = crate::crypto::random_uuid() else {
            return cx.throw("OperationError", "There are no random numbers");
        };
        _ = client.set(id);
    }
    Ok(client.get().cloned().unwrap_or_default())
}

/// <https://w3c.github.io/web-locks/#dom-lockmanager-request>
fn request(cx: &mut Cx) -> JsResult {
    let name = cx.arg(0);
    let name = cx.vm.to_js_string(name)?.to_units();
    let has_options = cx.has(2);
    let callback = cx.function(if has_options { 2 } else { 1 })?;
    let options = if has_options { cx.dict(1)? } else { None };
    let if_available = cx.member_bool(options, "ifAvailable")?;
    let mode = cx.member_string(options, "mode")?;
    let is_shared = match mode.as_deref() {
        None | Some("exclusive") => false,
        Some("shared") => true,
        Some(_) => return cx.type_error("There is no such mode"),
    };
    let signal = cx.member(options, "signal")?;
    if signal.is_some_and(|signal| !cx.is(signal, "AbortSignal")) {
        return cx.type_error("The signal is not an AbortSignal");
    }
    let steals = cx.member_bool(options, "steal")?;
    let (stores, key) = place(cx)?;
    let problem = if name.first() == Some(&u16::from(b'-')) {
        Some("Names that start with a hyphen are reserved")
    } else if steals && if_available {
        Some("A lock is either stolen or only taken if it is free")
    } else if steals && is_shared {
        Some("Only exclusive locks can be stolen")
    } else if signal.is_some() && (steals || if_available) {
        Some("There is nothing to abort if the request does not wait")
    } else {
        None
    };
    if let Some(problem) = problem {
        return cx.throw("NotSupportedError", problem);
    }
    if let Some(reason) = signal.and_then(|signal| abort::reason(cx, signal)) {
        return Err(Error::Exception(reason));
    }

    let promise = streams::new_promise(cx);
    let info = LockInfo { name, is_shared, client: client(cx)? };
    let locks = &cx.world.locks;
    let number = locks.last.get() + 1;
    locks.last.set(number);
    let signal = signal.and_then(|signal| {
        let stop = move |cx: &mut Cx, _: &[Value]| {
            if let Some(entry) = cx.world.locks.remove(number) {
                let reason = signal_reason(cx, &entry);
                streams::reject(cx, entry.promise, reason);
            }
        };
        Some((signal, abort::on_abort(cx, signal, Vec::new(), stop)?))
    });
    let entry = Rc::new(Entry {
        window: Rc::downgrade(&cx.window()),
        stores: stores.clone(),
        key: key.clone(),
        info: info.clone(),
        id: Cell::new(0),
        callback,
        promise,
        signal,
    });
    locks.entries.borrow_mut().insert(number, entry.clone());
    let otherwise = match (steals, if_available) {
        (true, _) => Otherwise::Steal,
        (_, true) => Otherwise::GiveUp,
        _ => Otherwise::Wait,
    };
    let post = cx.world.post.clone();
    let tell = move |news| post.send(move |world, _| hear(world, number, news));
    entry.id.set(stores.locks.request(&key, info, otherwise, tell));
    Ok(promise)
}

fn signal_reason(cx: &Cx, entry: &Entry) -> Value {
    entry.signal.and_then(|(signal, _)| abort::reason(cx, signal)).unwrap_or(Value::Undefined)
}

fn hear(world: &World, number: u64, news: News) {
    let entry = world.locks.entries.borrow().get(&number).cloned();
    if let Some(window) = entry.and_then(|entry| entry.window.upgrade()) {
        world.queue_for(Some(&window), Vec::new(), move |cx, _| match news {
            News::Granted => granted(cx, number),
            News::Refused => refused(cx, number),
            News::Stolen => stolen(cx, number),
        });
    }
}

/// Lets the page work until the promise of its callback is settled.
fn granted(cx: &mut Cx, number: u64) {
    let Some(entry) = cx.world.locks.entries.borrow().get(&number).cloned() else { return };
    if let Some((signal, id)) = entry.signal {
        abort::forget(cx, signal, id);
    }
    let result = match cx.create("Lock", Lock(entry.info.clone())) {
        Ok(lock) => cx.vm.call(entry.callback, Value::Undefined, &[lock]),
        Err(error) => Err(error),
    };
    let waiting = streams::promise_of(cx, result);
    streams::react(cx, waiting, &[], move |cx, _, result| {
        // It may have been stolen in the meantime.
        if let Some(entry) = cx.world.locks.remove(number) {
            match result {
                Ok(value) => streams::resolve(cx, entry.promise, value),
                Err(reason) => streams::reject(cx, entry.promise, reason),
            }
        }
        Ok(Value::Undefined)
    });
}

fn refused(cx: &mut Cx, number: u64) {
    let Some(entry) = cx.world.locks.remove(number) else { return };
    cx.hold(&[entry.promise, entry.callback]);
    match cx.vm.call(entry.callback, Value::Undefined, &[Value::Null]) {
        Ok(value) => streams::resolve(cx, entry.promise, value),
        Err(Error::Exception(reason)) => streams::reject(cx, entry.promise, reason),
        Err(Error::Terminated) => {}
    }
}

fn stolen(cx: &mut Cx, number: u64) {
    let Some(entry) = cx.world.locks.remove(number) else { return };
    cx.hold(&[entry.promise]);
    let reason = cx.new_exception("AbortError", "Another request has taken the lock");
    streams::reject(cx, entry.promise, reason);
}

/// <https://w3c.github.io/web-locks/#dom-lockmanager-query>
fn query(cx: &mut Cx) -> JsResult {
    let (stores, key) = place(cx)?;
    let promise = streams::new_promise(cx);
    let lists = stores.locks.list(&key);
    cx.queue(vec![promise], move |cx, values| {
        let snapshot = cx.vm.new_object();
        cx.hold(&[snapshot.into()]);
        for (name, list) in ["held", "pending"].into_iter().zip(&lists) {
            let array = cx.vm.new_array(Vec::new());
            cx.put(snapshot, name, array.into());
            for (index, info) in list.iter().enumerate() {
                let object = cx.vm.new_object();
                cx.put(array, &index.to_string(), object.into());
                let texts = [
                    ("name", JsString::from_units(&info.name)),
                    ("mode", mode(info).into()),
                    ("clientId", info.client.as_str().into()),
                ];
                for (name, text) in texts {
                    let text = cx.vm.new_js_string(text);
                    cx.put(object, name, text);
                }
            }
        }
        streams::resolve(cx, values[0], snapshot.into());
    });
    Ok(promise)
}

fn mode(info: &LockInfo) -> &'static str {
    if info.is_shared { "shared" } else { "exclusive" }
}

struct Lock(LockInfo);

impl State for Lock {}

pub const LOCK: Interface = interface("Lock").everywhere().secure().members(&[
    Get("name", |cx| {
        let lock = cx.state::<Lock>()?;
        Ok(cx.vm.new_js_string(JsString::from_units(&lock.0.name)))
    }),
    Get("mode", |cx| {
        let lock = cx.state::<Lock>()?;
        cx.new_string(mode(&lock.0))
    }),
]);

pub const LOCK_MANAGER: Interface = interface("LockManager")
    .everywhere()
    .secure()
    .members(&[Async("request", 2, request), Async("query", 0, query)]);

/// `navigator.locks`
pub const LOCKS: Member =
    Secure(&Get("locks", |cx| cx.cached("lockManager", |cx| cx.create("LockManager", ()))));
