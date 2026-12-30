//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-navigateevent-interface>

use super::entry::Destination;
use super::ongoing::{self, Ongoing, Stage};
use super::{Going, is_active, is_enabled, is_used, name_of, object, wrap};
use crate::dom::abort;
use crate::dom::events::{self, Event};
use crate::embedder::{Kind, State as Stored};
use crate::html::form_data::FormData;
use crate::html::{history, location, structured_clone, user_activation};
use crate::webidl::Member::{Field, Method};
use crate::webidl::{self, Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

const KINDS: webidl::Field = webidl::Field::OneOf(&["push", "replace", "reload", "traverse"]);

pub const NAVIGATE_EVENT: Interface = interface("NavigateEvent")
    .extends("Event")
    .constructor(2, |cx| {
        let options = cx.dict(1)?;
        let destination = cx.member(options, "destination")?.unwrap_or_default();
        let signal = cx.member(options, "signal")?.unwrap_or_default();
        if !cx.is(destination, "NavigationDestination") || !cx.is(signal, "AbortSignal") {
            return cx.type_error("The options destination and signal are needed");
        }
        let info = cx.member(options, "info")?.unwrap_or_default();
        let download = match cx.member(options, "downloadRequest")? {
            Some(name) if !name.is_nullish() => {
                let name = cx.text(name)?;
                cx.new_string(&name)?
            }
            _ => Value::Null,
        };
        let event = events::construct(cx)?;
        if let Some(event) = cx.state_of::<Event>(event) {
            event.set_field("info", info);
            event.set_field("downloadRequest", download);
        }
        Ok(event)
    })
    .members(&[
        Field("navigationType", KINDS),
        Field("destination", webidl::Field::Required),
        Field("canIntercept", webidl::Field::Bool),
        Field("userInitiated", webidl::Field::Bool),
        Field("hashChange", webidl::Field::Bool),
        Field("signal", webidl::Field::Required),
        Field("formData", webidl::Field::Object),
        Field("downloadRequest", webidl::Field::Any),
        Field("info", webidl::Field::Any),
        Field("hasUAVisualTransition", webidl::Field::Bool),
        Field("sourceElement", webidl::Field::Object),
        Method("intercept", 0, intercept),
        Method("scroll", 0, |cx| {
            let (window, ongoing) = shared_checks(cx)?;
            match ongoing.filter(|ongoing| ongoing.stage.get() == Stage::Committed) {
                Some(ongoing) => ongoing.scroll(cx, &window),
                None => {
                    return cx.throw("InvalidStateError", "The navigation has not committed, or scrolled");
                }
            }
            Ok(Value::Undefined)
        }),
    ]);

pub const CHANGE_EVENT: Interface = events::event(
    "NavigationCurrentEntryChangeEvent",
    &[Field("navigationType", webidl::Field::Any), Field("from", webidl::Field::Required)],
)
.constructor(2, |cx| {
    let options = cx.dict(1)?;
    let from = cx.member(options, "from")?.unwrap_or_default();
    if !cx.is(from, "NavigationHistoryEntry") {
        return cx.type_error("The option from is not a NavigationHistoryEntry");
    }
    if let Some(kind) = cx.member(options, "navigationType")?.filter(|kind| !kind.is_nullish())
        && !matches!(cx.text(kind)?.as_str(), "push" | "replace" | "reload" | "traverse")
    {
        return cx.type_error("There is no such navigationType");
    }
    events::construct(cx)
});

/// The window of an event and its navigation, if a script may still change that:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent-perform-shared-checks>
fn shared_checks(cx: &mut Cx) -> JsResult<(Rc<Window>, Option<Rc<Ongoing>>)> {
    // A borrowed method runs in its own realm. NavigateEvent is a platform
    // object, not a function: use the event's original realm even when the
    // listener or the method belongs to another same-origin window.
    let Some(window) = cx.platform().and_then(|event| cx.world.window_in(event.realm)) else {
        return cx.throw("InvalidStateError", "The document is gone");
    };
    if !is_active(&window) {
        return cx.throw("InvalidStateError", "The document is gone");
    }
    let event = cx.state::<Event>()?;
    if !event.trusted.get() {
        return cx.throw("SecurityError", "The event was made by a script");
    }
    if event.canceled.get() {
        return cx.throw("InvalidStateError", "The navigation was canceled");
    }
    let this = cx.this;
    let ongoing = window.navigation.ongoing.borrow().clone().filter(|ongoing| ongoing.event == this);
    Ok((window, ongoing))
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-intercept>
fn intercept(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let function = |cx: &mut Cx, name: &str| -> JsResult<Option<Value>> {
        let value = cx.member(options, name)?;
        match value {
            Some(value) if !cx.vm.is_function(value) => cx.type_error("The handler is not a function"),
            Some(value) => {
                // Later dictionary getters can run script and collect a callback.
                cx.hold(&[value]);
                Ok(Some(value))
            }
            value => Ok(value),
        }
    };
    let choice = |cx: &mut Cx, name: &str| -> JsResult<Option<bool>> {
        match cx.member_string(options, name)?.as_deref() {
            None => Ok(None),
            Some("after-transition") => Ok(Some(true)),
            Some("manual") => Ok(Some(false)),
            Some(_) => cx.type_error(&format!("There is no such {name}")),
        }
    };
    let focus = choice(cx, "focusReset")?;
    let handler = function(cx, "handler")?;
    let precommit = function(cx, "precommitHandler")?;
    let scroll = choice(cx, "scroll")?;
    let (_, ongoing) = shared_checks(cx)?;
    let event = cx.state::<Event>()?;
    if event.field("canIntercept") != Value::TRUE {
        return cx.throw("SecurityError", "This navigation cannot be intercepted");
    }
    let Some(ongoing) = ongoing.filter(|_| event.dispatching.get()) else {
        return cx.throw("InvalidStateError", "The event is over");
    };
    if let Some(precommit) = precommit {
        if !event.cancelable.get() {
            return cx.throw("InvalidStateError", "This navigation cannot be held back");
        }
        ongoing.precommit.borrow_mut().push(precommit);
    }
    ongoing.stage.set(Stage::Intercepted);
    ongoing.handlers.borrow_mut().extend(handler);
    if focus.is_some() {
        ongoing.resets_focus.set(focus);
    }
    if scroll.is_some() {
        ongoing.scrolls.set(scroll);
    }
    Ok(Value::Undefined)
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#inner-navigate-event-firing-algorithm>
pub fn ask(cx: &mut Cx, window: &Rc<Window>, going: Going) -> bool {
    let api = &window.navigation;
    let tracker = match &going.entry {
        Some(entry) => {
            let mut waiting = api.traversing.borrow_mut();
            let place = waiting.iter().position(|(key, _)| *key == entry.key);
            place.map(|place| waiting.remove(place).1)
        }
        None => api.upcoming.take(),
    };
    if !is_active(window) {
        return false;
    }
    if !is_enabled(window) || !is_used(window) {
        return true;
    }
    if let Some(tracker) = &tracker {
        tracker.hold(cx);
    }
    ongoing::abort_all(cx, window);
    // Listeners may detach the window or prune the requested traversal.
    if !is_enabled(window)
        || going.entry.as_ref().is_some_and(|entry| {
            entry.origin != window.origin || !super::known(window).0.iter().any(|e| e.id == entry.id)
        })
    {
        if let Some(tracker) = tracker {
            let error = cx.new_exception("AbortError", "The navigation was superseded");
            tracker.failed(cx, error);
        }
        return false;
    }
    // A non-intercepted navigation started inside a completion listener has
    // no transition of its own, even while the outer event is dispatching.
    api.transition.set(None);
    *api.tracker.borrow_mut() = tracker.clone();
    let url = cx.world.info(window.document.get()).url.borrow().clone();
    let is_traversal = matches!(going.kind, Kind::Traverse(_));
    let is_cancelable = !is_traversal || (window.navigable.is_top() && going.stays);
    let can_intercept = history::can_become(&url, &going.url) && (going.stays || !is_traversal);
    let is_hash_change = going.stays
        && going.classic.is_none()
        && going.kind != Kind::Reload
        && location::is_same_document(&url, &going.url)
        && url.fragment() != going.url.fragment();
    let made = cx.in_realm(window.realm, |cx| -> JsResult<_> {
        let entry = going.entry.as_ref().map(|entry| wrap(cx, window, entry));
        let destination = cx.create(
            "NavigationDestination",
            Destination {
                url: going.url.clone().into(),
                entry,
                state: going.own.clone().into(),
                stays: going.stays,
            },
        )?;
        cx.hold(&[destination]);
        let signal = abort::new_signal(cx)?;
        cx.hold(&[signal]);
        let kind = cx.new_string(name_of(&going.kind))?;
        let download = cx.nullable(going.download.as_deref())?;
        let element = match going.cause.element {
            // Others do not get to see what is in this page.
            Some(node) if cx.world.window_for(node).is_some_and(|own| own.origin == window.origin) => {
                let node = events::retarget(cx, node, Some(window.document.get()));
                cx.wrap(node)?
            }
            _ => Value::Null,
        };
        let form = match going.form.clone() {
            Some(entries) => cx.create("FormData", FormData(entries.into()))?,
            None => Value::Null,
        };
        let info = tracker.as_ref().map(|tracker| tracker.info).unwrap_or_default();
        let fields = [
            ("navigationType", kind),
            ("destination", destination),
            ("canIntercept", can_intercept.into()),
            ("userInitiated", going.cause.is_by_user.into()),
            ("hashChange", is_hash_change.into()),
            ("signal", signal),
            ("formData", form),
            ("downloadRequest", download),
            ("info", info),
            ("sourceElement", element),
        ];
        let event = events::create(cx, "NavigateEvent", "navigate", [false, is_cancelable, false], &fields);
        Ok(Ongoing::new(event, signal, destination, &going, window.view.viewport_scroll_generation()))
    });
    let (Ok(ongoing), Ok(target)) = (made, object(cx, window)) else { return true };
    let ongoing = Rc::new(ongoing);
    *api.ongoing.borrow_mut() = Some(ongoing.clone());
    api.focus_moved.set(false);
    let goes_on = cx.in_realm(window.realm, |cx| events::dispatch(cx, target, ongoing.event));
    if !goes_on {
        if is_traversal {
            user_activation::use_up_history(cx);
        }
        if ongoing::is_ongoing(window, &ongoing) {
            ongoing::abort(cx, window, None);
        }
        return false;
    }
    if abort::is_aborted(cx, ongoing.signal) || !is_active(window) {
        return false;
    }
    if ongoing.stage.get() == Stage::Intercepted {
        return ongoing::intercepted(cx, window, &ongoing);
    }
    if !going.stays {
        // The next document tells whether this went well.
        api.tracker.take();
    } else if !is_traversal {
        ongoing::run_handlers(cx, window, &ongoing);
    }
    true
}

/// Lets a handler change where the navigation goes, before it commits.
pub struct Controller(pub Rc<Ongoing>, pub Rc<Window>);

impl State for Controller {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }
}

fn controlled(cx: &mut Cx) -> JsResult<Rc<Controller>> {
    let controller = cx.state::<Controller>()?;
    if !is_active(&controller.1)
        || controller.0.stage.get() != Stage::Intercepted
        || abort::is_aborted(cx, controller.0.signal)
    {
        return cx.throw("InvalidStateError", "The navigation has committed, or failed");
    }
    Ok(controller)
}

pub const CONTROLLER: Interface = interface("NavigationPrecommitController").members(&[
    Method("redirect", 1, |cx| {
        let address = cx.string(0)?;
        let options = cx.dict(1)?;
        let history = cx.member_string(options, "history")?;
        let info = cx.member(options, "info")?;
        let state = cx.member(options, "state")?;
        if history.as_deref().is_some_and(|history| !matches!(history, "auto" | "push" | "replace")) {
            return cx.type_error("There is no such way to change the history");
        }
        let controller = controlled(cx)?;
        let Controller(ongoing, window) = &*controller;
        if !matches!(*ongoing.kind.borrow(), Kind::New | Kind::Replace) {
            return cx.throw("InvalidStateError", "Only new entries can lead somewhere else");
        }
        let document = window.document.get();
        let Some(url) = cx.world.resolve_utf8(document, &address) else {
            return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
        };
        let current = cx.world.info(document).url.borrow().clone();
        if !history::can_become(&current, &url) {
            return cx.throw("SecurityError", "The document cannot have this address");
        }
        match history.as_deref() {
            Some("push") => *ongoing.kind.borrow_mut() = Kind::New,
            Some("replace") => *ongoing.kind.borrow_mut() = Kind::Replace,
            _ => {}
        }
        let destination = cx.state_of::<Destination>(ongoing.destination);
        if let Some(state) = state {
            let state = structured_clone::store_for_storage(cx, state).map(Stored::new)?;
            *ongoing.own.borrow_mut() = Some(state.clone());
            if let Some(destination) = &destination {
                *destination.state.borrow_mut() = Some(state);
            }
        }
        if let (Some(info), Some(event)) = (info, cx.state_of::<Event>(ongoing.event)) {
            event.set_field("info", info);
        }
        *ongoing.url.borrow_mut() = url.clone();
        if let Some(destination) = destination {
            *destination.url.borrow_mut() = url;
        }
        Ok(Value::Undefined)
    }),
    Method("addHandler", 1, |cx| {
        let handler = cx.function(0)?;
        let controller = controlled(cx)?;
        controller.0.handlers.borrow_mut().push(handler);
        Ok(Value::Undefined)
    }),
]);
