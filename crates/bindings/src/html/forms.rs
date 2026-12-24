//! <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html>

use super::navigable::Trip;
use super::navigation::Cause;
use super::validity::{self, Findings};
use super::{files, form_data, navigable};
use crate::dom::collection;
use crate::dom::text::{byte, length, replace};
use crate::dom::{events, mutation};
use crate::embedder::{Kind, ReferrerPolicy, Request};
use crate::webidl::Member::{self, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::Window;
use spook_dom::forms::{Access, access, as_number, has_number, sanitize, step_base, step_of};
pub use spook_dom::forms::{
    is_labelable, is_listed, is_submit_button, listed_with_images, option_text, option_value, owner,
    radio_group, range_limits, value,
};
use spook_dom::moments::{moment, moment_text};
use spook_dom::{Document, Element, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use spook_net::policies::Sandbox;
use std::rc::Rc;

// Forms and what belongs to them.

fn is_member(document: &Document, form: NodeId, node: NodeId) -> bool {
    owner(document, node) == Some(form)
        && !document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "image")
}

/// What `form.elements` has.
pub fn listed(document: &Document, form: NodeId) -> Vec<NodeId> {
    document.descendants(document.root_of(form)).filter(|n| is_member(document, form, *n)).collect()
}

pub fn form(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let form = owner(&cx.world.document.borrow(), node);
    cx.wrap_opt(form)
}

pub fn elements(cx: &mut Cx) -> JsResult {
    cx.cached("elements", |cx| {
        let form = cx.this_node()?;
        collection::live_in_tree(cx, "HTMLFormControlsCollection", form, move |document, n| {
            is_member(document, form, n)
        })
    })
}

/// `action` and `formaction`, which are the document's address if empty.
pub fn action(cx: &mut Cx, attribute: &str) -> JsResult {
    let node = cx.this_node()?;
    let value = mutation::attr(cx, node, attribute).filter(|v| !v.is_empty());
    let url = match &value {
        Some(value) => cx.world.resolve(node, value),
        None => Some(cx.world.info(node).url.borrow().clone()),
    };
    cx.new_string(url.as_ref().map_or(value.as_deref().unwrap_or(""), |url| url.as_str()))
}

pub fn set_checked(cx: &mut Cx, node: NodeId, checked: bool) {
    let mut document = cx.world.document.borrow_mut();
    if checked {
        for other in radio_group(&document, node) {
            if document.element(other).is_some_and(Element::is_checked)
                && let Some(element) = document.element_mut(other)
            {
                element.extra_mut().checked = Some(false);
            }
        }
    }
    if let Some(element) = document.element_mut(node) {
        element.extra_mut().checked = Some(checked);
    }
}

// Labels.

/// The control that a `<label>` is for.
pub fn labeled(document: &Document, label: NodeId) -> Option<NodeId> {
    let is_control = |n: &NodeId| document.element(*n).is_some_and(is_labelable);
    match document.element(label)?.attr("for") {
        Some(id) => document.element_by_id(document.root_of(label), id).filter(is_control),
        None => document.descendants(label).find(is_control),
    }
}

pub fn labels(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx
        .world
        .document
        .borrow()
        .element(node)
        .is_some_and(|e| e.input_type() == "hidden" && e.name == "input")
    {
        return Ok(Value::Null);
    }
    cx.cached("labels", |cx| labels_of(cx, node))
}

pub fn labels_of(cx: &mut Cx, node: NodeId) -> JsResult {
    collection::live_in_tree(cx, "NodeList", node, move |document, n| {
        document.element(n).is_some_and(|e| e.is_html("label")) && labeled(document, n) == Some(node)
    })
}

// Submitting.

/// `button.type`
pub fn button_type(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let kind = mutation::attr(cx, node, "type").unwrap_or_default();
    let is_submit = is_submit_button(&cx.world.document.borrow(), node);
    cx.new_string(match is_submit {
        true => "submit",
        false if kind.eq_ignore_ascii_case("reset") => "reset",
        false => "button",
    })
}

/// `form.requestSubmit(submitter)`
pub fn request_submit(cx: &mut Cx) -> JsResult {
    let (form, submitter) = (cx.this_node()?, cx.nullable_node(0)?);
    if let Some(button) = submitter {
        let (is_button, fits) = {
            let document = cx.world.document.borrow();
            (is_submit_button(&document, button), owner(&document, button) == Some(form))
        };
        if !is_button {
            return cx.type_error("The argument is not a submit button");
        }
        if !fits {
            return cx.throw("NotFoundError", "The button belongs to another form");
        }
    }
    try_submit(cx, form, submitter);
    Ok(Value::Undefined)
}

/// The user is done with a control, for `:user-valid` and `:user-invalid`.
fn used(cx: &Cx, node: NodeId) {
    let mut document = cx.world.document.borrow_mut();
    let was_used = document.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|extra| extra.was_used);
    if !was_used && let Some(element) = document.element_mut(node) {
        element.extra_mut().was_used = true;
    }
}

