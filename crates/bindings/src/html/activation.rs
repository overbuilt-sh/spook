//! What a click on an element does:
//! <https://dom.spec.whatwg.org/#eventtarget-activation-behavior>

use super::navigable::Trip;
use super::navigation::Cause;
use super::overlays::{command, popover};
use super::{files, focus, forms, html_name, navigable, navigation, pickers};
use crate::dom::{events, mutation};
use crate::embedder::{ReferrerPolicy, Request};
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_js::Value;
use spook_net::policies::Sandbox;

/// What a click changed before anyone was told, to take it back.
pub enum Undo {
    Checkbox { checked: bool, indeterminate: bool },
    Radio { previous: Option<NodeId> },
}

fn input_type(cx: &Cx, node: NodeId) -> &'static str {
    cx.world.document.borrow().element(node).map_or("", |e| e.input_type())
}

/// `element.click()`
pub fn click(cx: &mut Cx, node: NodeId) {
    synthetic_click(cx, node, None, false);
}

/// The user clicked an element without a pointer, such as with a key.
pub fn press(cx: &mut Cx, node: NodeId) {
    synthetic_click(cx, node, None, true);
}

/// What a click on a label tells its control as well.
const PASSED_ON: [&str; 15] = [
    "pointerId",
    "pointerType",
    "isPrimary",
    "detail",
    "button",
    "buttons",
    "clientX",
    "clientY",
    "screenX",
    "screenY",
    "shiftKey",
    "ctrlKey",
    "altKey",
    "metaKey",
    "pressure",
];

/// <https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-synthetic-pointer-event>
///
/// `from` is the click on a label that this one follows from.
fn synthetic_click(cx: &mut Cx, node: NodeId, from: Option<Value>, is_trusted: bool) {
    if cx.world.document.borrow().is_disabled(node) {
        return;
    }
    // A label may be inside of what it clicks.
    if cx.world.input.clicking.borrow().contains(&node) {
        return;
    }
    cx.world.input.clicking.borrow_mut().push(node);
    if let Ok(target) = cx.wrap(node) {
        let kind = cx.vm.new_string("");
        let mut fields = vec![("view", cx.window().this.into())];
        match from.and_then(|from| cx.state_of::<events::Event>(from)) {
            Some(from) => {
                let known = PASSED_ON.iter().map(|name| (*name, from.field(name)));
                fields.extend(known.filter(|(_, value)| !value.is_nullish()));
            }
            None => fields.extend([("pointerId", (-1.0).into()), ("pointerType", kind)]),
        }
        let event = events::create(cx, "PointerEvent", "click", [true; 3], &fields);
        if let Some(event) = cx.state_of::<events::Event>(event) {
            event.trusted.set(is_trusted);
        }
        events::dispatch(cx, target, event);
    }
    cx.world.input.clicking.borrow_mut().retain(|n| *n != node);
}

pub fn has_behavior(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let Some(element) = document.element(node) else { return false };
    match element.name.as_str() {
        "a" => element.link().is_some(),
        "area" => element.is_html("area") && element.attr("href").is_some(),
        "button" | "input" | "label" => element.namespace == spook_dom::Namespace::Html,
        "summary" => focus::is_details_summary(&document, node),
        _ => false,
    }
}

/// <https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior>
pub fn before(cx: &mut Cx, node: NodeId) -> Option<Undo> {
    if html_name(cx, node) != "input" {
        return None;
    }
    match input_type(cx, node) {
        "checkbox" => {
            let mut document = cx.world.document.borrow_mut();
            let element = document.element_mut(node)?;
            let checked = element.is_checked();
            let extra = element.extra_mut();
            extra.checked = Some(!checked);
            let indeterminate = std::mem::replace(&mut extra.indeterminate, false);
            Some(Undo::Checkbox { checked, indeterminate })
        }
        "radio" => {
            let previous = {
                let document = cx.world.document.borrow();
                let is_checked = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_checked());
                std::iter::once(node).chain(forms::radio_group(&document, node)).find(is_checked)
            };
            forms::set_checked(cx, node, true);
            Some(Undo::Radio { previous })
        }
        _ => None,
    }
}

