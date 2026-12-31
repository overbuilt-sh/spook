//! What happens to a navigation after its listeners heard of it.

use super::event::Controller;
use super::{Going, current, is_active, name_of, object, wrap};
use crate::animations::transition as view_transition;
use crate::dom::abort as signals;
use crate::dom::events::{self, Event};
use crate::dom::exception::DomException;
use crate::embedder::{Entry, Kind, State as Stored};
use crate::html::{focus, history, location, session};
use crate::streams::{new_promise, promise_of, react, reject, resolve, set_handled};
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-interception-state>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Untouched,
    Intercepted,
    Committed,
    Scrolled,
    Finished,
}

/// A navigation that listeners heard of, until it is over.
pub struct Ongoing {
    pub event: Value,
    pub signal: Value,
    pub destination: Value,
    pub kind: RefCell<Kind>,
    pub url: RefCell<Url>,
    classic: Option<Stored>,
    pub own: RefCell<Option<Stored>>,
    entry: Option<Entry>,
    /// Whether the document stays even if nobody intercepts this.
    stays: bool,
    pub stage: Cell<Stage>,
    /// Whether the handlers had their turn, which they get once.
    is_entered: Cell<bool>,
    pub handlers: RefCell<Vec<Value>>,
    pub precommit: RefCell<Vec<Value>>,
    /// What a handler said about the focus and scrolling at the end.
    pub resets_focus: Cell<Option<bool>>,
    pub scrolls: Cell<Option<bool>>,
    scroll_generation: u64,
}

impl Ongoing {
    pub fn new(
        event: Value,
        signal: Value,
        destination: Value,
        going: &Going,
        scroll_generation: u64,
    ) -> Self {
        Self {
            scroll_generation,
            event,
            signal,
            destination,
            kind: going.kind.clone().into(),
            url: going.url.clone().into(),
            classic: going.classic.clone(),
            own: going.own.clone().into(),
            entry: going.entry.clone(),
            stays: going.stays,
            stage: Cell::new(Stage::Untouched),
            is_entered: Cell::new(false),
            handlers: RefCell::default(),
            precommit: RefCell::default(),
            resets_focus: Cell::new(None),
            scrolls: Cell::new(None),
        }
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        [self.event, self.signal, self.destination].into_iter().for_each(|value| tracer.value(value));
        self.handlers.borrow().iter().chain(self.precommit.borrow().iter()).for_each(|f| tracer.value(*f));
    }

    /// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-scroll-behavior>
    pub fn scroll(&self, cx: &mut Cx, window: &Window) {
        self.stage.set(Stage::Scrolled);
        // An intercepted reload targets the current fragment in the updated
        // document. Only traversal restores a saved scroll position.
        if !matches!(*self.kind.borrow(), Kind::Traverse(_)) {
            // Resolve against the DOM at scroll time: the handler may have
            // created or removed the destination since commit.
            let url = self.url.borrow().clone();
            let found = location::set_target(cx, window.document.get(), &url);
            location::reveal_target(cx, window, url.fragment().unwrap_or(""));
            if window.is_closed.get() {
                return;
            }
            window.view.scroll_to_fragment(url.fragment().filter(|_| found).unwrap_or(""));
        } else if Rc::ptr_eq(&window.navigable, &cx.world.main())
            && window.view.viewport_scroll_generation() == self.scroll_generation
            && let Some(entry) = &self.entry
        {
            window.view.restore_traversal_scroll(&entry.id);
        }
    }
}

/// The promises of a method that navigates:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-method-tracker>
pub struct Tracker {
    pub info: Value,
    committed: Value,
    finished: Value,
    entry: Cell<Option<Value>>,
}

fn promises(cx: &mut Cx) -> [Value; 2] {
    let committed = new_promise(cx);
    cx.hold(&[committed]);
    let finished = new_promise(cx);
    cx.hold(&[finished]);
    // A caller awaiting only committed need not handle a second rejection.
    set_handled(cx, finished);
    [committed, finished]
}

