//! View transitions: https://drafts.csswg.org/css-view-transitions-1/, also from one
//! document to the next: https://drafts.csswg.org/css-view-transitions-2/

use crate::streams::{is_pending, new_promise, promise_of, react, reject, resolve, set_handled};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, Member, State, interface, world_of};
use crate::window::Window;
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::any::Any;
use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Instant;

mod types;
pub use types::TYPE_SET;

const ACTIVE: &str = "activeViewTransition";

struct Transition {
    window: Weak<Window>,
    types: Value,
    root: Value,
    ready: Value,
    updated: Value,
    finished: Value,
    timeout: Cell<Option<u32>>,
    waiting: Cell<usize>,
    started: Instant,
    /// Whether the new state is another document.
    is_outbound: bool,
}

impl State for Transition {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.ready);
        tracer.value(self.types);
        tracer.value(self.root);
        tracer.value(self.updated);
        tracer.value(self.finished);
    }
}

fn active(window: &Window) -> Option<Value> {
    window.platform.cache.borrow().iter().find(|(name, _)| *name == ACTIVE).map(|(_, value)| *value)
}

/// Whether a window has a view transition, which each frame has to look after.
pub fn is_active(window: &Window) -> bool {
    active(window).is_some()
}

impl Transition {
    fn cancel_timeout(&self, cx: &Cx) {
        if let Some(id) = self.timeout.take() {
            cx.world.timers.borrow_mut().remove(id);
        }
    }

    fn end(&self, cx: &mut Cx, object: Value) {
        self.cancel_timeout(cx);
        if let Some(window) = self.window.upgrade()
            && active(&window) == Some(object)
        {
            window.platform.cache.borrow_mut().retain(|(name, _)| *name != ACTIVE);
            window.rendering.is_held.set(false);
            types::deactivate(cx, self.types);
            window.view.end_transition();
        }
    }

    fn skip(&self, cx: &mut Cx, object: Value, name: &str) {
        self.end(cx, object);
        if is_pending(cx, self.ready) {
            let error = cx.new_exception(name, "The view transition was skipped");
            reject(cx, self.ready, error);
        }
        if !is_pending(cx, self.updated) {
            resolve(cx, self.finished, Value::Undefined);
        }
    }

    fn update(&self, cx: &mut Cx, object: Value, result: Result<Value, Value>) {
        self.cancel_timeout(cx);
        if let Err(reason) = result {
            // Whoever does not handle this only has to hear of it once.
            if is_pending(cx, self.ready) {
                set_handled(cx, self.ready);
            }
            self.end(cx, object);
            reject(cx, self.updated, reason);
            reject(cx, self.ready, reason);
            reject(cx, self.finished, reason);
            return;
        }
        if is_pending(cx, self.updated) {
            resolve(cx, self.updated, Value::Undefined);
        }
        let Some(window) = self.window.upgrade().filter(|w| active(w) == Some(object)) else {
            resolve(cx, self.finished, Value::Undefined);
            return;
        };
        window.rendering.is_held.set(false);
        let mut index = |name: &str| cx.world.view_names.borrow_mut().index(name.to_owned());
        if !window.view.activate_transition(&mut index) {
            self.skip(cx, object, "InvalidStateError");
            return;
        }
        resolve(cx, self.ready, Value::Undefined);
        if !window.view.transition_running() {
            queue_finish(cx, object);
        }
    }
}

fn queue_finish(cx: &Cx, object: Value) {
    cx.queue(vec![object], |cx, values| {
        let window = cx.window();
        if active(&window) == Some(values[0]) {
            finish_frame(cx, &window);
        }
    });
}

pub fn finish_frame(cx: &mut Cx, window: &Window) {
    let Some(object) = active(window) else { return };
    let Some(state) = cx.state_of::<Transition>(object) else { return };
    if is_pending(cx, state.ready) {
        return;
    }
    let is_running = window.view.transition_running();
    if !is_running && state.waiting.get() == 0 {
        state.end(cx, object);
        resolve(cx, state.finished, Value::Undefined);
    } else if !window.view.transition_holds() {
        state.skip(cx, object, "InvalidStateError");
    }
}

pub fn visibility_changed(cx: &mut Cx) {
    let window = cx.window();
    if window.view.is_hidden() {
        window.view.take_captured();
    }
    if window.view.is_hidden()
        && let Some(object) = active(&window)
        && let Some(state) = cx.state_of::<Transition>(object)
    {
        state.skip(cx, object, "InvalidStateError");
    }
}

