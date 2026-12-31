//! <https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timers>

use super::trusted_types::{self, Kind};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::{FastMap, JsResult, Value, Vm};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

pub struct Timer {
    pub callback: Value,
    pub arguments: Vec<Value>,
    /// Delay in milliseconds and the window that asked for the interval.
    interval: Option<(f64, Weak<Window>)>,
    nesting: u32,
    realm: u32,
    /// Whether scripts did not start it, and cannot stop it either.
    internal: bool,
}

impl Timer {
    fn can_run(&self, world: &World) -> bool {
        let Some((_, owner)) = &self.interval else { return !world.window_of(self.realm).is_stopped() };
        // The replacement for a frame's initial document can keep its realm.
        let Some(window) = world.window_in(self.realm) else { return false };
        !window.is_closed.get() && !window.is_stopped() && owner.ptr_eq(&Rc::downgrade(&window))
    }
}

/// All that were started and did not run yet.
#[derive(Default)]
pub struct Timers {
    /// By when they are due since the start, and their id.
    waiting: BTreeMap<(Duration, u32), Timer>,
    /// When each is due, as scripts stop them by their id.
    due: FastMap<u32, Duration>,
}

impl Timers {
    /// The same millisecond clock used by queued tasks and the scheduler.
    pub fn next(&self) -> Option<(f64, u32)> {
        let &(due, id) = self.waiting.keys().next()?;
        Some((due.as_secs_f64() * 1000.0, id))
    }

    pub fn values(&self) -> impl Iterator<Item = &Timer> {
        self.waiting.values()
    }

    fn insert(&mut self, due: Duration, id: u32, timer: Timer) {
        self.due.insert(id, due);
        self.waiting.insert((due, id), timer);
    }

    fn get(&self, id: u32) -> Option<&Timer> {
        self.waiting.get(&(*self.due.get(&id)?, id))
    }

    pub fn remove(&mut self, id: u32) -> Option<Timer> {
        let due = self.due.remove(&id)?;
        self.waiting.remove(&(due, id))
    }

    /// Forgets those of a realm.
    pub fn close(&mut self, realm: u32) {
        self.waiting.retain(|_, timer| timer.realm != realm);
        self.due.retain(|id, due| self.waiting.contains_key(&(*due, *id)));
    }
}

pub fn set_timeout(cx: &mut Cx) -> JsResult {
    set(cx, false)
}

pub fn set_interval(cx: &mut Cx) -> JsResult {
    set(cx, true)
}

fn set(cx: &mut Cx, repeat: bool) -> JsResult {
    // This may be a function of another window than the one it is called on.
    let target = cx.this.as_object().and_then(|object| cx.world.window_by(cx.vm, object));
    let realm = target.map_or(cx.vm.current_realm(), |window| window.realm);
    cx.in_realm(realm, |cx| set_here(cx, repeat))
}

fn set_here(cx: &mut Cx, repeat: bool) -> JsResult {
    let mut callback = cx.arg(0);
    if !cx.vm.is_function(callback) {
        // Source text to run.
        let global = if cx.world.is_worker() { "WorkerGlobalScope" } else { "Window" };
        let sink = format!("{global} {}", if repeat { "setInterval" } else { "setTimeout" });
        let text = trusted_types::argument(cx, None, Kind::Script, 0, &sink)?;
        callback = cx.vm.new_string(&text);
        if !super::policy::allows_eval(cx, &text) {
            return Ok(0.0.into());
        }
    }
    let delay = f64::from(cx.long(1)?);
    let arguments = cx.args().into_iter().skip(2).collect();
    Ok(f64::from(add(cx, callback, arguments, delay, repeat, false)).into())
}

pub fn start(cx: &mut Cx, callback: Value, arguments: Vec<Value>, delay: f64, repeat: bool) -> u32 {
    add(cx, callback, arguments, delay, repeat, true)
}

fn add(cx: &mut Cx, callback: Value, arguments: Vec<Value>, delay: f64, repeat: bool, internal: bool) -> u32 {
    let id = cx.world.next_timer.get();
    cx.world.next_timer.set(id + 1);
    let delay = delay.max(0.0);
    let nesting = cx.world.timer_nesting.get() + 1;
    let realm = cx.vm.current_realm();
    let interval = repeat.then(|| (delay, Rc::downgrade(&cx.window())));
    let timer = Timer { callback, arguments, interval, nesting, realm, internal };
    schedule(&cx.world, id, timer, delay);
    id
}

fn schedule(world: &World, id: u32, timer: Timer, delay: f64) {
    // Timers that keep starting others are slowed down.
    let delay = if timer.nesting > 5 { delay.max(4.0) } else { delay };
    // Rounding up to a whole millisecond lets newer tasks jump ahead of
    // already due timers, including work queued by a reentrant listener.
    let wait = Duration::from_secs_f64(delay.min(u64::MAX as f64) / 1000.0);
    let due = world.started.elapsed() + wait;
    world.timers.borrow_mut().insert(due, id, timer);
    world.embedder.wake_after(wait.min(Duration::from_millis(1_000_000_000)));
}