impl Tracker {
    pub fn new(cx: &mut Cx, window: &Window, info: Value) -> Rc<Self> {
        let [committed, finished] = cx.in_realm(window.realm, promises);
        Rc::new(Self { info, committed, finished, entry: Cell::new(None) })
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        [self.info, self.committed, self.finished].into_iter().for_each(|value| tracer.value(value));
        self.entry.get().iter().for_each(|entry| tracer.value(*entry));
    }

    /// A Rust reference alone does not root JS values during listener dispatch.
    pub(super) fn hold(&self, cx: &mut Cx) {
        cx.hold(&[self.info, self.committed, self.finished]);
        if let Some(entry) = self.entry.get() {
            cx.hold(&[entry]);
        }
    }

    pub fn result(&self, cx: &mut Cx) -> JsResult {
        let result = cx.vm.new_object();
        cx.put(result, "committed", self.committed);
        cx.put(result, "finished", self.finished);
        Ok(result.into())
    }

    pub fn committed(&self, cx: &mut Cx, entry: Value) {
        if self.entry.get().is_none() {
            self.entry.set(Some(entry));
            resolve(cx, self.committed, entry);
        }
    }

    fn finished(&self, cx: &mut Cx) {
        resolve(cx, self.finished, self.entry.get().unwrap_or_default());
    }