/// The user gave a control its value.
pub fn changed(cx: &mut Cx, node: NodeId) {
    used(cx, node);
    events::fire_at(cx, node, "change", true, false);
}

/// Submits a form unless its values or a script say no.
pub fn try_submit(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>) {
    let has = |cx: &Cx, node: NodeId, name: &str| mutation::attr(cx, node, name).is_some();
    if !super::is_shown(cx, form) || cx.world.input.submitting.borrow().contains(&form) {
        return;
    }
    cx.world.input.submitting.borrow_mut().push(form);
    let checks = !has(cx, form, "novalidate") && !submitter.is_some_and(|n| has(cx, n, "formnovalidate"));
    // From now on, the user may see what is wrong.
    let controls = listed_with_images(&cx.world.document.borrow(), form);
    controls.into_iter().for_each(|node| used(cx, node));
    let findings = if checks { validity::check_form(cx, form) } else { Findings::default() };
    let mut goes_on = findings.is_fine();
    if !goes_on {
        validity::report(cx, &findings);
    } else if let Ok(target) = cx.wrap(form) {
        let button = submitter.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null);
        let event =
            events::create(cx, "SubmitEvent", "submit", [true, true, false], &[("submitter", button)]);
        goes_on = events::dispatch(cx, target, event);
    }
    cx.world.input.submitting.borrow_mut().retain(|n| *n != form);
    if goes_on {
        // This replaces what listeners submitted.
        navigable::forget_plans(cx, form);
        submit(cx, form, submitter);
    }
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm>
pub fn submit(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>) {
    if !super::is_shown(cx, form) {
        return;
    }
    let is_in_sandbox = |window: Rc<Window>| !window.sandbox.allows(Sandbox::FORMS);
    if cx.world.window_for(form).is_some_and(is_in_sandbox) {
        return;
    }
    let Some(entries) = form_data::entry_list(cx, form, submitter) else { return };
    let choose = |own: &str, of_form: &str| {
        let value =
            submitter.and_then(|n| mutation::attr(cx, n, own)).or_else(|| mutation::attr(cx, form, of_form));
        value.unwrap_or_default()
    };
    let method = choose("formmethod", "method").to_ascii_lowercase();
    if method == "dialog" {
        let dialog = {
            let document = cx.world.document.borrow();
            document.ancestors(form).find(|n| document.element(*n).is_some_and(|e| e.is_html("dialog")))
        };
        if let Some(dialog) = dialog.filter(|n| mutation::attr(cx, *n, "open").is_some()) {
            let value = submitter.and_then(|n| mutation::attr(cx, n, "value"));
            super::overlays::dialog::close(cx, dialog, value, submitter);
        }
        return;
    }
    let action = choose("formaction", "action");
    let url = if action.is_empty() {
        Some(cx.world.info(form).url.borrow().clone())
    } else {
        cx.world.resolve(form, &action)
    };
    let Some(mut url) = url else { return };
    let own = submitter.and_then(|n| mutation::attr(cx, n, "formtarget"));
    let target = super::activation::target_of(cx, form, own);
    let window = cx.world.window_for(form).unwrap_or_else(|| cx.window());
    let element = submitter.or(Some(form));
    let reason = Cause { is_by_user: cx.world.input.is_by_user.get(), element };
    let chosen = cx.in_realm(window.realm, |cx| navigable::choose(cx, &target, true, Some(&url)));
    let Some((target, _)) = chosen else { return };
    let is_own = Rc::ptr_eq(&target, &window.navigable);
    let kind = Some(navigable::kind_for(cx, &target)).filter(|kind| is_own && *kind == Kind::Replace);
    let trip = Trip { kind, reason, form: Some(Rc::new(entries.clone())), ..Trip::default() };
    if !matches!(url.scheme(), "http" | "https" | "file") {
        // The network does not get to see these.
        if !cx.world.info(form).policies().allows_form(&url, &url, false) {
            return;
        }
        navigable::plan(cx, form, target, form_data::objects(&entries), move |cx, target| {
            navigable::navigate_with(cx, target, url, trip)
        });
        return;
    }
    let client = cx.world.info(form).client();
    let rel = mutation::attr(cx, form, "rel").unwrap_or_default().to_ascii_lowercase();
    let referrer_policy = if rel.split_ascii_whitespace().any(|word| word == "noreferrer") {
        ReferrerPolicy::NoReferrer
    } else {
        ReferrerPolicy::Unset
    };
    let charset = form_data::charset_of(cx, form);
    if method != "post" || url.scheme() == "file" {
        url.set_query(Some(&form_data::to_query(cx, &entries, charset)));
        let mut request = Request::get(url, client);
        request.is_form = true;
        request.referrer_policy = referrer_policy;
        navigable::plan(cx, form, target, form_data::objects(&entries), move |cx, target| {
            navigable::send(cx, target, request, trip)
        });
        return;
    }
    let (body, kind) = match form_data::encoding_of(cx, form, submitter).as_str() {
        "multipart/form-data" => {
            let (body, boundary) = form_data::to_multipart(cx, &entries, charset);
            (body, format!("multipart/form-data; boundary={boundary}"))
        }
        "text/plain" => (form_data::to_plain_text(cx, &entries, charset), "text/plain".to_owned()),
        _ => {
            let query = form_data::to_query(cx, &entries, charset);
            (query.into_bytes(), "application/x-www-form-urlencoded".to_owned())
        }
    };
    let mut request = Request::get(url, client);
    request.is_form = true;
    request.referrer_policy = referrer_policy;
    request.method = "POST".to_owned();
    request.headers.push(("Content-Type".to_owned(), kind));
    request.body = Some(body);
    navigable::plan(cx, form, target, form_data::objects(&entries), move |cx, target| {
        navigable::send(cx, target, request, trip)
    });
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#resetting-a-form>
pub fn reset(cx: &mut Cx, form: NodeId) {
    if cx.world.input.submitting.borrow().contains(&form) {
        return;
    }
    cx.world.input.submitting.borrow_mut().push(form);
    if events::fire_at(cx, form, "reset", true, true) {
        let mut document = cx.world.document.borrow_mut();
        let mut nodes = listed_with_images(&document, form);
        let selects: Vec<NodeId> = nodes.clone();
        nodes.extend(selects.into_iter().flat_map(|n| document.options(n)));
        for node in nodes {
            if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
                extra.value = None;
                extra.draft = None;
                extra.checked = None;
                extra.selection = (0, 0);
                extra.composing = None;
                extra.is_typed = false;
                extra.was_used = false;
            }
        }
        drop(document);
        super::custom_elements::form_reset(cx, form);
    }
    cx.world.input.submitting.borrow_mut().retain(|n| *n != form);
}