pub fn cancel(cx: &mut Cx, node: NodeId, undo: Undo) {
    match undo {
        Undo::Checkbox { checked, indeterminate } => {
            if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
                let extra = element.extra_mut();
                extra.checked = Some(checked);
                extra.indeterminate = indeterminate;
            }
        }
        Undo::Radio { previous: Some(previous) } => forms::set_checked(cx, previous, true),
        Undo::Radio { previous: None } => forms::set_checked(cx, node, false),
    }
}

pub fn run(cx: &mut Cx, node: NodeId, event: Value) {
    let disabled = cx.world.document.borrow().is_disabled(node);
    if disabled {
        return;
    }
    let is_user = cx.state_of::<events::Event>(event).is_some_and(|event| event.trusted.get());
    let outer = cx.world.input.is_by_user.replace(is_user);
    activate(cx, node, event, is_user);
    cx.world.input.is_by_user.set(outer);
}

fn activate(cx: &mut Cx, node: NodeId, event: Value, is_user: bool) {
    let clicked = cx.state_of::<events::Event>(event).and_then(|e| cx.node_of(e.target.get()));
    match html_name(cx, node).as_str() {
        "a" | "area" | "" => {
            let beside = cx.world.input.beside.get().filter(|_| is_user);
            follow(cx, node, beside);
        }
        "button" => {
            let (has_form, submits, resets) = {
                let document = cx.world.document.borrow();
                let kind = document.element(node).and_then(|e| e.attr("type")).unwrap_or("");
                let is_button = kind.eq_ignore_ascii_case("button");
                let has_form = forms::owner(&document, node).is_some() && !is_button;
                (has_form, forms::is_submit_button(&document, node), kind.eq_ignore_ascii_case("reset"))
            };
            match has_form {
                true if submits => submit(cx, node),
                true if resets => reset(cx, node),
                true => {}
                false if !super::is_shown(cx, node) => {}
                false => command::activate(cx, node, clicked),
            }
        }
        "input" => match input_type(cx, node) {
            kind @ ("submit" | "image" | "reset" | "button") => {
                match kind {
                    "reset" => reset(cx, node),
                    "button" => {}
                    _ => {
                        let at = if kind == "image" { place_in(cx, node, event) } else { [0; 2] };
                        cx.world.input.clicked_at.set(at);
                        submit(cx, node);
                        cx.world.input.clicked_at.set([0; 2]);
                    }
                }
                popover::activate(cx, node, clicked);
            }
            "file" => files::choose(cx, node),
            "color" => _ = pickers::open(cx, node),
            "checkbox" | "radio" => {
                let is_connected = cx.world.document.borrow().is_connected(node);
                if is_connected {
                    fire_input(cx, node);
                    events::fire_at(cx, node, "change", true, false);
                }
            }
            _ => {}
        },
        "label" => {
            let control = forms::labeled(&cx.world.document.borrow(), node);
            let Some(control) = control else { return };
            let is_inside =
                clicked.is_some_and(|t| cx.world.document.borrow().is_inclusive_descendant(t, control));
            if !is_inside {
                if focus::is_focusable(cx, control) {
                    focus::set(cx, Some(control), false);
                }
                // It is as real as the click on the label.
                synthetic_click(cx, control, Some(event), is_user);
            }
        }
        "summary" => {
            let details = cx.world.document.borrow().parent(node);
            if let Some(details) = details {
                if mutation::attr(cx, details, "open").is_some() {
                    mutation::remove_attr(cx, details, "open");
                } else {
                    mutation::set_attr(cx, details, "open", "");
                }
            }
        }
        _ => {}
    }
}

/// Where in an element the user clicked, from its corner:
/// <https://html.spec.whatwg.org/multipage/input.html#concept-input-type-image-coordinate>
fn place_in(cx: &mut Cx, node: NodeId, event: Value) -> [i32; 2] {
    let Some(event) = cx.state_of::<events::Event>(event).filter(|event| event.trusted.get()) else {
        return [0; 2];
    };
    let place = ["clientX", "clientY"].map(|name| event.field(name).as_number());
    let ([Some(x), Some(y)], Some(area)) = (place, cx.view_of(node).boxes(node).first().copied()) else {
        return [0; 2];
    };
    [x - area.x, y - area.y].map(|at| at.max(0.0) as i32)
}