    pub(super) fn failed(&self, cx: &mut Cx, error: Value) {
        if self.entry.get().is_none() {
            reject(cx, self.committed, error);
        }
        reject(cx, self.finished, error);
    }
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationtransition>
struct Transition {
    kind: &'static str,
    from: Value,
    to: Value,
    committed: Value,
    finished: Value,
}

impl State for Transition {
    fn trace(&self, tracer: &mut Tracer) {
        [self.from, self.to, self.committed, self.finished].into_iter().for_each(|v| tracer.value(v));
    }
}

pub const TRANSITION: Interface = interface("NavigationTransition").members(&[
    Get("navigationType", |cx| {
        let kind = cx.state::<Transition>()?.kind;
        cx.new_string(kind)
    }),
    Get("from", |cx| Ok(cx.state::<Transition>()?.from)),
    Get("to", |cx| Ok(cx.state::<Transition>()?.to)),
    Get("committed", |cx| Ok(cx.state::<Transition>()?.committed)),
    Get("finished", |cx| Ok(cx.state::<Transition>()?.finished)),
]);

fn transition(cx: &Cx, window: &Window) -> Option<Rc<Transition>> {
    cx.state_of::<Transition>(window.navigation.transition.get()?)
}

/// A listener wants to do a navigation itself. Returns whether what asked for it
/// should still go on.
pub fn intercepted(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) -> bool {
    let from = current(cx, window).unwrap_or(Value::Null);
    let made = cx.in_realm(window.realm, |cx| {
        let [committed, finished] = promises(cx);
        set_handled(cx, committed);
        let kind = name_of(&ongoing.kind.borrow());
        let to = ongoing.destination;
        cx.create("NavigationTransition", Transition { kind, from, to, committed, finished })
    });
    window.navigation.transition.set(made.ok());
    let is_traversal = ongoing.entry.is_some();
    if ongoing.precommit.borrow().is_empty() {
        if !is_traversal {
            commit(cx, window, ongoing);
        }
        return is_traversal;
    }
    let held = ongoing.precommit.take();
    cx.hold(&held);
    let stream = window.scripts.rewrites.get();
    let promises = cx.in_realm(window.realm, |cx| {
        let controller =
            cx.create("NavigationPrecommitController", Controller(ongoing.clone(), window.clone()));
        let controller = controller.unwrap_or_default();
        cx.hold(&[controller]);
        held.iter()
            .take_while(|_| window.scripts.rewrites.get() == stream)
            .map(|handler| invoke_handler(cx, *handler, &[controller]))
            .collect()
    });
    let (own, now) = (window.clone(), ongoing.clone());
    wait_for_all(cx, promises, move |cx, result| {
        if !is_ongoing(&own, &now) || signals::is_aborted(cx, now.signal) || !is_active(&own) {
            return;
        }
        match (result, &now.entry) {
            (Err(error), _) => abort(cx, &own, Some(error)),
            (Ok(()), None) => commit(cx, &own, &now),
            (Ok(()), Some(entry)) => {
                // A key can survive replacement. Resume only the original,
                // still-visible destination after running arbitrary script.
                if !super::known(&own).0.iter().any(|candidate| {
                    candidate.id == entry.id && candidate.key == entry.key && candidate.origin == own.origin
                }) {
                    abort(cx, &own, None);
                    return;
                }
                *own.navigation.agreed.borrow_mut() = Some(entry.id.clone());
                if session::traverse_to(cx, &own, &entry.key).is_err() && is_ongoing(&own, &now) {
                    abort(cx, &own, None);
                }
            }
        }
    });
    false
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#commit-a-navigate-event>
fn commit(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) {
    cx.as_script(|cx| {
        change_entry(cx, window, ongoing);
        // Does nothing if the change of the entry led to that already.
        entered(cx, window, ongoing);
        // Listeners and handlers could have started another one.
        if is_ongoing(window, ongoing) {
            resolve_committed(cx, window);
        }
    });
}

fn resolve_committed(cx: &mut Cx, window: &Window) {
    if let Some(transition) = transition(cx, window) {
        resolve(cx, transition.committed, Value::Undefined);
    }
}

fn change_entry(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) {
    ongoing.stage.set(Stage::Committed);
    let kind = ongoing.kind.borrow().clone();
    if kind == Kind::Reload {
        // Reload updates the existing entry in place. There is no classic
        // history traversal, even when the Navigation API state changes.
        if super::is_enabled(window)
            && let Some(entry) = window.navigable.entries.current().filter(|e| e.origin == window.origin)
        {
            let from = wrap(cx, window, &entry);
            cx.hold(&[from]);
            let tracker = window.navigation.tracker.borrow().clone();
            if let Some(tracker) = tracker {
                if let Some(own) = ongoing.own.borrow().clone() {
                    super::keep(cx, window, from, own);
                }
                tracker.committed(cx, from);
            }
            // Listeners can supersede this navigation before its handlers run.
            let reload = cx.vm.new_string(name_of(&kind));
            super::fire_change(cx, window, reload, from);
        }
    } else {
        let url = ongoing.url.borrow().clone();
        // Only an API method tracker transfers Navigation API state to the
        // new entry. A fragment or redirect can still expose destination
        // state without a tracker.
        let own = window.navigation.tracker.borrow().as_ref().and_then(|_| ongoing.own.borrow().clone());
        let classic = ongoing.classic.clone();
        cx.in_realm(window.realm, |cx| {
            history::update(cx, url, &kind, classic, own, history::Change::Address)
        });
    }
}

/// Whether a window is at the entry that a traversal goes to.
fn is_there(window: &Window, to: &Entry) -> bool {
    window.navigable.entries.current().is_some_and(|at| at.id == to.id)
}

/// Lets the handlers of a navigation start if its entry is the current one now:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigate-event-intercept-commit-handler-steps>
pub(super) fn entered(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) {
    // `document.open()` changes the entry too, whatever else goes on.
    let is_due = match (&ongoing.entry, ongoing.stage.get()) {
        (_, Stage::Intercepted) => false,
        (Some(to), _) => is_there(window, to),
        (None, Stage::Untouched) => ongoing.stays,
        (None, _) => true,
    };
    if is_due && is_ongoing(window, ongoing) && !ongoing.is_entered.replace(true) {
        run_handlers(cx, window, ongoing);
    }
}

/// A window went back or forward, as its listeners were asked before. Whoever
/// intercepted that decides about scrolling, also in listeners that come next.
pub(super) fn commit_traversal(cx: &mut Cx, window: &Rc<Window>) {
    let ongoing = window.navigation.ongoing.borrow().clone();
    if let Some(ongoing) = ongoing.filter(|ongoing| {
        ongoing.stage.get() == Stage::Intercepted
            && ongoing.entry.as_ref().is_some_and(|to| is_there(window, to))
    }) {
        window.view.defer_traversal_scroll();
        ongoing.stage.set(Stage::Committed);
        resolve_committed(cx, window);
    }
}

/// The same for a document that is shown again, whose entries are restored
/// without telling listeners of a change.
pub fn arrived(cx: &mut Cx, window: &Rc<Window>) {
    commit_traversal(cx, window);
    let ongoing = window.navigation.ongoing.borrow().clone();
    if let Some(ongoing) = ongoing.filter(|ongoing| ongoing.entry.is_some()) {
        cx.as_script(|cx| entered(cx, window, &ongoing));
    }
}

fn invoke_handler(cx: &mut Cx, handler: Value, arguments: &[Value]) -> Value {
    // An earlier handler can detach the next callback's document. Reject in
    // the navigation's realm so the error survives removal of the frame.
    let result = if cx
        .vm
        .realm_of(handler)
        .is_some_and(|realm| cx.world.window_in(realm).is_none_or(|window| !is_active(&window)))
    {
        cx.type_error("The navigation handler's document is no longer active")
    } else {
        cx.vm.call(handler, Value::Undefined, arguments)
    };
    // A promise is taken as it is. One around it would hear of it later.
    let promise = result.and_then(|value| {
        cx.hold(&[value]);
        cx.vm.promise_for(value)
    });
    let promise = match promise {
        Ok(promise) => promise.into(),
        Err(error) => promise_of(cx, Err(error)),
    };
    cx.hold(&[promise]);
    promise
}

fn run_handlers(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) {
    let handlers = ongoing.handlers.take();
    cx.hold(&handlers);
    // document.open() can replace the stream synchronously in a handler.
    // Removing a frame is different: a handler from its still-active parent
    // can run. invoke_handler checks each callback's own realm.
    let stream = window.scripts.rewrites.get();
    let promises: Vec<Value> = cx.in_realm(window.realm, |cx| {
        handlers
            .iter()
            .take_while(|_| window.scripts.rewrites.get() == stream)
            .map(|handler| invoke_handler(cx, *handler, &[]))
            .collect()
    });
    let (own, now) = (window.clone(), ongoing.clone());
    wait_for_all(cx, promises, move |cx, result| {
        if !is_active(&own) || !is_ongoing(&own, &now) || signals::is_aborted(cx, now.signal) {
            return;
        }
        match result {
            Ok(()) => succeed(cx, &own, &now),
            Err(error) => {
                cx.hold(&[error]);
                finish(cx, &own, &now, false);
                if is_ongoing(&own, &now) {
                    abort(cx, &own, Some(error));
                }
            }
        }
    });
}

pub(super) fn is_ongoing(window: &Window, ongoing: &Rc<Ongoing>) -> bool {
    window.navigation.ongoing.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, ongoing))
}