// Values.

/// Whether something is a date or time of the kind that a control is for.
pub fn is_moment(element: &Element, text: &str) -> bool {
    moment(element.input_type(), text).is_some()
}

pub fn input_value(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let is_file = cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "file");
    let value = match is_file {
        true => files::fake_path(cx, node),
        false => value(&cx.world.document.borrow(), node),
    };
    cx.new_string(&value)
}

pub fn set_input_value(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string_not_null(0)?);
    let kind = cx.world.document.borrow().element(node).map_or("text", Element::input_type);
    match access(kind) {
        Access::Value => set_value(cx, node, &text),
        Access::File if text.is_empty() => files::set(cx, node, Vec::new()),
        Access::File => return cx.throw("InvalidStateError", "Scripts cannot choose files"),
        _ => mutation::set_attr(cx, node, "value", &text),
    }
    Ok(Value::Undefined)
}

/// Gives a text control another value, as scripts do.
pub fn set_value(cx: &Cx, node: NodeId, text: &str) {
    let mut document = cx.world.document.borrow_mut();
    let old = value(&document, node);
    let Some(element) = document.element_mut(node) else { return };
    let new = if element.name == "input" {
        sanitize(element, text)
    } else {
        text.replace("\r\n", "\n").replace('\r', "\n")
    };
    let extra = element.extra_mut();
    if new != old {
        let end = length(&new);
        extra.selection = (end, end);
        extra.composing = None;
        extra.is_typed = false;
    }
    extra.draft = None;
    extra.value = Some(new);
}