/// An `input` event for a change that was not typed.
pub fn fire_input(cx: &mut Cx, node: NodeId) {
    if let Ok(target) = cx.wrap(node) {
        let event = events::create(cx, "Event", "input", [true, false, true], &[]);
        events::dispatch(cx, target, event);
    }
}

/// <https://html.spec.whatwg.org/multipage/links.html#following-hyperlinks-2>
///
/// `beside` has the link open in another tab, which is in front if true.
pub fn follow(cx: &mut Cx, node: NodeId, beside: Option<bool>) {
    let href = crate::svg::animated::address(cx, node);
    if let Some(url) = href.and_then(|href| cx.world.resolve(node, &href))
        && super::is_shown(cx, node)
    {
        let realm = cx.world.window_for(node).unwrap_or_else(|| cx.window()).realm;
        let target = target_of(cx, node, None);
        let rel = mutation::attr(cx, node, "rel").unwrap_or_default().to_ascii_lowercase();
        let has = |word: &str| rel.split_ascii_whitespace().any(|w| w == word);
        let is_apart = has("noopener") || has("noreferrer");
        let policy =
            if has("noreferrer") { ReferrerPolicy::NoReferrer } else { navigable::referrer_policy(cx, node) };
        let has_opener = !is_apart && (has("opener") || !target.eq_ignore_ascii_case("_blank"));
        let download = mutation::attr(cx, node, "download");
        let reason = Cause { is_by_user: cx.world.input.is_by_user.get(), element: Some(node) };
        cx.in_realm(realm, |cx| {
            if let Some(is_in_front) = beside
                && navigable::open_beside(cx, url.clone(), is_in_front, policy)
            {
                return;
            }
            if let Some(name) = &download {
                // What another site has is only a file if it says so.
                let is_own = matches!(url.scheme(), "blob" | "data") || url.origin() == cx.window().origin;
                let may = is_own && cx.window().sandbox.allows(Sandbox::DOWNLOADS);
                let name = Some(name.clone()).filter(|name| !name.is_empty());
                let mut request =
                    Request::get(url.clone(), cx.world.info(cx.window().document.get()).client());
                request.referrer_policy = policy;
                if may && !navigation::may_download(cx, &url, name.as_deref(), reason) {
                    return;
                }
                if may && cx.world.embedder.download(request, name) {
                    return;
                }
            }
            if let Some((navigable, _)) = navigable::choose(cx, &target, has_opener, Some(&url)) {
                let trip = Trip { referrer_policy: policy, reason, ..Trip::default() };
                navigable::navigate_with(cx, &navigable, url, trip);
            }
        });
    }
}

/// The name of the window that a link or form is for:
/// <https://html.spec.whatwg.org/multipage/semantics.html#get-an-element's-target>
pub fn target_of(cx: &Cx, node: NodeId, own: Option<String>) -> String {
    // One that is empty is as good as none, as in other browsers.
    let own = own.or_else(|| mutation::attr(cx, node, "target")).filter(|target| !target.is_empty());
    let target = own.or_else(|| {
        let document = cx.world.document.borrow();
        let mut all = document.descendants(document.owner(node)).filter_map(|n| document.element(n));
        all.find(|e| e.is_html("base") && e.attr("target").is_some())
            .and_then(|e| e.attr("target").map(str::to_owned))
    });
    target.unwrap_or_default()
}

fn submit(cx: &mut Cx, button: NodeId) {
    let form = forms::owner(&cx.world.document.borrow(), button);
    if let Some(form) = form {
        forms::try_submit(cx, form, Some(button));
    }
}

fn reset(cx: &mut Cx, button: NodeId) {
    let form = forms::owner(&cx.world.document.borrow(), button);
    if let Some(form) = form {
        forms::reset(cx, form);
    }
}