/// Capture both promise owners before focus, abort or completion listeners
/// can start another navigation. Keep the transition observable during dispatch.
fn take_completion(cx: &mut Cx, window: &Window) -> (Option<Rc<Tracker>>, Option<Value>) {
    let tracker = window.navigation.tracker.take();
    if let Some(tracker) = &tracker {
        tracker.hold(cx);
    }
    let transition = window.navigation.transition.get();
    if let Some(object) = transition {
        cx.hold(&[object]);
    }
    (tracker, transition)
}

fn succeed(cx: &mut Cx, window: &Rc<Window>, ongoing: &Rc<Ongoing>) {
    let api = &window.navigation;
    api.ongoing.take();
    let (tracker, completed) = take_completion(cx, window);
    finish(cx, window, ongoing, true);
    cx.in_realm(window.realm, |cx| {
        if let Some(tracker) = tracker {
            tracker.finished(cx);
        }
        if is_active(window)
            && let Ok(target) = object(cx, window)
        {
            events::fire(cx, target, "navigatesuccess", false, false);
        }
        if let Some(transition) = completed.and_then(|value| cx.state_of::<Transition>(value)) {
            resolve(cx, transition.finished, Value::Undefined);
        }
    });
    if api.transition.get() == completed {
        api.transition.set(None);
    }
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent-finish>
fn finish(cx: &mut Cx, window: &Rc<Window>, ongoing: &Ongoing, went_well: bool) {
    let stage = ongoing.stage.get();
    if !matches!(stage, Stage::Committed | Stage::Scrolled) {
        return;
    }
    // Successful completion has already unlinked the event. Blur listeners
    // can collect it or start a new transition before focus is installed.
    cx.hold(&[ongoing.signal]);
    let transition = window.navigation.transition.get();
    let superseded = |cx: &Cx| {
        !is_active(window)
            || window.navigation.transition.get() != transition
            || signals::is_aborted(cx, ongoing.signal)
    };
    let moved = window.navigation.focus_moved.replace(false);
    if !moved && ongoing.resets_focus.get() != Some(false) && !superseded(cx) {
        cx.in_realm(window.realm, |cx| focus::reset_after_navigation(cx, &superseded));
    }
    if went_well
        && stage == Stage::Committed
        && ongoing.scrolls.get() != Some(false)
        && is_active(window)
        && window.navigation.ongoing.borrow().is_none()
    {
        ongoing.scroll(cx, window);
    }
    ongoing.stage.set(Stage::Finished);
}

/// Window.stop() requires a navigation ID. A top-level back() fires navigate
/// during the cancellation check, before setting "traversal". Interception
/// returns false there; commit resumes history application after precommit.
/// The wait itself assigns no ID, unlike an intercepted fragment navigation.
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#nav-stop>
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled>
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#inner-navigate-event-firing-algorithm>
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#commit-a-navigate-event>
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step>
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-fragid>
pub fn can_stop(window: &Window) -> bool {
    !window.is_leaving.get() && window.navigation.ongoing.borrow().as_ref().is_none_or(|n| n.entry.is_none())
}

/// Supersession includes navigations started synchronously by abort and
/// navigateerror listeners. Canceling a single dispatched event does not.
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-aborting-navigation>
pub fn abort_all(cx: &mut Cx, window: &Rc<Window>) {
    abort_while(cx, window, || true);
}

/// A nested document.open() stops the old stream itself. Its replacement
/// can already have a pending navigation when the outer listener returns.
pub fn abort_while(cx: &mut Cx, window: &Rc<Window>, current: impl Fn() -> bool) {
    while current() && window.navigation.ongoing.borrow().is_some() {
        abort(cx, window, None);
    }
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#abort-the-ongoing-navigation>
pub(super) fn abort(cx: &mut Cx, window: &Rc<Window>, error: Option<Value>) {
    let api = &window.navigation;
    let Some(ongoing) = api.ongoing.take() else { return };
    // A retained precommit controller traces the event even after abort.
    // Release callbacks that can no longer run; active batches have their
    // own roots for the duration of invocation.
    ongoing.precommit.take();
    ongoing.handlers.take();
    api.agreed.take();
    let (tracker, completed) = take_completion(cx, window);
    api.focus_moved.set(false);
    cx.hold(&[ongoing.event, ongoing.signal]);
    // Capture the initiating script before abort listeners can reenter.
    // Rejected handlers instead report the original exception's location.
    let caller = error.is_none().then(|| {
        let realm = cx.vm.caller_realm();
        let is_own = realm == window.realm
            || cx.world.window_in(realm).is_some_and(|caller| caller.origin == window.origin);
        let place = if is_own { cx.vm.reportable_position() } else { None };
        // Without a script, such as for the user, it is about the document.
        place.unwrap_or_else(|| (cx.world.info(window.document.get()).url.borrow().to_string(), 0, 0))
    });
    cx.in_realm(window.realm, |cx| {
        let error = error.unwrap_or_else(|| cx.new_exception("AbortError", "The navigation was aborted"));
        cx.hold(&[error]);
        if let Some(event) = cx.state_of::<Event>(ongoing.event).filter(|event| event.dispatching.get()) {
            event.canceled.set(true);
        }
        signals::abort(cx, ongoing.signal, error);
        if let Some(tracker) = tracker {
            tracker.failed(cx, error);
        }
        if (is_active(window) || api.is_ending.get())
            && let Ok(target) = object(cx, window)
        {
            // Reporting the reason must not run a user-defined conversion
            // that can start another navigation or detach the frame.
            let message = match cx.state_of::<DomException>(error) {
                Some(exception) => format!("{}: {}", exception.name, exception.message),
                None => cx.vm.describe_exception(error).lines().next().unwrap_or_default().to_owned(),
            };
            // Rejection can arrive long after the throw. The current script
            // and the VM's last exception can both belong to other work.
            let trace = cx.vm.error_trace(error);
            let (file, line, column) = trace
                .map(crate::html::error::place)
                .or_else(|| caller.map(|(file, line, column)| (file, line.into(), column.into())))
                .unwrap_or_default();
            let message = cx.vm.new_string(&message);
            cx.hold(&[message]);
            let fields = [
                ("error", error),
                ("message", message),
                ("filename", cx.vm.new_string(&file)),
                ("lineno", line.into()),
                ("colno", column.into()),
            ];
            let event = events::create(cx, "ErrorEvent", "navigateerror", [false; 3], &fields);
            events::dispatch(cx, target, event);
        }
        if let Some(transition) = completed.and_then(|value| cx.state_of::<Transition>(value)) {
            reject(cx, transition.committed, error);
            reject(cx, transition.finished, error);
        }
    });
    if api.transition.get() == completed {
        api.transition.set(None);
    }
}

/// A window goes away for good: nothing that it began goes on.
pub fn gone(cx: &mut Cx, window: &Rc<Window>) {
    // Listeners may still hear of what ends here, but not of what they begin.
    window.navigation.is_ending.set(true);
    abort(cx, window, None);
    window.navigation.is_ending.set(false);
    abort_all(cx, window);
    let waiting = window.navigation.traversing.take();
    for (_, tracker) in &waiting {
        tracker.hold(cx);
    }
    for (_, tracker) in waiting {
        cx.in_realm(window.realm, |cx| {
            let error = cx.new_exception("AbortError", "The document is gone");
            tracker.failed(cx, error);
        });
    }
}

/// Whether a traversal of a window waits for what intercepted it.
pub fn holds_traversal(window: &Window) -> bool {
    window.navigation.ongoing.borrow().as_ref().is_some_and(|ongoing| {
        ongoing.entry.is_some() && matches!(ongoing.stage.get(), Stage::Untouched | Stage::Intercepted)
    })
}

/// A window does not go to the entry with a key, as something else objected
/// before its own listeners heard of that.
pub fn refused(cx: &mut Cx, window: &Rc<Window>, key: &str) {
    fail_waiting(cx, window, |of, _| of == key, ["AbortError", "The traversal was canceled"]);
}

/// A method wanted to go to an entry, which did not work.
pub fn not_there(cx: &mut Cx, window: &Rc<Window>, queued: &Rc<Tracker>, blocked: session::Blocked) {
    let reason = match blocked {
        session::Blocked::Missing => ["InvalidStateError", "The window cannot go to this entry"],
        session::Blocked::Sandbox => ["SecurityError", "A sandbox keeps the window from moving others"],
    };
    fail_waiting(cx, window, |_, tracker| Rc::ptr_eq(tracker, queued), reason);
}

fn fail_waiting(
    cx: &mut Cx,
    window: &Rc<Window>,
    is_meant: impl Fn(&str, &Rc<Tracker>) -> bool,
    [name, message]: [&str; 2],
) {
    let tracker = {
        let mut waiting = window.navigation.traversing.borrow_mut();
        let place = waiting.iter().position(|(key, tracker)| is_meant(key, tracker));
        place.map(|place| waiting.remove(place).1)
    };
    if let Some(tracker) = tracker {
        // Removing the tracker above also removed its JS roots.
        tracker.hold(cx);
        cx.in_realm(window.realm, |cx| {
            let error = cx.new_exception(name, message);
            cx.hold(&[error]);
            tracker.failed(cx, error);
        });
    }
}

/// Runs something once all promises are fulfilled or one is rejected:
/// <https://webidl.spec.whatwg.org/#wait-for-all>
fn wait_for_all(cx: &mut Cx, mut promises: Vec<Value>, done: impl Fn(&mut Cx, Result<(), Value>) + 'static) {
    if promises.is_empty() {
        promises.push(promise_of(cx, Ok(Value::Undefined)));
    }
    let (left, done) = (Rc::new(Cell::new(promises.len())), Rc::new(done));
    for promise in promises {
        let (left, done) = (left.clone(), done.clone());
        let after = react(cx, promise, &[], move |cx, _, result| {
            match result {
                Ok(_) if left.get() == 1 => {
                    left.set(0);
                    done(cx, Ok(()));
                }
                Ok(_) => left.set(left.get().saturating_sub(1)),
                Err(error) if left.get() > 0 => {
                    left.set(0);
                    done(cx, Err(error));
                }
                Err(_) => {}
            }
            Ok(Value::Undefined)
        });
        set_handled(cx, after);
    }
}

/// How a document came here:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationactivation>
struct Activation {
    from: Cell<Value>,
    entry: Cell<Value>,
    kind: Cell<&'static str>,
}

impl State for Activation {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.from.get());
        tracer.value(self.entry.get());
    }
}