pub fn text_value(cx: &mut Cx) -> JsResult {
    input_value(cx)
}

pub fn set_text_value(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string_not_null(0)?);
    set_value(cx, node, &text);
    Ok(Value::Undefined)
}

pub fn value_as_number(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let text = value(&document, node);
    Ok(document.element(node).and_then(|e| as_number(e, &text)).unwrap_or(f64::NAN).into())
}

pub fn set_value_as_number(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let number = cx.vm.to_number(cx.arg(0))?;
    if number.is_infinite() {
        return cx.type_error("The value is not finite");
    }
    let kind = cx.world.document.borrow().element(node).map_or("text", Element::input_type);
    if !has_number(kind) {
        return cx.throw("InvalidStateError", "This kind of input has no number");
    }
    set_number(cx, node, kind, number)
}

fn set_number(cx: &mut Cx, node: NodeId, kind: &str, number: f64) -> JsResult {
    let text = match kind {
        _ if number.is_nan() => String::new(),
        "number" | "range" => cx.text(number.into())?,
        _ => moment_text(kind, number),
    };
    set_value(cx, node, &text);
    Ok(Value::Undefined)
}

/// `stepUp` and `stepDown`
pub fn step(cx: &mut Cx, direction: f64) -> JsResult {
    let node = cx.this_node()?;
    let count = if cx.has(0) { f64::from(cx.long(0)?) } else { 1.0 };
    if step_by(cx, node, count * direction).is_none() {
        return cx.throw("InvalidStateError", "This input has no steps");
    }
    Ok(Value::Undefined)
}

/// Gives a control with a number another one, as the user chose it. Returns
/// whether its value is another one now.
pub fn enter_number(cx: &mut Cx, node: NodeId, number: f64) -> bool {
    let (kind, before) = {
        let document = cx.world.document.borrow();
        (document.element(node).map_or("text", Element::input_type), value(&document, node))
    };
    set_number(cx, node, kind, number).is_ok() && value(&cx.world.document.borrow(), node) != before
}