pub fn clear(cx: &mut Cx) -> JsResult {
    let id = cx.long(0)? as u32;
    let is_internal = |timer: &Timer| timer.internal;
    if !cx.world.timers.borrow().get(id).is_some_and(is_internal) {
        cx.world.timers.borrow_mut().remove(id);
    }
    // One that is running must not start again.
    if cx.world.running_timer.get() == id {
        cx.world.running_timer.set(0);
    }
    Ok(Value::Undefined)
}

/// Runs the timer that is due first, if that was before a time. Returns
/// whether there was one.
pub fn run_due(world: &Rc<World>, vm: &mut Vm, before: Option<f64>) -> bool {
    let now = before.unwrap_or(f64::INFINITY).min(world.precise_now());
    let first = world.timers.borrow().next().filter(|(due, _)| *due <= now);
    let Some((_, id)) = first else { return false };
    let Some(timer) = world.timers.borrow_mut().remove(id) else { return false };
    if !timer.can_run(world) {
        return true;
    }
    vm.in_realm(timer.realm, |vm| {
        world.task(vm, |cx| {
            cx.hold(&timer.arguments);
            cx.hold(&[timer.callback]);
            world.timer_nesting.set(timer.nesting);
            world.running_timer.set(id);
            let window: Value = cx.vm.global_this().into();
            if let Value::String(_) = timer.callback {
                let source = cx.text(timer.callback).unwrap_or_default();
                let (name, place) = super::script::place_of_text(cx);
                let result = cx.vm.run_script_at(&source, &name, place);
                cx.as_script(|cx| cx.check(result));
            } else {
                cx.call_back(timer.callback, window, &timer.arguments);
            }
            world.timer_nesting.set(0);
            // Closing a frame clears its queued timers, but this one was running.
            if let Some((interval, _)) = timer.interval
                && world.running_timer.get() == id
                && timer.can_run(world)
            {
                let nesting = timer.nesting + 1;
                schedule(world, id, Timer { nesting, ..timer }, interval);
            }
            world.running_timer.set(0);
        });
    });
    true
}

// Animation frames.

pub fn request_frame(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let id = cx.world.next_timer.get();
    cx.world.next_timer.set(id + 1);
    cx.world.frames.borrow_mut().push((id, callback));
    cx.world.embedder.wake_for_frame();
    Ok(f64::from(id).into())
}

pub fn cancel_frame(cx: &mut Cx) -> JsResult {
    let id = cx.ulong(0)?;
    cx.world.frames.borrow_mut().retain(|(known, _)| *known != id);
    cx.world.running_frames.borrow_mut().retain(|(known, _)| *known != id);
    Ok(Value::Undefined)
}

/// Runs what waits for the next frame:
/// <https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#run-the-animation-frame-callbacks>
pub fn run_frames(cx: &mut Cx) {
    // An animation callback requested by a video callback belongs to this frame.
    if cx.world.wants_video_frame() {
        super::media::run_video_frames(cx);
    }
    run_some_frames(cx, |window| {
        window.is_none_or(|window| window.rendering.has_frames() || window.is_closed.get())
    });
}

/// Runs what one window has for its next frame, which is its last.
pub fn run_last_frame(cx: &mut Cx, last: &Window) {
    run_some_frames(cx, |window| window.is_some_and(|window| window.realm == last.realm));
}

fn run_some_frames(cx: &mut Cx, is_due: impl Fn(Option<&Window>) -> bool) {
    let (mut frames, waiting): (Vec<_>, Vec<_>) =
        cx.world.frames.take().into_iter().partition(|(_, callback)| {
            let window = cx.vm.realm_of(*callback).map(|realm| cx.world.window_of(realm));
            is_due(window.as_deref())
        });
    *cx.world.frames.borrow_mut() = waiting;
    frames.reverse();
    cx.hold(&frames.iter().map(|(_, v)| *v).collect::<Vec<_>>());
    // Others may be in the middle of theirs.
    let others = cx.world.running_frames.replace(frames);
    cx.hold(&others.iter().map(|(_, v)| *v).collect::<Vec<_>>());
    let now = cx.world.frame_time();
    loop {
        let next = cx.world.running_frames.borrow_mut().pop();
        let Some((_, callback)) = next else {
            *cx.world.running_frames.borrow_mut() = others;
            return;
        };
        // Each window has its own time.
        let window = cx.vm.realm_of(callback).map_or_else(|| cx.window(), |realm| cx.world.window_of(realm));
        if !window.is_stopped() {
            cx.call_back(callback, Value::Undefined, &[window.timeline.time_of(now).into()]);
        }
    }
}