pub const ACTIVATION: Interface = interface("NavigationActivation").members(&[
    Get("from", |cx| Ok(cx.state::<Activation>()?.from.get())),
    Get("entry", |cx| Ok(cx.state::<Activation>()?.entry.get())),
    Get("navigationType", |cx| {
        let kind = cx.state::<Activation>()?.kind.get();
        cx.new_string(kind)
    }),
]);

/// Tells a document that another one takes its place, and which, if it may know:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#fire-the-pageswap-event>
///
/// The two can have a view transition, but not if the user typed the address:
/// <https://drafts.csswg.org/css-view-transitions-2/#navigation-can-trigger-a-cross-document-view-transition>
pub fn swap(cx: &mut Cx, window: &Rc<Window>, to: Option<(Url, Kind)>, is_typed: bool) {
    window.is_leaving.set(true);
    // What came here from another document was for this one alone.
    window.view.take_captured();
    let transition = match &to {
        Some((_, kind)) if *kind != Kind::Reload && !is_typed => {
            cx.in_realm(window.realm, |cx| view_transition::depart(cx, window))
        }
        _ => None,
    };
    cx.hold(&[transition.unwrap_or(Value::Null)]);
    if crate::window::listens(cx, window, "pageswap") {
        tell_of_swap(cx, window, to, transition);
    }
    if let Some(transition) = transition {
        cx.in_realm(window.realm, |cx| view_transition::capture(cx, window, transition));
    }
}