/// Goes some steps up, or down if that is negative. Returns whether the value is
/// another one now, or `None` if the control has no steps:
/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup>
pub fn step_by(cx: &mut Cx, node: NodeId, change: f64) -> Option<bool> {
    let (kind, step, base, limits, current) = {
        let document = cx.world.document.borrow();
        let element = document.element(node)?;
        let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
        let current = as_number(element, &value(&document, node)).unwrap_or(0.0);
        (element.input_type(), step_of(element), step_base(element), (read("min"), read("max")), current)
    };
    let step = step.filter(|_| has_number(kind))?;
    let (min, max) = limits;
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return Some(false);
    }
    let steps = (current - base) / step;
    let is_between = (steps - steps.round()).abs() > 1e-9;
    let mut new = if is_between {
        base + if change < 0.0 { steps.floor() } else { steps.ceil() } * step
    } else {
        current + change * step
    };
    if let Some(min) = min.filter(|min| new < *min) {
        new = min;
    }
    if let Some(max) = max.filter(|max| new > *max) {
        new = base + ((max - base) / step).floor() * step;
    }
    if (change < 0.0 && new > current) || (change > 0.0 && new < current) {
        return Some(false);
    }
    Some(enter_number(cx, node, new))
}

// Selected text in controls.

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#do-not-apply>
fn has_selection(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let element = document.element(node);
    let fits = element.is_some_and(|e| {
        e.name == "textarea" || matches!(e.input_type(), "text" | "search" | "tel" | "url" | "password")
    });
    Ok(fits.then_some(node))
}

fn selection(cx: &Cx, node: NodeId) -> (u32, u32) {
    let document = cx.world.document.borrow();
    let end = length(&value(&document, node));
    let (from, to) = document.element(node).and_then(|e| e.extra.as_ref()).map_or((0, 0), |e| e.selection);
    (from.min(end), to.min(end))
}

/// Selects text from one end to the other.
pub fn select(cx: &mut Cx, node: NodeId, start: u32, end: u32) {
    let limit = length(&value(&cx.world.document.borrow(), node));
    let end = end.min(limit);
    let new = (start.min(end), end);
    let old = selection(cx, node);
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().selection = new;
    }
    if old != new
        && let Ok(target) = cx.wrap(node)
    {
        cx.queue(vec![target], |cx, values| {
            events::fire(cx, values[0], "select", true, false);
            let document = cx.window().document.get();
            events::fire_at(cx, document, "selectionchange", false, false);
        });
    }
}

const NO_SELECTION: &str = "This control has no text to select";

fn selection_end(cx: &mut Cx, end: bool) -> JsResult {
    let Some(node) = has_selection(cx)? else { return Ok(Value::Null) };
    let (from, to) = selection(cx, node);
    Ok((if end { to } else { from }).into())
}

