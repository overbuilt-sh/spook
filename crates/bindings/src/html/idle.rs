//! <https://w3c.github.io/requestidlecallback/>

use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// The longest that a script may think nothing else will happen, in
/// milliseconds, as the user should not notice when something does.
const LONGEST: f64 = 50.0;
/// How long a frame takes.
const FRAME: f64 = 16.0;

struct Callback {
    id: u32,
    callback: Value,
    realm: u32,
    /// Not before this time, as one that asks for another has to let the others go first.
    from: f64,
    /// When it runs even if there is more to do.
    expires: Option<f64>,
}

#[derive(Default)]
pub struct Idle {
    callbacks: RefCell<VecDeque<Callback>>,
    /// When the current period ends, in which nothing else is to do.
    end: Cell<f64>,
    is_running: Cell<bool>,
    /// When the last frame was made.
    pub last_frame: Cell<f64>,
}

impl Idle {
    pub fn clear(&self) {
        self.callbacks.take();
    }

    pub fn close(&self, realm: u32) {
        self.callbacks.borrow_mut().retain(|own| own.realm != realm);
    }

    pub fn values(&self) -> Vec<Value> {
        self.callbacks.borrow().iter().map(|own| own.callback).collect()
    }

    /// In how many milliseconds a callback could run.
    pub fn next(&self, world: &World) -> Option<f64> {
        let now = world.precise_now();
        let callbacks = self.callbacks.borrow();
        let expires = callbacks.iter().filter_map(|own| own.expires).min_by(f64::total_cmp);
        let first = callbacks.iter().map(|own| own.from).min_by(f64::total_cmp)?;
        // A frame that is about to be made comes first.
        let frame = next_frame(world).filter(|frame| frame - now < 1.0).map(|frame| frame.max(now) + 1.0);
        // There is none before somebody sees the page.
        if frame.is_some() && world.embedder.is_hidden() {
            return expires.map(|expires| (expires - now).max(0.0));
        }
        let first = first.max(frame.unwrap_or(0.0));
        Some((expires.map_or(first, |expires| expires.min(first)) - now).max(0.0))
    }
}

fn next_frame(world: &World) -> Option<f64> {
    (!world.frames.borrow().is_empty()).then(|| world.idle.last_frame.get() + FRAME)
}

/// How much of a period is left, which gets less if more has to be done.
fn remaining(world: &World, end: f64) -> f64 {
    let timer = world.timers.borrow().next().map(|(due, _)| due);
    let end = timer.into_iter().chain(next_frame(world)).fold(end, f64::min);
    let remaining = (end - world.precise_now()).max(0.0);
    world.scheduler.next(world).map_or(remaining, |wait| remaining.min(wait.as_secs_f64() * 1000.0))
}

struct Deadline {
    end: f64,
    has_expired: bool,
}

impl State for Deadline {}

pub const IDLE_DEADLINE: Interface = interface("IdleDeadline").members(&[
    Method("timeRemaining", 0, |cx| {
        let end = cx.state::<Deadline>()?.end;
        Ok(remaining(&cx.world, end).into())
    }),
    Get("didTimeout", |cx| Ok(Value::Bool(cx.state::<Deadline>()?.has_expired))),
]);

pub fn request(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let options = cx.dict(1)?;
    let timeout = match cx.member(options, "timeout")? {
        Some(timeout) => cx.vm.to_number(timeout)?,
        None => 0.0,
    };
    let world = &cx.world;
    let id = world.next_timer.get();
    world.next_timer.set(id + 1);
    let (idle, now) = (&world.idle, world.precise_now());
    let from = if idle.is_running.get() { idle.end.get() } else { 0.0 };
    let expires = (timeout >= 1.0).then(|| now + timeout.trunc());
    let realm = cx.vm.current_realm();
    idle.callbacks.borrow_mut().push_back(Callback { id, callback, realm, from, expires });
    world.embedder.wake_after(Duration::ZERO);
    Ok(f64::from(id).into())
}

pub fn cancel(cx: &mut Cx) -> JsResult {
    let id = cx.ulong(0)?;
    cx.world.idle.callbacks.borrow_mut().retain(|own| own.id != id);
    Ok(Value::Undefined)
}

/// Runs the next callback, if it is time for that. Returns whether there was
/// one.
pub fn run(world: &Rc<World>, vm: &mut Vm, is_idle: bool) -> bool {
    let (idle, now) = (&world.idle, world.precise_now());
    let expired = |own: &Callback| own.expires.is_some_and(|expires| expires <= now);
    let late = idle.callbacks.borrow().iter().position(expired);
    let has_expired = late.is_some();
    let next = late.or_else(|| {
        if !is_idle {
            return None;
        }
        // Others may use what one leaves of its time.
        if remaining(world, idle.end.get()) < 1.0 {
            idle.end.set(now + LONGEST);
        }
        if remaining(world, idle.end.get()) < 1.0 {
            return None;
        }
        idle.callbacks.borrow().iter().position(|own| own.from <= now)
    });
    let next = next.and_then(|next| idle.callbacks.borrow_mut().remove(next));
    let Some(Callback { callback, realm, .. }) = next else { return false };
    if world.window_of(realm).is_stopped() {
        return true;
    }
    let end = if has_expired { now } else { idle.end.get() };
    idle.is_running.set(true);
    world.task(vm, |cx| {
        cx.hold(&[callback]);
        cx.in_realm(realm, |cx| match cx.create("IdleDeadline", Deadline { end, has_expired }) {
            Ok(deadline) => super::scheduler::idle(cx, |cx| {
                cx.call_back(callback, Value::Undefined, &[deadline]);
            }),
            Err(error) => _ = cx.check(Err(error)),
        });
    });
    idle.is_running.set(false);
    true
}