fn tell_of_swap(cx: &mut Cx, window: &Rc<Window>, to: Option<(Url, Kind)>, transition: Option<Value>) {
    cx.in_realm(window.realm, |cx| {
        let activation = to.map(|(url, kind)| upcoming(cx, window, url, &kind));
        let activation = activation.and_then(Result::ok).unwrap_or(Value::Null);
        cx.hold(&[activation]);
        let transition = transition.unwrap_or(Value::Null);
        let fields = [("activation", activation), ("viewTransition", transition)];
        let event = events::create(cx, "PageSwapEvent", "pageswap", [false; 3], &fields);
        events::dispatch_as(cx, window.this.into(), event, true);
    });
}

/// How the next document comes here, for the one that is still there.
fn upcoming(cx: &mut Cx, window: &Rc<Window>, url: Url, kind: &Kind) -> JsResult {
    let (Some(from), Some(old)) = (current(cx, window), window.navigable.entries.current()) else {
        return Ok(Value::Null);
    };
    cx.hold(&[from]);
    let entry = match kind {
        Kind::Reload => from,
        Kind::Traverse(id) => {
            let is_meant = |entry: &&Entry| entry.id == *id && entry.origin == window.origin;
            let entry = window.navigable.entries.all.borrow().iter().find(is_meant).cloned();
            let Some(entry) = entry else { return Ok(Value::Null) };
            wrap(cx, window, &entry)
        }
        Kind::New | Kind::Replace => {
            let mut entry = Entry::new(url, session::next_serial());
            entry.origin = window.origin.clone();
            if *kind == Kind::Replace {
                entry.key = old.key;
            }
            cx.create("NavigationHistoryEntry", super::entry::HistoryEntry::new(window, entry))?
        }
    };
    cx.hold(&[entry]);
    let activation = Activation { from: from.into(), entry: entry.into(), kind: name_of(kind).into() };
    cx.create("NavigationActivation", activation)
}