pub const TEXT_SELECTION: &[Member] = &[
    Method("select", 0, |cx| {
        let node = cx.this_node()?;
        if cx.world.document.borrow().element(node).is_some_and(Element::is_text_control) {
            select(cx, node, 0, u32::MAX);
        }
        Ok(Value::Undefined)
    }),
    Attr(
        "selectionStart",
        |cx| selection_end(cx, false),
        |cx| {
            let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
            let start = cx.ulong(0)?;
            let (_, end) = selection(cx, node);
            select(cx, node, start, end.max(start));
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "selectionEnd",
        |cx| selection_end(cx, true),
        |cx| {
            let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
            let end = cx.ulong(0)?;
            let (start, _) = selection(cx, node);
            select(cx, node, start, end);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "selectionDirection",
        |cx| match has_selection(cx)? {
            Some(_) => cx.cached("selectionDirection", |cx| cx.new_string("none")),
            None => Ok(Value::Null),
        },
        |cx| {
            if has_selection(cx)?.is_none() {
                return cx.throw("InvalidStateError", NO_SELECTION);
            }
            set_direction(cx, 0)
        },
    ),
    Method("setSelectionRange", 2, |cx| {
        let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
        let (start, end) = (cx.ulong(0)?, cx.ulong(1)?);
        select(cx, node, start, end);
        set_direction(cx, 2)
    }),
    Method("setRangeText", 1, |cx| {
        let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
        let text = cx.string(0)?;
        let old = selection(cx, node);
        let (start, end) = if cx.arg_count() > 1 { (cx.ulong(1)?, cx.ulong(2)?) } else { old };
        if start > end {
            return cx.throw("IndexSizeError", "The start is after the end");
        }
        let mode = cx.string_or(3, "preserve")?;
        let value = value(&cx.world.document.borrow(), node);
        let limit = length(&value);
        let (start, end) = (start.min(limit), end.min(limit));
        let new_end = start + length(&text);
        let changed = replace(&value, start, end - start, &text);
        if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
            element.extra_mut().value = Some(changed);
        }
        let (from, to) = match mode.as_str() {
            "select" => (start, new_end),
            "start" => (start, start),
            "end" => (new_end, new_end),
            _ => {
                let moved = |at: u32, inside: u32| {
                    if at > end {
                        at + new_end - end
                    } else if at > start {
                        inside
                    } else {
                        at
                    }
                };
                (moved(old.0, start), moved(old.1, new_end))
            }
        };
        select(cx, node, from, to);
        Ok(Value::Undefined)
    }),
];

fn set_direction(cx: &mut Cx, index: usize) -> JsResult {
    let direction = cx.string_or(index, "none")?;
    let known = if matches!(direction.as_str(), "forward" | "backward") { &direction } else { "none" };
    let value = cx.vm.new_string(known);
    cx.set_cached("selectionDirection", value);
    Ok(Value::Undefined)
}

// Selects.

pub fn select_of(document: &Document, option: NodeId) -> Option<NodeId> {
    document.select_of(option)
}

pub fn option_list(document: &Document, select: NodeId) -> Vec<NodeId> {
    document.options(select)
}

pub fn selected(document: &Document, select: NodeId) -> Vec<NodeId> {
    document.selected_options(select)
}

pub fn is_selected(document: &Document, option: NodeId) -> bool {
    document.is_selected(option)
}

/// Selects one option of a list and no other, or changes one of several.
pub fn set_selected(cx: &mut Cx, option: NodeId, selected: bool) {
    let mut document = cx.world.document.borrow_mut();
    let select = document.select_of(option);
    let is_multiple =
        select.is_none_or(|s| document.element(s).is_some_and(|e| e.attr("multiple").is_some()));
    if let Some(select) = select.filter(|_| !is_multiple && selected) {
        return choose(&mut document, select, Some(option));
    }
    if let Some(element) = document.element_mut(option) {
        element.extra_mut().checked = Some(selected);
    }
}

/// Selects only this option.
fn choose(document: &mut Document, select: NodeId, option: Option<NodeId>) {
    for other in document.options(select) {
        if let Some(element) = document.element_mut(other) {
            element.extra_mut().checked = Some(Some(other) == option);
        }
    }
    if let Some(element) = document.element_mut(select) {
        element.extra_mut().checked = option.is_none().then_some(false);
    }
}

pub fn options(cx: &mut Cx) -> JsResult {
    cx.cached("options", |cx| {
        let select = cx.this_node()?;
        collection::live(cx, "HTMLOptionsCollection", select, false, move |document, n| {
            document.element(n).is_some_and(|e| e.is_html("option")) && document.select_of(n) == Some(select)
        })
    })
}

/// Runs something that `HTMLOptionsCollection` has for a `<select>`.
pub fn on_options(cx: &mut Cx, run: fn(&mut Cx) -> JsResult) -> JsResult {
    let outer = cx.this;
    cx.this = options(cx)?;
    let result = run(cx);
    cx.this = outer;
    result
}

fn this_select(cx: &mut Cx) -> JsResult<NodeId> {
    match collection::root(cx)? {
        Some(select) => Ok(select),
        None => cx.type_error("Illegal invocation"),
    }
}

pub fn options_length(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    Ok(cx.world.document.borrow().options(node).len().into())
}

/// How long a script can make the list of options by setting its length.
const MOST_OPTIONS: usize = 100_000;

pub fn set_options_length(cx: &mut Cx) -> JsResult {
    let (select, wanted) = (this_select(cx)?, cx.ulong(0)? as usize);
    let known = cx.world.document.borrow().options(select);
    for option in known.iter().skip(wanted) {
        mutation::remove(cx, *option, true);
    }
    if wanted <= MOST_OPTIONS {
        for _ in known.len()..wanted {
            let data = spook_dom::NodeData::Element(Element::new("option", Vec::new()));
            let option = mutation::create_in(cx, select, data);
            mutation::insert(cx, select, option, None, true);
        }
    }
    Ok(Value::Undefined)
}

pub fn add_option(cx: &mut Cx) -> JsResult {
    let (select, node) = (this_select(cx)?, cx.node(0)?);
    if !matches!(super::html_name(cx, node).as_str(), "option" | "optgroup") {
        return cx.type_error("The argument is not an option");
    }
    let before = match cx.arg(1) {
        Value::Undefined | Value::Null => None,
        Value::Object(_) => cx.nullable_node(1)?,
        _ => {
            let index = cx.long(1)?;
            let options = cx.world.document.borrow().options(select);
            usize::try_from(index).ok().and_then(|index| options.get(index).copied())
        }
    };
    let (is_inside, contains, parent) = {
        let document = cx.world.document.borrow();
        (
            before.is_none_or(|b| document.is_inclusive_descendant(b, select)),
            document.is_inclusive_descendant(select, node),
            before.and_then(|b| document.parent(b)),
        )
    };
    if contains {
        return cx.throw("HierarchyRequestError", "The node contains the list");
    }
    if !is_inside {
        return cx.throw("NotFoundError", "The other node is not in the list");
    }
    if before != Some(node) {
        mutation::pre_insert(cx, parent.unwrap_or(select), node, before)?;
    }
    Ok(Value::Undefined)
}

pub fn remove_option(cx: &mut Cx) -> JsResult {
    let (select, index) = (this_select(cx)?, cx.long(0)?);
    let option =
        usize::try_from(index).ok().and_then(|i| cx.world.document.borrow().options(select).get(i).copied());
    if let Some(option) = option {
        mutation::remove(cx, option, true);
    }
    Ok(Value::Undefined)
}

/// `options[index] = option`. `cx.this` is the collection.
pub fn set_option(cx: &mut Cx, index: u32, value: Value) -> JsResult<()> {
    let select = this_select(cx)?;
    let options = cx.world.document.borrow().options(select);
    let known = options.get(index as usize).copied();
    if value.is_nullish() {
        if let Some(known) = known {
            mutation::remove(cx, known, true);
        }
        return Ok(());
    }
    let node = cx.node_of(value).filter(|n| super::html_name(cx, *n) == "option");
    let Some(node) = node else { return cx.type_error("The value is not an option") };
    if let Some(known) = known {
        let parent = cx.world.document.borrow().parent(known).unwrap_or(select);
        return mutation::replace(cx, parent, node, known);
    }
    if index as usize <= MOST_OPTIONS {
        for _ in options.len()..index as usize {
            let data = spook_dom::NodeData::Element(Element::new("option", Vec::new()));
            let option = mutation::create_in(cx, select, data);
            mutation::insert(cx, select, option, None, true);
        }
        mutation::pre_insert(cx, select, node, None)?;
    }
    Ok(())
}

fn index_in(document: &Document, select: NodeId) -> i32 {
    let first = document.selected_options(select).first().copied();
    let at = first.and_then(|first| document.options(select).iter().position(|n| *n == first));
    at.map_or(-1, |at| at as i32)
}

fn choose_index(cx: &mut Cx, select: NodeId, index: i32) -> JsResult {
    let mut document = cx.world.document.borrow_mut();
    let option = usize::try_from(index).ok().and_then(|i| document.options(select).get(i).copied());
    choose(&mut document, select, option);
    Ok(Value::Undefined)
}

pub fn options_selected_index(cx: &mut Cx) -> JsResult {
    let select = this_select(cx)?;
    Ok(index_in(&cx.world.document.borrow(), select).into())
}

pub fn set_options_selected_index(cx: &mut Cx) -> JsResult {
    let (select, index) = (this_select(cx)?, cx.long(0)?);
    choose_index(cx, select, index)
}

pub fn selected_index(cx: &mut Cx) -> JsResult {
    let select = cx.this_node()?;
    Ok(index_in(&cx.world.document.borrow(), select).into())
}

pub fn set_selected_index(cx: &mut Cx) -> JsResult {
    let (select, index) = (cx.this_node()?, cx.long(0)?);
    choose_index(cx, select, index)
}

pub fn select_value(cx: &mut Cx) -> JsResult {
    input_value(cx)
}

pub fn set_select_value(cx: &mut Cx) -> JsResult {
    let (select, value) = (cx.this_node()?, cx.string(0)?);
    let mut document = cx.world.document.borrow_mut();
    let option = document.options(select).into_iter().find(|n| option_value(&document, *n) == value);
    choose(&mut document, select, option);
    Ok(Value::Undefined)
}

// Properties that come from the document.

fn context(vm: &mut Vm, object: ObjectId) -> Option<(Cx<'_>, NodeId)> {
    let world = world_of(vm)?;
    let mut cx = Cx::new(vm, &world);
    cx.this = object.into();
    let node = cx.node_of(cx.this)?;
    Some((cx, node))
}

/// `form[0]` and `form.name`
pub struct FormObject;

impl HostClass for FormObject {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        if vm.is_symbol(key) {
            return Ok(None);
        }
        let name = vm.key_name(key).to_string();
        let Some((mut cx, form)) = context(vm, object) else { return Ok(None) };
        const SHOWN: Flags = Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0);
        if let PropertyKey::Index(index) = key {
            let node = listed(&cx.world.document.borrow(), form).get(index as usize).copied();
            return node.map(|n| Ok((cx.wrap(n)?, SHOWN))).transpose();
        }
        let named: Vec<NodeId> = {
            let document = cx.world.document.borrow();
            let has_name = |n: &NodeId| {
                document
                    .element(*n)
                    .is_some_and(|e| e.attr("id") == Some(&name) || e.attr("name") == Some(&name))
            };
            let mut found: Vec<NodeId> = listed(&document, form).into_iter().filter(has_name).collect();
            if found.is_empty() {
                let is_image = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("img"));
                found = document.descendants(form).filter(|n| is_image(n) && has_name(n)).collect();
            }
            found
        };
        let value = match named[..] {
            [] => return Ok(None),
            _ if name.is_empty() => return Ok(None),
            [one] => cx.wrap(one)?,
            _ => {
                let elements = elements(&mut cx)?;
                let method = cx.vm.key("namedItem");
                let method = cx.vm.get_value(elements, method)?;
                let name = cx.vm.new_string(&name);
                cx.vm.call(method, elements, &[name])?
            }
        };
        Ok(Some((value, Flags::CONFIGURABLE)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        if matches!(key, PropertyKey::Index(_)) {
            return Ok(Some(false));
        }
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, form)) = context(vm, object) else { return Ok(Vec::new()) };
        let count = listed(&cx.world.document.borrow(), form).len();
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

/// `select[0]`
pub struct SelectObject;

impl HostClass for SelectObject {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some((mut cx, select)) = context(vm, object) else { return Ok(None) };
        let node = cx.world.document.borrow().options(select).get(index as usize).copied();
        node.map(|n| Ok((cx.wrap(n)?, Flags::ALL))).transpose()
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some((mut cx, _)) = context(vm, object) else { return Ok(None) };
        cx.this = options(&mut cx)?;
        set_option(&mut cx, index, value)?;
        super::custom_elements::run_reactions(&mut cx);
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, select)) = context(vm, object) else { return Ok(Vec::new()) };
        let count = cx.world.document.borrow().options(select).len();
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

/// The byte offsets of the selected part of a value.
pub fn selected_bytes(text: &str, (start, end): (u32, u32)) -> (usize, usize) {
    (byte(text, start), byte(text, end.max(start)))
}