fn root_of(cx: &Cx, window: &Window) -> Option<NodeId> {
    let tree = cx.world.document.borrow();
    tree.children(window.document.get()).find(|id| tree.element(*id).is_some())
}

fn skip_active(cx: &mut Cx, window: &Window) {
    if let Some(old) = active(window)
        && let Some(state) = cx.state_of::<Transition>(old)
    {
        state.skip(cx, old, "AbortError");
    }
}

/// Makes a transition the one that a window has.
fn create(cx: &mut Cx, window: &Rc<Window>, root: NodeId, names: Vec<String>, is_outbound: bool) -> JsResult {
    let transition = Transition {
        root: cx.wrap(root)?,
        types: types::create(cx, root, names)?,
        window: Rc::downgrade(window),
        ready: new_promise(cx),
        updated: new_promise(cx),
        finished: new_promise(cx),
        timeout: Cell::default(),
        waiting: Cell::new(0),
        started: Instant::now(),
        is_outbound,
    };
    let object = cx.create("ViewTransition", transition)?;
    window.platform.cache.borrow_mut().push((ACTIVE, object));
    Ok(object)
}

/// A document is about to be left for another of its origin. Returns the
/// transition between them if style sheets ask for one:
/// <https://drafts.csswg.org/css-view-transitions-2/#setup-cross-document-view-transition>
pub fn depart(cx: &mut Cx, window: &Rc<Window>) -> Option<Value> {
    if !window.rendering.is_revealed() || window.view.is_hidden() {
        return None;
    }
    let names = window.view.navigation_types()?;
    let root = root_of(cx, window)?;
    skip_active(cx, window);
    let object = create(cx, window, root, names, true).ok()?;
    let state = cx.state_of::<Transition>(object)?;
    set_handled(cx, state.ready);
    Some(object)
}

/// Captures the old state of that, once the page had its say.
pub fn capture(cx: &mut Cx, window: &Rc<Window>, object: Value) {
    if active(window) == Some(object) {
        crate::html::timers::run_last_frame(cx, window);
    }
    let Some(state) = cx.state_of::<Transition>(object) else { return };
    if active(window) != Some(object) {
        // Scripts skipped it.
        state.update(cx, object, Ok(Value::Undefined));
    } else if window.is_closed.get()
        || window.view.is_hidden()
        || !window.view.capture_for_next(state.started)
    {
        resolve(cx, state.updated, Value::Undefined);
        state.skip(cx, object, "InvalidStateError");
    }
}

/// The document is gone, or rests. The next one goes on with what it captured.
pub fn left(cx: &mut Cx, window: &Window) {
    if let Some(object) = active(window)
        && let Some(state) = cx.state_of::<Transition>(object)
        && state.is_outbound
    {
        resolve(cx, state.updated, Value::Undefined);
        state.skip(cx, object, "AbortError");
    }
}

/// The transition to a document that is about to be seen, if it takes part:
/// <https://drafts.csswg.org/css-view-transitions-2/#resolve-inbound-cross-document-view-transition>
pub fn arrive(cx: &mut Cx, window: &Rc<Window>, captured: Box<dyn Any>) -> Option<Value> {
    if window.view.is_hidden() {
        return None;
    }
    let names = window.view.navigation_types()?;
    let root = root_of(cx, window)?;
    skip_active(cx, window);
    window.view.give_captured(captured);
    if !window.view.use_captured() {
        return None;
    }
    let Ok(object) = create(cx, window, root, names, false) else {
        window.view.end_transition();
        return None;
    };
    let state = cx.state_of::<Transition>(object)?;
    // The new state is there, and nobody has to hear if it cannot be shown.
    resolve(cx, state.updated, Value::Undefined);
    set_handled(cx, state.ready);
    Some(object)
}

/// Goes on with that after the document heard of it.
pub fn activate(cx: &mut Cx) {
    let window = cx.window();
    if let Some(object) = active(&window)
        && let Some(state) = cx.state_of::<Transition>(object)
        && is_pending(cx, state.ready)
        && !is_pending(cx, state.updated)
    {
        state.update(cx, object, Ok(Value::Undefined));
    }
}