pub fn activation(cx: &mut Cx, window: &Rc<Window>) -> JsResult {
    let known = window.navigation.activation.borrow().clone();
    let Some((kind, from, entry)) = known else { return Ok(Value::Null) };
    if !super::is_enabled(window) || entry.origin != window.origin {
        return Ok(Value::Null);
    }
    // History may have changed before the first read of window.navigation.
    // A discarded entry belongs only to the activation, never the live list.
    let (visible, _) = super::known(window);
    let snapshot = |cx: &mut Cx, entry: Entry| {
        if let Some(live) = visible.iter().find(|live| live.id == entry.id && live.origin == window.origin) {
            Ok(wrap(cx, window, live))
        } else {
            cx.create("NavigationHistoryEntry", super::entry::HistoryEntry::new(window, entry))
        }
    };
    // Reload selects the same history entry for both properties. If script
    // replaced it before first access, the live wrapper cache can no longer
    // unify them. Use the post-reload snapshot, including its updated state.
    // HTML: update document for history step application (previousEntryIndex).
    let same = from.as_ref().is_some_and(|old| old.id == entry.id && old.origin == entry.origin);
    let entry = snapshot(cx, entry)?;
    cx.hold(&[entry]);
    let from = match from {
        Some(_) if same => entry,
        Some(old) => snapshot(cx, old)?,
        None => Value::Null,
    };
    cx.hold(&[from]);
    let activation = Activation { from: from.into(), entry: entry.into(), kind: kind.into() };
    cx.create("NavigationActivation", activation)
}

/// A cached document retains its NavigationActivation object across pageshow.
pub(super) fn refresh_activation(cx: &mut Cx, window: &Rc<Window>, object: Value) {
    let Some(activation) = cx.state_of::<Activation>(object) else { return };
    let Some((kind, from, entry)) = window.navigation.activation.borrow().clone() else { return };
    let entry = wrap(cx, window, &entry);
    cx.hold(&[entry]);
    let from = from.map_or(Value::Null, |old| wrap(cx, window, &old));
    activation.from.set(from);
    activation.entry.set(entry);
    activation.kind.set(kind);
}