fn start(cx: &mut Cx) -> JsResult {
    let document = cx.this_node()?;
    let mut names = Vec::new();
    let callback = if cx.vm.is_function(cx.arg(0)) {
        cx.arg(0)
    } else {
        let options = cx.dict(0)?;
        if let Some(types) = cx.member(options, "types")?.filter(|v| !v.is_nullish()) {
            let values = cx.vm.values_of(types)?;
            cx.hold(&values);
            for value in values {
                let name = cx.text(value)?;
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        cx.member(options, "update")?.unwrap_or(Value::Undefined)
    };
    if callback != Value::Undefined && !cx.vm.is_function(callback) {
        return cx.type_error("The update callback must be a function");
    }
    let Some(window) = cx.world.window_for(document).filter(|w| w.document.get() == document) else {
        return cx.throw("InvalidStateError", "This document has no window");
    };
    let Some(root) = root_of(cx, &window) else {
        return cx.throw("InvalidStateError", "This document has no root");
    };
    skip_active(cx, &window);
    let object = create(cx, &window, root, names, false)?;
    if window.view.is_hidden()
        && let Some(state) = cx.state_of::<Transition>(object)
    {
        state.skip(cx, object, "InvalidStateError");
    }
    cx.world.queue_for(Some(&window), vec![object, callback], |cx, values| {
        let (object, callback) = (values[0], values[1]);
        let Some(state) = cx.state_of::<Transition>(object) else { return };
        let window = cx.window();
        if active(&window) == Some(object) {
            if window.view.is_hidden() || !window.view.capture_transition() {
                state.skip(cx, object, "InvalidStateError");
            } else {
                window.rendering.is_held.set(true);
                let expire = cx.vm.new_function_from("", 0, |vm, call| {
                    let object = call.arg(vm, 0);
                    if let Some(world) = world_of(vm) {
                        let mut cx = Cx::new(vm, &world);
                        if let Some(state) = cx.state_of::<Transition>(object) {
                            state.skip(&mut cx, object, "TimeoutError");
                        }
                    }
                    Ok(Value::Undefined)
                });
                let id = crate::html::timers::start(cx, expire.into(), vec![object], 4000.0, false);
                state.timeout.set(Some(id));
            }
        }
        let result = if callback == Value::Undefined {
            Ok(Value::Undefined)
        } else {
            cx.vm.call(callback, Value::Undefined, &[])
        };
        let promise = promise_of(cx, result);
        react(cx, promise, &[object], |cx, values, result| {
            if let Some(state) = cx.state_of::<Transition>(values[0]) {
                state.update(cx, values[0], result);
            }
            Ok(Value::Undefined)
        });
    });
    Ok(object)
}

pub const MEMBERS: &[Member] = &[
    Method("startViewTransition", 0, start),
    Get(ACTIVE, |cx| {
        let node = cx.this_node()?;
        Ok(cx.world.window_for(node).and_then(|w| active(&w)).unwrap_or(Value::Null))
    }),
];

pub const VIEW_TRANSITION: Interface = interface("ViewTransition").members(&[
    Method("waitUntil", 1, |cx| {
        let state = cx.state::<Transition>()?;
        let promise = cx.vm.promise_for(cx.arg(0))?;
        if is_pending(cx, state.finished) && cx.vm.promise_result(promise).is_none() {
            state.waiting.set(state.waiting.get() + 1);
            react(cx, promise.into(), &[cx.this], |cx, values, _| {
                if let Some(state) = cx.state_of::<Transition>(values[0]) {
                    state.waiting.set(state.waiting.get() - 1);
                    if state.waiting.get() == 0 && is_pending(cx, state.finished) {
                        queue_finish(cx, values[0]);
                    }
                }
                Ok(Value::Undefined)
            });
        }
        Ok(Value::Undefined)
    }),
    Get("types", |cx| Ok(cx.state::<Transition>()?.types)),
    Get("transitionRoot", |cx| Ok(cx.state::<Transition>()?.root)),
    Get("ready", |cx| Ok(cx.state::<Transition>()?.ready)),
    Get("updateCallbackDone", |cx| Ok(cx.state::<Transition>()?.updated)),
    Get("finished", |cx| Ok(cx.state::<Transition>()?.finished)),
    Method("skipTransition", 0, |cx| {
        cx.state::<Transition>()?.skip(cx, cx.this, "AbortError");
        Ok(Value::Undefined)
    }),
]);
