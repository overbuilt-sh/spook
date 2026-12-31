//! <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html>

use super::navigable::Trip;
use super::navigation::Cause;
use super::{custom_elements, files, form_data, navigable, reflect, selectedcontent};
use crate::dom::collection;
use crate::dom::text::{byte, length, replace};
use crate::dom::{events, mutation, range};
use crate::embedder::{Kind, ReferrerPolicy, Request};
use crate::webidl::Member::{self, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::window::DocumentInfo;
use spook_dom::forms::email::valid as is_email;
use spook_dom::forms::implicit_owner;
use spook_dom::forms::number::{parse as number, step_point};
pub use spook_dom::forms::radio::group as radio_group;
use spook_dom::forms::range::Slider;
pub use spook_dom::forms::{is_listed, is_submit_button, labeled, owner};
use spook_dom::{Document, Element, Namespace, NodeId, SelectionDirection as Direction};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use spook_net::policies::Sandbox;
use std::rc::Rc;

// Forms and what belongs to them.

/// While the subtree is detached, discard parser associations crossing the
/// cut in either direction. A form and its controls can travel together.
pub fn detached(document: &mut Document, node: NodeId, parent: NodeId) {
    if document.first_child(node).is_some() && !document.may_split_parser_form(node) {
        return;
    }
    let mut reset = Vec::new();
    let mut has_form = false;
    for id in std::iter::once(node).chain(document.descendants(node)) {
        let Some(element) = document.element(id) else { continue };
        has_form |= element.is_html("form");
        if let Some(form) = element.extra.as_ref().and_then(|e| e.form)
            && document.root_of(form) != node
        {
            reset.push(id);
        }
    }
    // Only a form without anything in it was not looked up before.
    if has_form && (document.first_child(node).is_some() || document.may_split_parser_form(node)) {
        let root = document.root_of(parent);
        for id in std::iter::once(root).chain(document.descendants(root)) {
            if let Some(form) = document.element(id).and_then(|e| e.extra.as_ref()?.form)
                && document.root_of(form) == node
            {
                reset.push(id);
            }
        }
    }
    for id in reset {
        if let Some(extra) = document.element_mut(id).and_then(|e| e.extra.as_deref_mut()) {
            extra.form = None;
        }
    }
}

pub fn listed_with_images(document: &Document, form: NodeId) -> Vec<NodeId> {
    owned(document, form, |n| owner(document, *n) == Some(form))
}

/// The controls of a form that fit, in the order of the tree. Few pages have any
/// that are not in it.
fn owned(document: &Document, form: NodeId, fits: impl Fn(&NodeId) -> bool) -> Vec<NodeId> {
    let inside: Vec<NodeId> = document.descendants(form).filter(&fits).collect();
    let mut all = document.external_form_controls(form);
    all.retain(fits);
    if all.is_empty() {
        return inside;
    }
    all.extend(inside);
    document.in_order(document.root_of(form), all)
}

fn is_member(document: &Document, form: NodeId, node: NodeId) -> bool {
    owner(document, node) == Some(form)
        && !document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "image")
}

fn is_form_image(document: &Document, form: NodeId, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("img")) && implicit_owner(document, node) == Some(form)
}

/// What `form.elements` has.
pub fn listed(document: &Document, form: NodeId) -> Vec<NodeId> {
    owned(document, form, |n| is_member(document, form, *n))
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
    spook_dom::forms::radio::set_checked(&mut cx.world.document.borrow_mut(), node, checked);
}

// Labels.

pub fn labels(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    labels_for(cx, node)
}

pub(super) fn labels_for(cx: &mut Cx, node: NodeId) -> JsResult {
    if cx
        .world
        .document
        .borrow()
        .element(node)
        .is_some_and(|e| e.input_type() == "hidden" && e.name == "input")
    {
        return Ok(Value::Null);
    }
    cx.cached("labels", |cx| {
        collection::live_in_tree(cx, "NodeList", node, move |document, n| {
            document.element(n).is_some_and(|e| e.is_html("label")) && labeled(document, n) == Some(node)
        })
    })
}

/// What `autocomplete` says a control is for, or nothing if it makes no sense:
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#autofill-processing-model>
pub fn autocomplete(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let words = {
        let document = cx.world.document.borrow();
        let is_hidden =
            document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "hidden");
        let value = document.element(node).and_then(|element| element.attr("autocomplete"));
        value.and_then(|value| autofill_words(&value.to_ascii_lowercase(), is_hidden))
    };
    cx.new_string(&words.unwrap_or_default())
}

#[derive(Clone, Copy, PartialEq)]
enum Autofill {
    Switch,
    Normal,
    Contact,
    Credential,
}

impl Autofill {
    fn of(word: &str) -> Option<Self> {
        Some(match word {
            "on" | "off" => Self::Switch,
            "name"
            | "honorific-prefix"
            | "given-name"
            | "additional-name"
            | "family-name"
            | "honorific-suffix"
            | "nickname"
            | "organization-title"
            | "username"
            | "new-password"
            | "current-password"
            | "one-time-code"
            | "organization"
            | "street-address"
            | "address-line1"
            | "address-line2"
            | "address-line3"
            | "address-level4"
            | "address-level3"
            | "address-level2"
            | "address-level1"
            | "country"
            | "country-name"
            | "postal-code"
            | "cc-name"
            | "cc-given-name"
            | "cc-additional-name"
            | "cc-family-name"
            | "cc-number"
            | "cc-exp"
            | "cc-exp-month"
            | "cc-exp-year"
            | "cc-csc"
            | "cc-type"
            | "transaction-currency"
            | "transaction-amount"
            | "language"
            | "bday"
            | "bday-day"
            | "bday-month"
            | "bday-year"
            | "sex"
            | "url"
            | "photo" => Self::Normal,
            "tel" | "tel-country-code" | "tel-national" | "tel-area-code" | "tel-local"
            | "tel-local-prefix" | "tel-local-suffix" | "tel-extension" | "email" | "impp" => Self::Contact,
            "webauthn" => Self::Credential,
            _ => return None,
        })
    }

    fn most_words(self) -> usize {
        match self {
            Self::Switch => 1,
            Self::Normal => 3,
            Self::Contact => 4,
            Self::Credential => 5,
        }
    }
}

fn autofill_words(value: &str, is_hidden: bool) -> Option<String> {
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    let (&last, mut before) = words.split_last()?;
    let mut kind = Autofill::of(last)?;
    if words.len() > kind.most_words() || kind == Autofill::Switch && is_hidden {
        return None;
    }
    if kind == Autofill::Credential
        && let Some((field, rest)) = before.split_last()
    {
        kind = Autofill::of(field).filter(|k| matches!(k, Autofill::Normal | Autofill::Contact))?;
        if before.len() > kind.most_words() {
            return None;
        }
        before = rest;
    }
    if kind == Autofill::Contact
        && let Some((&("home" | "work" | "mobile" | "fax" | "pager"), rest)) = before.split_last()
    {
        before = rest;
    }
    if let Some((&("shipping" | "billing"), rest)) = before.split_last() {
        before = rest;
    }
    let is_known = match before {
        [] => true,
        [section] => section.starts_with("section-"),
        _ => false,
    };
    is_known.then(|| words.join(" "))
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
    check_submitter(cx, form, submitter)?;
    try_submit(cx, form, submitter);
    Ok(Value::Undefined)
}

/// `requestSubmit` and `new FormData(form, submitter)` run the same checks,
/// before dispatching any event that might change the association.
pub(super) fn check_submitter(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>) -> JsResult<()> {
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
    Ok(())
}

fn can_submit(cx: &Cx, form: NodeId) -> bool {
    cx.world.document.borrow().is_connected(form)
        && !cx.world.input.collecting.borrow().contains(&form)
        && cx.world.window_for(form).is_some_and(|window| window.sandbox.allows(Sandbox::FORMS))
}

/// Submits a form unless its values or a script say no.
pub fn try_submit(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>) {
    let has = |cx: &Cx, node: NodeId, name: &str| mutation::attr(cx, node, name).is_some();
    if !can_submit(cx, form) || cx.world.input.submitting.borrow().contains(&form) {
        return;
    }
    let document = cx.world.info(form);
    cx.world.input.submitting.borrow_mut().push(form);
    let checks = !has(cx, form, "novalidate") && !submitter.is_some_and(|n| has(cx, n, "formnovalidate"));
    // Reveal feedback before the first invalid or submit listener runs,
    // including when the submitter skips interactive validation.
    let controls = {
        let mut document = cx.world.document.borrow_mut();
        let controls = listed_with_images(&document, form);
        for &node in &controls {
            show_feedback(&mut document, node);
        }
        controls
    };
    let mut goes_on = !checks || validate(cx, Some(form), &controls, true);
    if goes_on && let Ok(target) = cx.wrap(form) {
        let button = submitter.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null);
        let event =
            events::create(cx, "SubmitEvent", "submit", [true, true, false], &[("submitter", button)]);
        goes_on = events::dispatch(cx, target, event);
    }
    cx.world.input.submitting.borrow_mut().retain(|n| *n != form);
    if goes_on {
        // This replaces what listeners submitted.
        submit_from(cx, form, submitter, &document, true);
    }
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm>
pub fn submit(cx: &mut Cx, form: NodeId, submitter: Option<NodeId>) {
    let document = cx.world.info(form);
    submit_from(cx, form, submitter, &document, false);
}

fn submit_from(
    cx: &mut Cx,
    form: NodeId,
    submitter: Option<NodeId>,
    document: &DocumentInfo,
    replaces: bool,
) {
    if !can_submit(cx, form) {
        return;
    }
    let charset = form_data::charset_of(cx, form);
    let Some(entries) = form_data::entry_list(cx, form, submitter, charset) else { return };
    if !can_submit(cx, form) {
        return;
    }
    // Both submit and formdata listeners can change the button's type.
    // Keep the original event source and entries, but read overrides only
    // from an element that is still a submit button at navigation time.
    let button = submitter.filter(|node| is_submit_button(&cx.world.document.borrow(), *node));
    let choose = |own: &str, of_form: &str| {
        button.and_then(|n| mutation::attr(cx, n, own)).or_else(|| mutation::attr(cx, form, of_form))
    };
    let method = choose("formmethod", "method").unwrap_or_default().to_ascii_lowercase();
    if method == "dialog" {
        let dialog = {
            let document = cx.world.document.borrow();
            document.ancestors(form).find(|n| document.element(*n).is_some_and(|e| e.is_html("dialog")))
        };
        if let Some(dialog) = dialog.filter(|n| mutation::attr(cx, *n, "open").is_some()) {
            let value = button.and_then(|node| {
                let image = cx
                    .world
                    .document
                    .borrow()
                    .element(node)
                    .is_some_and(|e| e.is_html("input") && e.input_type() == "image");
                if image {
                    let [x, y] = super::activation::selected_coordinate(cx, node);
                    Some(format!("{x},{y}"))
                } else {
                    mutation::attr(cx, node, "value")
                }
            });
            super::overlays::dialog::close(cx, dialog, value, None);
        }
        return;
    }
    let action = choose("formaction", "action").unwrap_or_default();
    // The form document was selected before callbacks. Relative actions
    // instead use the submitter's current document, even after adoption.
    let url = if action.is_empty() {
        Some(document.url.borrow().clone())
    } else {
        cx.world.resolve(submitter.unwrap_or(form), &action)
    };
    let Some(mut url) = url else { return };
    let enctype = form_data::encoding_of(cx, form, button);
    let target = super::activation::target_of(cx, form, choose("formtarget", "target"));
    let rel = mutation::attr(cx, form, "rel").unwrap_or_default();
    let has = |name: &str| rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case(name));
    let is_apart = has("noopener") || has("noreferrer");
    let has_opener = !is_apart && (has("opener") || !target.eq_ignore_ascii_case("_blank"));
    let window = cx.world.window_for(form).unwrap_or_else(|| cx.window());
    let element = submitter.or(Some(form));
    let reason = Cause { is_by_user: cx.world.input.is_by_user.get(), element };
    let chosen = cx.in_realm(window.realm, |cx| navigable::choose(cx, &target, has_opener, Some(&url)));
    let Some((target, _)) = chosen else { return };
    let is_own = Rc::ptr_eq(&target, &window.navigable);
    let kind = Some(navigable::kind_for(cx, &target)).filter(|kind| is_own && *kind == Kind::Replace);
    let trip = Trip { kind, reason, form: Some(Rc::new(entries.clone())), ..Trip::default() };
    if !matches!(url.scheme(), "http" | "https" | "file") {
        match (url.scheme(), method.as_str()) {
            ("data", "post") => {}
            ("data", _) => url.set_query(Some(&form_data::to_query(cx, &entries, charset))),
            ("mailto", "post") => {
                let body = if enctype == "text/plain" {
                    form_data::mail_text(cx, &entries)
                } else {
                    form_data::to_query(cx, &entries, charset)
                };
                let mut query = url.query().unwrap_or_default().to_owned();
                if !query.is_empty() {
                    query.push('&');
                }
                query.push_str("body=");
                query.push_str(&body);
                url.set_query(Some(&query));
            }
            ("mailto", _) => {
                let headers = form_data::to_query(cx, &entries, charset).replace('+', "%20");
                url.set_query(Some(&headers));
            }
            _ => {}
        }
        // The network does not get to see these.
        if !cx.world.info(form).policies().allows_form(&url, &url, false) {
            return;
        }
        navigable::plan(cx, form, replaces, target, form_data::objects(&entries), move |cx, target| {
            navigable::navigate_with(cx, target, url, trip)
        });
        return;
    }
    let client = cx.world.info(form).client();
    let referrer_policy = if has("noreferrer") { ReferrerPolicy::NoReferrer } else { ReferrerPolicy::Unset };
    if method != "post" || url.scheme() == "file" {
        url.set_query(Some(&form_data::to_query(cx, &entries, charset)));
        let mut request = Request::get(url, client);
        request.is_form = true;
        request.referrer_policy = referrer_policy;
        navigable::plan(cx, form, replaces, target, form_data::objects(&entries), move |cx, target| {
            navigable::send_form(cx, target, request, trip)
        });
        return;
    }
    let (body, kind) = match enctype.as_str() {
        "multipart/form-data" => {
            let (body, boundary) = form_data::to_multipart(cx, &entries, charset);
            (body, format!("multipart/form-data; boundary={boundary}"))
        }
        "text/plain" => (form_data::to_plain_text(cx, &entries, charset).into(), "text/plain".to_owned()),
        _ => {
            let query = form_data::to_query(cx, &entries, charset);
            (query.into_bytes().into(), "application/x-www-form-urlencoded".to_owned())
        }
    };
    let mut request = Request::get(url, client);
    request.is_form = true;
    request.referrer_policy = referrer_policy;
    request.method = "POST".to_owned();
    request.headers.push(("Content-Type".to_owned(), kind));
    request.body = Some(body);
    navigable::plan(cx, form, replaces, target, form_data::objects(&entries), move |cx, target| {
        navigable::send(cx, target, request, trip)
    });
}

#[derive(Clone, Copy)]
pub(super) enum Reset {
    Method,
    Activation,
}

/// <https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset>
/// Only the method takes the reset lock. A reset button's activation runs
/// the reset algorithm directly, even inside a method's reset listener.
pub(super) fn reset_method(cx: &mut Cx) -> JsResult {
    let form = cx.this_node()?;
    if cx.world.input.resetting.borrow().contains(&form) {
        return Ok(Value::Undefined);
    }
    cx.world.input.resetting.borrow_mut().push(form);
    reset(cx, form, Reset::Method);
    cx.world.input.resetting.borrow_mut().retain(|n| *n != form);
    Ok(Value::Undefined)
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#resetting-a-form>
pub(super) fn reset(cx: &mut Cx, form: NodeId, source: Reset) {
    if events::fire_at(cx, form, "reset", true, true) {
        let nodes = listed_with_images(&cx.world.document.borrow(), form);
        for node in nodes {
            let mut document = cx.world.document.borrow_mut();
            let Some(element) = document.element(node) else { continue };
            match element.name.as_str() {
                "output" => {
                    let text = default_output_text(&document, node);
                    if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
                        extra.value = None;
                    }
                    drop(document);
                    mutation::set_text_content(cx, node, &text);
                }
                "select" => {
                    cx.world.input.choices.changed(&document, node);
                    for option in document.options(node).into_iter().chain([node]) {
                        if let Some(extra) = document.element_mut(option).and_then(|e| e.extra.as_deref_mut())
                        {
                            extra.checked = None;
                            extra.dirty_checked = false;
                            extra.user_validity = false;
                        }
                    }
                    spook_dom::forms::select::reconcile(&mut document, node);
                    spook_dom::forms::select::note_change(&mut document, node);
                    drop(document);
                    selectedcontent::settle(cx);
                }
                "input" | "textarea" => {
                    let file = element.is_html("input") && element.input_type() == "file";
                    let editor = has_editor(element);
                    let before = (editor && element.extra.as_ref().is_some_and(|e| e.value.is_some()))
                        .then(|| editing_value(&document, node));
                    if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
                        extra.value = None;
                        extra.value_from_type = false;
                        extra.date = None;
                        extra.checked = None;
                        extra.dirty_checked = false;
                        extra.user_edited = false;
                        extra.user_validity = false;
                        if !editor {
                            extra.selection = (0, 0);
                            extra.selection_direction = Direction::None;
                        }
                        extra.composing = None;
                    }
                    spook_dom::forms::radio::enforce(&mut document, node);
                    cx.world.input.reset_edits(&document, node);
                    drop(document);
                    if let Some(before) = before {
                        let after = editing_value(&cx.world.document.borrow(), node);
                        if before != after {
                            let end = length(&after);
                            adjust_selection(cx, node, (end, end), Direction::None);
                        }
                    }
                    if file {
                        files::clear(cx, node);
                    }
                }
                _ if element.is_custom_control() => {
                    drop(document);
                    custom_elements::reset(cx, node, source);
                }
                _ => {}
            }
        }
    }
}

/// The default follows the descendants until the first assignment to value.
/// <https://html.spec.whatwg.org/multipage/form-elements.html#the-output-element>
fn default_output_text(document: &Document, node: NodeId) -> String {
    document
        .element(node)
        .and_then(|e| e.extra.as_ref()?.value.clone())
        .unwrap_or_else(|| document.text_content(node))
}

pub fn output_default(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let text = default_output_text(&cx.world.document.borrow(), node);
    cx.new_string(&text)
}

pub fn set_output_default(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string(0)?);
    if let Some(element) = cx.world.document.borrow_mut().content_mut(node)
        && let Some(saved) = element.extra.as_mut().and_then(|e| e.value.as_mut())
    {
        *saved = text;
        return Ok(Value::Undefined);
    }
    mutation::set_text_content(cx, node, &text);
    Ok(Value::Undefined)
}

pub fn set_output_value(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string(0)?);
    {
        let mut document = cx.world.document.borrow_mut();
        if document.element(node).is_some_and(|e| e.extra.as_ref().is_none_or(|x| x.value.is_none())) {
            let default = document.text_content(node);
            if let Some(element) = document.element_mut(node) {
                element.extra_mut().value = Some(default);
            }
        }
    }
    mutation::set_text_content(cx, node, &text);
    Ok(Value::Undefined)
}

// Values.

/// How `input.value` works for a kind:
/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-value>
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Value,
    Attribute,
    AttributeOrOn,
    File,
}

fn access(kind: &str) -> Access {
    match kind {
        "hidden" | "submit" | "image" | "reset" | "button" => Access::Attribute,
        "checkbox" | "radio" => Access::AttributeOrOn,
        "file" => Access::File,
        _ => Access::Value,
    }
}

/// Offsets refer to the text on screen, including a trailing decimal
/// point, whitespace in an address or an international domain.
pub fn editing_value(document: &Document, node: NodeId) -> String {
    if document.element(node).is_some_and(|e| e.is_number_input() || e.is_email_input()) {
        return document.control_value(node);
    }
    value(document, node)
}

/// The value of any control as text.
pub fn value(document: &Document, node: NodeId) -> String {
    let Some(element) = document.element(node) else { return String::new() };
    let attribute = element.attr("value").unwrap_or("");
    match element.name.as_str() {
        "input" if element.is_number_input() => {
            if let Some(extra) = element.extra.as_ref().filter(|extra| extra.user_edited) {
                return spook_dom::forms::number::submitted(extra.value.as_deref().unwrap_or(""));
            }
            document.control_value(node)
        }
        "input" if element.is_email_input() => match element.extra.as_ref().and_then(|e| e.value.as_ref()) {
            Some(text) => sanitize(element, text),
            None => document.control_value(node),
        },
        "input" => match access(element.input_type()) {
            Access::Value => sanitize(element, &document.control_value(node)),
            Access::Attribute => attribute.to_owned(),
            Access::AttributeOrOn => element.attr("value").unwrap_or("on").to_owned(),
            Access::File => String::new(),
        },
        "textarea" => document.control_value(node).replace("\r\n", "\n").replace('\r', "\n"),
        "select" => {
            document.selected_options(node).first().map(|n| option_value(document, *n)).unwrap_or_default()
        }
        "output" => document.text_content(node),
        _ => attribute.to_owned(),
    }
}

/// <https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm>
fn sanitize(element: &Element, value: &str) -> String {
    sanitize_as(element, element.input_type(), value)
}

fn sanitize_as(element: &Element, kind: &str, value: &str) -> String {
    let line = || value.replace(['\n', '\r'], "");
    let trimmed = |text: &str| text.trim_matches(|c: char| c.is_ascii_whitespace()).to_owned();
    let checked = |fits: bool| if fits { value.to_owned() } else { String::new() };
    match kind {
        "text" | "search" | "tel" | "password" => line(),
        "url" => trimmed(&line()),
        "email" => spook_dom::forms::email::sanitize(value, element.attr("multiple").is_some()),
        "number" => checked(number(value).is_some()),
        "range" => Slider::new(element).sanitize(value).to_string(),
        "color" => {
            let is_color = value.len() == 7
                && value.starts_with('#')
                && value[1..].bytes().all(|b| b.is_ascii_hexdigit());
            if is_color { value.to_ascii_lowercase() } else { "#000000".to_owned() }
        }
        "datetime-local" => {
            let normal = value.replacen(' ', "T", 1);
            if moment("datetime-local", &normal).is_none() {
                return String::new();
            }
            // Keep the written date, even beyond millisecond precision in f64.
            let (date, time) = normal.split_once('T').unwrap();
            let time =
                if time.contains('.') { time.trim_end_matches('0').trim_end_matches('.') } else { time };
            let time = if time.len() == 8 { time.strip_suffix(":00").unwrap_or(time) } else { time };
            format!("{date}T{time}")
        }
        kind @ ("date" | "month" | "week" | "time") => checked(moment(kind, value).is_some()),
        _ => value.to_owned(),
    }
}

fn selectable(kind: &str) -> bool {
    matches!(kind, "text" | "search" | "tel" | "url" | "password")
}

// A range's current value is sanitized when its scale changes. Reading
// the old attribute again when a constraint is relaxed would undo that
// sanitization. A clean value must still follow subsequent default changes.
pub(super) fn range_constraint_changed(element: &mut Element, name: &str, old: Option<&str>) {
    let extra = element.extra.as_deref();
    let stored = extra.and_then(|e| e.value.as_deref());
    let dirty = stored.is_some() && !extra.is_some_and(|e| e.value_from_type);
    if name == "value" && !dirty {
        // The new default replaces a clean value, including a cached one.
        return;
    }
    let attribute = element.attr("value").unwrap_or("");
    let scale = Slider::new(element);
    let next = if let Some(value) = stored {
        scale.sanitize(value)
    } else {
        // The initial value may have been clamped or snapped even before
        // the first read. Reconstruct only the previous scale's attributes.
        let attrs = ["min", "max", "step", "value"]
            .into_iter()
            .filter_map(|key| {
                let value = if key == name { old } else { element.attr(key) };
                value.map(|s| spook_dom::Attribute::new(key, s))
            })
            .collect();
        let previous = Slider::new(&Element::new("input", attrs));
        scale.snap(previous.sanitize(attribute))
    };
    let keep = dirty || next != scale.sanitize(attribute);
    if keep || stored.is_some() {
        let extra = element.extra_mut();
        extra.value = keep.then(|| next.to_string());
        extra.value_from_type = keep && !dirty;
    }
}

fn outgoing_value(element: &Element, old: &str, new: &str) -> String {
    let attribute = element.attr("value").unwrap_or("");
    let extra = element.extra.as_deref();
    let current = extra.and_then(|e| e.value.as_deref());
    if access(old) != Access::Value {
        return attribute.to_owned();
    }
    // An empty color input displays black without storing a live value.
    // Don't turn that fallback into text. An explicit assignment (even
    // black) has a stored value, and reflected modes take the old IDL value.
    if old == "color" && access(new) == Access::Value && current.is_none() && attribute.is_empty() {
        return String::new();
    }
    if old == "number" && extra.is_some_and(|e| e.user_edited) {
        return spook_dom::forms::number::submitted(current.unwrap_or(""));
    }
    sanitize_as(element, old, current.unwrap_or(attribute))
}

/// <https://html.spec.whatwg.org/multipage/input.html#the-input-element>
/// Carry the current value across a change of state. The element already
/// has its new type, so read the outgoing value using the previous rules.
pub(super) fn type_changed(cx: &mut Cx, node: NodeId, old: Option<&str>, new: Option<&str>) {
    let (old, new) = (Element::input_type_from(old), Element::input_type_from(new));
    if old == new {
        return;
    }
    cx.world.input.field_type_changed(node, selectable(old) && selectable(new));
    cx.world.input.forget_edits(node);
    if old == "file" || new == "file" {
        files::type_changed(cx, node);
        return;
    }
    let mut tree = cx.world.document.borrow_mut();
    let Some(element) = tree.element(node) else { return };
    let attribute = element.attr("value").unwrap_or("");
    let extra = element.extra.as_deref();
    let current = extra.and_then(|e| e.value.as_deref());
    let was_value = access(old) == Access::Value;
    let dirty = was_value && current.is_some() && !extra.is_some_and(|e| e.value_from_type);
    let outgoing = outgoing_value(element, old, new);
    if access(new) != Access::Value {
        if let Some(extra) = tree.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
            extra.value = None;
            extra.value_from_type = false;
            extra.date = None;
            extra.user_edited = false;
            extra.composing = None;
            extra.selection = (0, 0);
            extra.selection_direction = Direction::None;
        }
        drop(tree);
        if was_value && !outgoing.is_empty() {
            mutation::set_attr(cx, node, "value", &outgoing);
        }
        return;
    }
    let next = sanitize(element, &outgoing);
    let limit = length(&next);
    let keep = dirty || next != sanitize(element, attribute);
    let (offsets, direction) = if selectable(new) && selectable(old) {
        let (a, b) = extra.map_or((0, 0), |e| e.selection);
        let direction = extra.map_or(Direction::None, |e| e.selection_direction);
        ((a.min(limit), b.min(limit)), direction)
    } else if matches!(new, "number" | "email") {
        ((limit, limit), Direction::None)
    } else {
        ((0, 0), Direction::None)
    };
    if !keep && extra.is_none() && offsets == (0, 0) {
        return;
    }
    let Some(element) = tree.element_mut(node) else { return };
    let extra = element.extra_mut();
    extra.date = None;
    extra.composing = None;
    if !selectable(old) || !selectable(new) || outgoing != next {
        extra.user_edited = false;
    }
    extra.value_from_type = keep && !dirty;
    extra.value = keep.then_some(next);
    if has_editor(element) {
        drop(tree);
        adjust_selection(cx, node, offsets, direction);
    }
}

/// Days from the start of 1970 to a date in the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so that a leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn date_of(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// The Monday that the first week of a year starts with.
fn first_monday(year: i64) -> i64 {
    let fourth = days(year, 1, 4);
    fourth - (fourth + 3).rem_euclid(7)
}

/// A date or time as a number: milliseconds, or months for `month`.
fn moment(kind: &str, text: &str) -> Option<f64> {
    let digits = |s: &str, least: usize| -> Option<i64> {
        (s.len() >= least && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let two = |s: &str, max: i64| digits(s, 2).filter(|n| s.len() == 2 && *n <= max);
    let month = |s: &str| {
        let (year, month) = s.split_once('-')?;
        Some((digits(year, 4).filter(|y| *y > 0)?, two(month, 12).filter(|m| *m > 0)?))
    };
    let date = |s: &str| {
        let (year, month, day) = spook_dom::forms::date::parse(s)?;
        Some(days(year.into(), month.into(), day.into()))
    };
    let time = |s: &str| {
        let mut parts = s.split(':');
        let (hours, minutes) = (two(parts.next()?, 23)?, two(parts.next()?, 59)?);
        let millis = match parts.next() {
            None => 0,
            Some(seconds) => {
                let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
                let places = fraction.len() as u32;
                let fraction = digits(fraction, 1).filter(|_| places <= 3)?;
                two(whole, 59)? * 1000 + fraction * 10_i64.pow(3 - places)
            }
        };
        parts.next().is_none().then_some((hours * 60 + minutes) * 60_000 + millis)
    };
    const DAY: f64 = 86_400_000.0;
    Some(match kind {
        "date" => date(text)? as f64 * DAY,
        "month" => {
            let (year, month) = month(text)?;
            ((year - 1970) * 12 + month - 1) as f64
        }
        "week" => {
            let (year, week) = text.split_once("-W")?;
            let (year, week) = (digits(year, 4).filter(|y| *y > 0)?, two(week, 53).filter(|w| *w > 0)?);
            let monday = first_monday(year) + (week - 1) * 7;
            (monday < first_monday(year + 1)).then_some(monday as f64 * DAY)?
        }
        "time" => time(text)? as f64,
        "datetime-local" => {
            let (day, clock) = text.split_once('T')?;
            date(day)? as f64 * DAY + time(clock)? as f64
        }
        _ => return None,
    })
}

fn moment_text(kind: &str, value: f64) -> String {
    let clock = |millis: i64| {
        let (seconds, rest) = (millis / 1000, millis % 1000);
        let mut text = format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
        if seconds % 60 != 0 || rest != 0 {
            text.push_str(&format!(":{:02}", seconds % 60));
        }
        if rest != 0 {
            text.push_str(format!(".{rest:03}").trim_end_matches('0'));
        }
        text
    };
    const DAY: i64 = 86_400_000;
    // A clock wraps at midnight even for numbers outside the range of i64.
    if kind == "time" {
        return clock(value.floor().rem_euclid(DAY as f64) as i64);
    }
    let value = value.floor() as i64;
    let (year, month, day) = date_of(value.div_euclid(DAY));
    let date = format!("{year:04}-{month:02}-{day:02}");
    match kind {
        "date" => date,
        "month" => format!("{:04}-{:02}", 1970 + value.div_euclid(12), value.rem_euclid(12) + 1),
        "week" => {
            let day = value.div_euclid(DAY);
            let year =
                [year + 1, year, year - 1].into_iter().find(|y| first_monday(*y) <= day).unwrap_or(year);
            format!("{year:04}-W{:02}", (day - first_monday(year)) / 7 + 1)
        }
        _ => format!("{date}T{}", clock(value.rem_euclid(DAY))),
    }
}

/// The value of a control as a number, for kinds that have one.
fn as_number(element: &Element, text: &str) -> Option<f64> {
    match element.input_type() {
        "number" | "range" => number(text),
        kind => moment(kind, text),
    }
}

fn has_number(kind: &str) -> bool {
    matches!(kind, "number" | "range" | "date" | "month" | "week" | "time" | "datetime-local")
}

/// Underflow and overflow, or `None` when neither bound applies. A bounded
/// empty field can fail `required` without violating either limit.
fn range_errors(element: &Element, number: Option<f64>) -> Option<(bool, bool)> {
    let kind = element.input_type();
    let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
    let (min, max) = if kind == "range" {
        let slider = Slider::new(element);
        (Some(slider.min), Some(slider.max))
    } else {
        (read("min"), read("max"))
    };
    if min.is_none() && max.is_none() {
        return None;
    }
    // Time is periodic. In an overnight interval only the gap between
    // max and min violates the bounds (both at once).
    let reversed = kind == "time" && matches!((min, max), (Some(lo), Some(hi)) if lo > hi);
    let below = number.zip(min).is_some_and(|(n, min)| n < min);
    let above = number.zip(max).is_some_and(|(n, max)| n > max);
    Some((below && (!reversed || above), above && (!reversed || below)))
}

/// <https://html.spec.whatwg.org/multipage/semantics-other.html#selector-in-range>
pub fn selector_range(document: &Document, node: NodeId) -> Option<bool> {
    let element = document.element(node)?;
    if !element.is_html("input") || !has_number(element.input_type()) || !is_candidate(document, node) {
        return None;
    }
    let number = as_number(element, &value(document, node));
    range_errors(element, number).map(|(below, above)| !below && !above)
}

/// <https://html.spec.whatwg.org/multipage/input.html#concept-input-step>
fn step_of(element: &Element) -> Option<f64> {
    let (scale, default) = match element.input_type() {
        "date" => (86_400_000.0, 1.0),
        "week" => (604_800_000.0, 1.0),
        "time" | "datetime-local" => (1000.0, 60.0),
        _ => (1.0, 1.0),
    };
    spook_dom::forms::number::step(element, default).map(|step| step * scale)
}

fn step_mismatch(element: &Element, number: f64) -> bool {
    step_of(element).is_some_and(|step| {
        let steps = (number - step_base(element)) / step;
        (steps - steps.round()).abs() > 1e-7
    })
}

pub(super) fn allowed_date(element: &Element, text: &str) -> bool {
    text.is_empty()
        || as_number(element, text).is_some_and(|n| {
            !range_errors(element, Some(n)).is_some_and(|(below, above)| below || above)
                && !step_mismatch(element, n)
        })
}

fn step_base(element: &Element) -> f64 {
    let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
    let default = if element.input_type() == "week" { -259_200_000.0 } else { 0.0 };
    read("min").or_else(|| read("value")).unwrap_or(default)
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
        Access::File if text.is_empty() => files::clear(cx, node),
        Access::File => return cx.throw("InvalidStateError", "Scripts cannot choose files"),
        _ => mutation::set_attr(cx, node, "value", &text),
    }
    Ok(Value::Undefined)
}

/// Gives a text control another value, as scripts do.
pub fn set_value(cx: &mut Cx, node: NodeId, text: &str) {
    let mut document = cx.world.document.borrow_mut();
    let old = editing_value(&document, node);
    let Some(element) = document.content_mut(node) else { return };
    let new = if element.name == "input" {
        sanitize(element, text)
    } else {
        text.replace("\r\n", "\n").replace('\r', "\n")
    };
    let text_field = has_editor(element);
    let extra = element.extra_mut();
    let mut moved = false;
    if extra.date.take().is_some() || new != old {
        cx.world.input.forget_edits(node);
        extra.user_edited = false;
        let end = length(&new);
        moved = extra.selection != (end, end) || extra.selection_direction != Direction::None;
        extra.selection = (end, end);
        extra.selection_direction = Direction::None;
        extra.composing = None;
    }
    extra.value = Some(new);
    extra.value_from_type = false;
    drop(document);
    if text_field && moved {
        range::control_changed(cx, node);
    }
}

pub fn text_value(cx: &mut Cx) -> JsResult {
    input_value(cx)
}

pub fn set_text_value(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string_not_null(0)?);
    set_value(cx, node, &text);
    Ok(Value::Undefined)
}

fn has_date(kind: &str) -> bool {
    matches!(kind, "date" | "month" | "week" | "time")
}

/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate>
pub fn value_as_date(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let millis = {
        let document = cx.world.document.borrow();
        let Some(kind) = document.element(node).map(Element::input_type).filter(|k| has_date(k)) else {
            return Ok(Value::Null);
        };
        let text = value(&document, node);
        if kind == "month" {
            // valueAsNumber counts months; valueAsDate denotes the first UTC day.
            moment("date", &format!("{text}-01"))
        } else {
            moment(kind, &text)
        }
    };
    match millis {
        Some(ms) if ms.abs() <= 8.64e15 => cx.vm.new_date(ms),
        _ => Ok(Value::Null),
    }
}

pub fn set_value_as_date(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let value = cx.arg(0);
    if !matches!(value, Value::Null | Value::Undefined | Value::Object(_)) {
        return cx.type_error("Expected a Date object or null");
    }
    let kind = cx.world.document.borrow().element(node).map_or("text", Element::input_type);
    if !has_date(kind) {
        return cx.throw("InvalidStateError", "This kind of input has no date");
    }
    let millis = match value {
        Value::Null | Value::Undefined => f64::NAN,
        _ => match cx.vm.date_value(value) {
            Some(time) => time,
            None => return cx.type_error("Expected a Date object"),
        },
    };
    let text = if millis.is_nan() {
        String::new()
    } else if kind == "month" {
        let (year, month, _) = date_of((millis as i64).div_euclid(86_400_000));
        format!("{year:04}-{month:02}")
    } else {
        moment_text(kind, millis)
    };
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

/// `stepUp` and `stepDown`:
/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup>
pub fn step(cx: &mut Cx, direction: f64) -> JsResult {
    let node = cx.this_node()?;
    let count = if cx.has(0) { f64::from(cx.long(0)?) } else { 1.0 };
    let (kind, next) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return Ok(Value::Undefined) };
        let kind = element.input_type();
        let Some(step) = step_of(element).filter(|_| has_number(kind)) else {
            drop(document);
            return cx.throw("InvalidStateError", "This input has no steps");
        };
        let current = as_number(element, &value(&document, node));
        (kind, stepped(element, current, Some(step), count * direction))
    };
    let Some(next) = next else { return Ok(Value::Undefined) };
    set_number(cx, node, kind, next)
}

/// A keyboard step on step="any" changes the current value by one, without
/// requiring alignment to an integer. Scripted stepUp/Down reject that mode.
pub(super) fn number_step(element: &Element, text: &str, direction: f64) -> Option<f64> {
    let current = number(&spook_dom::forms::number::submitted(text));
    stepped(element, current, step_of(element), direction).filter(|n| Some(*n) != current)
}

fn stepped(element: &Element, current: Option<f64>, step: Option<f64>, change: f64) -> Option<f64> {
    let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
    let (min, max) = (read("min"), read("max"));
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return None;
    }
    let start = current.unwrap_or(0.0);
    let mut new = if let Some(step) = step {
        let base = step_base(element);
        let position = |number: f64| {
            let n = (number - base) / step;
            if (n - n.round()).abs() <= 1e-9 { n.round() } else { n }
        };
        let index = position(start);
        let next = if index.fract() == 0.0 {
            index + change
        } else if change < 0.0 {
            index.floor()
        } else {
            index.ceil()
        };
        let next = max.map_or(next, |limit| next.min(position(limit).floor()));
        step_point(base, step, next)
    } else {
        let next = step_point(start, 1.0, change);
        max.map_or(next, |limit| next.min(limit))
    };
    if let Some(min) = min.filter(|min| new < *min) {
        new = min;
    }
    // An empty field has no previous value to move away from. For example,
    // stepDown() with min=7 starts at the minimum even though 7 exceeds 0.
    if !new.is_finite()
        || max.is_some_and(|max| new > max)
        || current.is_some_and(|old| (change < 0.0 && new > old) || (change > 0.0 && new < old))
    {
        return None;
    }
    Some(new)
}

// Selected text in controls.

/// Number and email editors also have a caret, though scripts cannot set it.
pub(super) fn has_editor(element: &Element) -> bool {
    element.is_html("textarea")
        || element.is_html("input")
            && matches!(
                element.input_type(),
                "text" | "search" | "tel" | "url" | "password" | "number" | "email"
            )
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#do-not-apply>
fn has_selection(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let element = document.element(node);
    let fits = element.is_some_and(|e| e.name == "textarea" || selectable(e.input_type()));
    Ok(fits.then_some(node))
}

pub(super) fn selection(cx: &Cx, node: NodeId) -> (u32, u32) {
    let document = cx.world.document.borrow();
    let end = length(&editing_value(&document, node));
    let (from, to) = document.element(node).and_then(|e| e.extra.as_ref()).map_or((0, 0), |e| e.selection);
    (from.min(end), to.min(end))
}

fn direction(cx: &Cx, node: NodeId) -> Direction {
    let tree = cx.world.document.borrow();
    tree.element(node).and_then(|e| e.extra.as_ref()).map_or(Direction::None, |e| e.selection_direction)
}

fn read_direction(cx: &mut Cx, index: usize) -> JsResult<Direction> {
    Ok(match cx.string_or(index, "none")?.as_str() {
        "forward" => Direction::Forward,
        "backward" => Direction::Backward,
        _ => Direction::None,
    })
}

/// Selects text from one end to the other.
pub fn select(cx: &mut Cx, node: NodeId, start: u32, end: u32) {
    if start == 0 && end == u32::MAX && super::input::date::select_all(cx, node) {
        return;
    }
    set_selection(cx, node, (start, end), Direction::None);
}

/// Pointer and keyboard selections have an anchor, even when dragging backwards.
pub(super) fn select_from(cx: &mut Cx, node: NodeId, anchor: u32, focus: u32) {
    if move_selection(cx, node, anchor, focus) && anchor != focus {
        events::fire_at(cx, node, "select", true, false);
    }
}

/// Dragging changes the range as the pointer moves, but only reports a
/// completed selection once the button is released.
pub(super) fn move_selection(cx: &mut Cx, node: NodeId, anchor: u32, focus: u32) -> bool {
    let dir = match anchor.cmp(&focus) {
        std::cmp::Ordering::Less => Direction::Forward,
        std::cmp::Ordering::Greater => Direction::Backward,
        std::cmp::Ordering::Equal => Direction::None,
    };
    let offsets = (anchor.min(focus), anchor.max(focus));
    update_selection(cx, node, offsets, dir)
}

/// Value and default changes may move the caret without selecting any text.
/// Do not replace a document range a script has explicitly set elsewhere.
fn adjust_selection(cx: &mut Cx, node: NodeId, offsets: (u32, u32), dir: Direction) -> bool {
    let mut tree = cx.world.document.borrow_mut();
    let Some(element) = tree.content_mut(node) else { return false };
    let extra = element.extra_mut();
    let moved = (extra.selection, extra.selection_direction) != (offsets, dir);
    extra.selection = offsets;
    extra.selection_direction = dir;
    if tree.interaction().focused == Some(node) {
        cx.world.input.set_anchor(offsets, dir);
    }
    drop(tree);
    if moved {
        range::control_changed(cx, node);
    }
    moved
}

/// Persist the clamp even if more text is appended immediately afterwards.
pub(super) fn default_changed(cx: &mut Cx, node: NodeId) {
    let tree = cx.world.document.borrow();
    let Some(extra) = tree.element(node).filter(|el| has_editor(el)).and_then(|el| el.extra.as_ref()) else {
        return;
    };
    if extra.value.is_some() || extra.selection == (0, 0) {
        return;
    }
    let limit = length(&value(&tree, node));
    let (from, to) = extra.selection;
    if to > limit {
        let dir = if from >= limit { Direction::None } else { extra.selection_direction };
        drop(tree);
        adjust_selection(cx, node, (from.min(limit), limit), dir);
    }
}

fn update_selection(cx: &mut Cx, node: NodeId, (start, end): (u32, u32), dir: Direction) -> bool {
    let limit = length(&editing_value(&cx.world.document.borrow(), node));
    let end = end.min(limit);
    let moved = adjust_selection(cx, node, (start.min(end), end), dir);
    range::select_control(cx, node);
    moved
}

fn set_selection(cx: &mut Cx, node: NodeId, offsets: (u32, u32), direction: Direction) {
    if cx.world.input.pending_caret.get() == Some(node)
        && cx.world.document.borrow().interaction().focused == Some(node)
    {
        cx.world.input.pending_caret.set(None);
    }
    if !update_selection(cx, node, offsets, direction) {
        return;
    }
    // Enqueue each script-driven select separately after the synchronous
    // changes to all fields have queued their selectionchange tasks.
    if let Ok(target) = cx.wrap(node) {
        let window = Rc::downgrade(&cx.world.window_for(node).unwrap_or_else(|| cx.window()));
        crate::streams::queue_microtask(cx, vec![target], move |cx, values| {
            let Some(window) = window.upgrade() else { return };
            cx.world.queue_for(Some(&window), values.to_vec(), |cx, values| {
                events::fire(cx, values[0], "select", true, false);
            });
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
        let focus = {
            let document = cx.world.document.borrow();
            document.interaction().focused != Some(node)
                && document.is_connected(node)
                && document.element(node).is_some_and(has_editor)
        };
        if focus {
            super::focus::run(cx, node);
        }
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
            let dir = direction(cx, node);
            set_selection(cx, node, (start, end.max(start)), dir);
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
            let dir = direction(cx, node);
            set_selection(cx, node, (start, end), dir);
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "selectionDirection",
        |cx| match has_selection(cx)? {
            Some(node) => cx.new_string(match direction(cx, node) {
                Direction::None => "none",
                Direction::Forward => "forward",
                Direction::Backward => "backward",
            }),
            None => Ok(Value::Null),
        },
        |cx| {
            let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
            let dir = read_direction(cx, 0)?;
            let offsets = selection(cx, node);
            set_selection(cx, node, offsets, dir);
            Ok(Value::Undefined)
        },
    ),
    Method("setSelectionRange", 2, |cx| {
        let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
        let (start, end) = (cx.ulong(0)?, cx.ulong(1)?);
        let dir = read_direction(cx, 2)?;
        set_selection(cx, node, (start, end), dir);
        Ok(Value::Undefined)
    }),
    Method("setRangeText", 1, |cx| {
        if cx.arg_count() == 2 {
            return cx.type_error("Specify both the start and the end of the replacement");
        }
        let text = cx.string(0)?;
        let offsets = if cx.arg_count() > 1 { Some((cx.ulong(1)?, cx.ulong(2)?)) } else { None };
        let mode = cx.string_or(3, "preserve")?;
        if !matches!(mode.as_str(), "select" | "start" | "end" | "preserve") {
            return cx.type_error("Unknown selection mode");
        }
        let Some(node) = has_selection(cx)? else { return cx.throw("InvalidStateError", NO_SELECTION) };
        let old = selection(cx, node);
        let (start, end) = offsets.unwrap_or(old);
        if start > end {
            return cx.throw("IndexSizeError", "The start is after the end");
        }
        let value = value(&cx.world.document.borrow(), node);
        let limit = length(&value);
        let (start, end) = (start.min(limit), end.min(limit));
        let new_end = start + length(&text);
        let changed = replace(&value, start, end - start, &text);
        let focused = cx.world.document.borrow().interaction().focused == Some(node);
        let mut replaced = false;
        if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
            // The requested end uses the replacement's original UTF-16
            // length, before normalizing the control's value.
            let changed = if element.name == "input" {
                sanitize(element, &changed)
            } else {
                changed.replace("\r\n", "\n").replace('\r', "\n")
            };
            replaced = changed != value;
            if replaced {
                cx.world.input.forget_edits(node);
                element.extra_mut().user_edited = false;
            }
            let extra = element.extra_mut();
            extra.value = Some(changed);
            extra.value_from_type = false;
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
        // A focused field can replace its visible selection without
        // changing its endpoints. Preserve the existing forward direction.
        let dir =
            if direction(cx, node) == Direction::Forward { Direction::Forward } else { Direction::None };
        if focused && replaced {
            range::control_changed(cx, node);
        }
        set_selection(cx, node, (from, to), dir);
        Ok(Value::Undefined)
    }),
];

// Selects.

pub fn select_of(document: &Document, option: NodeId) -> Option<NodeId> {
    document.select_of(option)
}

pub fn option_list(document: &Document, select: NodeId) -> Vec<NodeId> {
    document.options(select)
}

pub fn is_selected(document: &Document, option: NodeId) -> bool {
    document.is_selected(option)
}

pub fn option_value(document: &Document, option: NodeId) -> String {
    document.option_attribute(option, "value").map_or_else(|| document.option_text(option), str::to_owned)
}

/// Selects one option of a list and no other, or changes one of several.
pub fn set_selected(cx: &mut Cx, option: NodeId, selected: bool) {
    spook_dom::forms::select::set_selected(&mut cx.world.document.borrow_mut(), option, selected);
    selectedcontent::settle(cx);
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
    super::custom_elements::property_change(cx, |cx| set_option_at(cx, index, value))
}

fn set_option_at(cx: &mut Cx, index: u32, value: Value) -> JsResult<()> {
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
    cx.world.input.choices.changed(&document, select);
    let option = usize::try_from(index).ok().and_then(|i| document.options(select).get(i).copied());
    spook_dom::forms::select::choose(&mut document, select, option);
    drop(document);
    selectedcontent::settle(cx);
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
    cx.world.input.choices.changed(&document, select);
    let option = document.options(select).into_iter().find(|n| option_value(&document, *n) == value);
    spook_dom::forms::select::choose(&mut document, select, option);
    drop(document);
    selectedcontent::settle(cx);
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

/// The same after some nodes came, left or moved. Nearly all of them have nothing to
/// do with forms, and a page can have thousands of names.
pub(crate) fn prune_past_names_for(cx: &Cx, nodes: &[NodeId]) {
    let has_names = !cx.world.form_past_names.borrow().is_empty();
    if has_names && may_change_owners(&cx.world.document.borrow(), nodes) {
        prune_past_names(cx);
    }
}

/// Whether a control may belong to another form once these are somewhere else.
fn may_change_owners(document: &Document, nodes: &[NodeId]) -> bool {
    let matters = |node: NodeId| {
        document.element(node).is_some_and(|element| {
            // Controls can name their form.
            spook_dom::forms::is_listed(element)
                || element.is_html("form")
                || element.is_html("img")
                || element.attr("id").is_some()
        })
    };
    nodes.iter().any(|node| matters(*node) || document.descendants(*node).any(matters))
}

// Forget aliases at the owner change, even if the control returns before
// the next lookup. Renaming a control alone leaves its aliases intact.
pub(crate) fn prune_past_names(cx: &Cx) {
    let mut maps = cx.world.form_past_names.borrow_mut();
    if maps.is_empty() {
        return;
    }
    let document = cx.world.document.borrow();
    maps.retain(|form, names| {
        names.retain(|_, node| {
            let current = if document.element(*node).is_some_and(|e| e.is_html("img")) {
                implicit_owner(&document, *node)
            } else {
                owner(&document, *node)
            };
            current == Some(*form)
        });
        !names.is_empty()
    });
}

// Assignment and deletion need only visibility. Calling the named getter
// here would remember aliases for fields the script has never read.
fn visible_form_name(vm: &mut Vm, object: ObjectId, key: PropertyKey) -> bool {
    if vm.is_symbol(key) || vm.has_ordinary_own_property(object, key) {
        return false;
    }
    let name = vm.key_name(key).to_string();
    let Some((cx, form)) = context(vm, object) else { return false };
    if name.is_empty() {
        return false;
    }
    if cx.world.form_past_names.borrow().get(&form).is_some_and(|names| names.contains_key(&name)) {
        return true;
    }
    let document = cx.world.document.borrow();
    document
        .named_in_any_order(document.root_of(form), &name)
        .into_iter()
        .any(|node| is_member(&document, form, node) || is_form_image(&document, form, node))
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
        if name.is_empty() || cx.vm.has_ordinary_own_property(object, key) {
            return Ok(None);
        }
        let (named, images) = {
            let document = cx.world.document.borrow();
            // Even reading form.matches or form.submit comes through here.
            // Only multiple matches need tree order, supplied by the live list.
            let candidates = document.named_in_any_order(document.root_of(form), &name);
            let mut found: Vec<_> =
                candidates.iter().copied().filter(|n| is_member(&document, form, *n)).collect();
            let images = found.is_empty();
            if images {
                found = candidates.into_iter().filter(|n| is_form_image(&document, form, *n)).collect();
            }
            (found, images)
        };
        let value = match named[..] {
            [] => {
                let maps = cx.world.form_past_names.borrow();
                let Some(&node) = maps.get(&form).and_then(|names| names.get(&name)) else {
                    return Ok(None);
                };
                drop(maps);
                cx.wrap(node)?
            }
            [one] => {
                cx.world.form_past_names.borrow_mut().entry(form).or_default().insert(name, one);
                cx.wrap(one)?
            }
            _ => {
                // A retained list keeps its original category even when a
                // subsequent lookup would now prefer controls over images.
                let cache_key = (form, images, name.clone());
                if let Some(&list) = cx.world.form_lists.borrow().get(&cache_key) {
                    return Ok(Some((Value::Object(list), Flags::CONFIGURABLE)));
                }
                let belongs = if images { is_form_image } else { is_member };
                let list =
                    collection::live_in_tree(&mut cx, "RadioNodeList", form, move |document, node| {
                        document.element(node).is_some_and(|e| {
                            (e.attr("id") == Some(name.as_str()) || e.attr("name") == Some(name.as_str()))
                                && belongs(document, form, node)
                        })
                    })?;
                if let Value::Object(id) = list {
                    cx.world.form_lists.borrow_mut().insert(cache_key, id);
                }
                list
            }
        };
        Ok(Some((value, Flags::CONFIGURABLE)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        if matches!(key, PropertyKey::Index(_)) {
            return Ok(Some(false));
        }
        Ok(visible_form_name(vm, object, key).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        if let PropertyKey::Index(index) = key {
            let Some((cx, form)) = context(vm, object) else { return Ok(None) };
            let count = listed(&cx.world.document.borrow(), form).len();
            return Ok(Some(index as usize >= count));
        }
        Ok(visible_form_name(vm, object, key).then_some(false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, form)) = context(vm, object) else { return Ok(Vec::new()) };
        let document = cx.world.document.borrow();
        let maps = cx.world.form_past_names.borrow();
        // Group aliases by target, preserving insertion order within each group.
        let mut past = spook_js::FastMap::<NodeId, Vec<&str>>::default();
        if let Some(entries) = maps.get(&form) {
            for (name, node) in entries {
                past.entry(*node).or_default().push(name);
            }
        }
        let mut keys = Vec::new();
        let mut names = indexmap::IndexSet::<&str>::new();
        for node in document.descendants(document.root_of(form)) {
            let Some(element) = document.element(node) else { continue };
            let listed = is_member(&document, form, node);
            if listed {
                keys.push(PropertyKey::Index(keys.len() as u32));
            }
            if listed || is_form_image(&document, form, node) {
                names.extend([element.attr("id"), element.attr("name")].into_iter().flatten());
            }
            if let Some(aliases) = past.remove(&node) {
                names.extend(aliases);
            }
        }
        // Numeric keys use only the indexed getter. Ordinary own properties
        // are appended separately by the VM and hide matching named properties.
        for name in names {
            if !name.is_empty()
                && let key @ PropertyKey::Atom(_) = cx.vm.key(name)
                && !cx.vm.has_ordinary_own_property(object, key)
            {
                keys.push(key);
            }
        }
        Ok(keys)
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
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, select)) = context(vm, object) else { return Ok(Vec::new()) };
        let count = cx.world.document.borrow().options(select).len();
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

// Validity: <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints>

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flaw {
    ValueMissing,
    TypeMismatch,
    PatternMismatch,
    TooLong,
    TooShort,
    RangeUnderflow,
    RangeOverflow,
    StepMismatch,
    BadInput,
    CustomError,
}

impl Flaw {
    fn message(self) -> &'static str {
        match self {
            Self::ValueMissing => "Please fill in this field.",
            Self::TypeMismatch => "Please enter a value of the right kind.",
            Self::PatternMismatch => "Please match the requested format.",
            Self::TooLong => "Please shorten this text.",
            Self::TooShort => "Please lengthen this text.",
            Self::RangeUnderflow => "This value is too small.",
            Self::RangeOverflow => "This value is too large.",
            Self::StepMismatch => "Please enter a valid value.",
            Self::BadInput => "Please enter a number.",
            Self::CustomError => "",
        }
    }
}

struct Validity(Value);

pub(super) fn validity(cx: &mut Cx, owner: Value) -> JsResult {
    cx.cached("validity", |cx| cx.create("ValidityState", Validity(owner)))
}

#[derive(Default)]
pub(super) struct CustomValidity {
    flags: Vec<Flaw>,
    pub(super) message: String,
    anchor: Option<Value>,
}

impl CustomValidity {
    pub(super) fn trace(&self, tracer: &mut spook_js::Tracer) {
        if let Some(anchor) = self.anchor {
            tracer.value(anchor);
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setvalidity>
pub(super) fn set_validity(cx: &mut Cx) -> JsResult {
    let node = custom_elements::form_control(cx)?;
    let dict = cx.dict(0)?;
    // Dictionary members are read in lexicographic order. Getters can run
    // scripts; install the new state only after every conversion succeeds.
    let mut flags = Vec::new();
    for (name, flaw) in [
        ("badInput", Flaw::BadInput),
        ("customError", Flaw::CustomError),
        ("patternMismatch", Flaw::PatternMismatch),
        ("rangeOverflow", Flaw::RangeOverflow),
        ("rangeUnderflow", Flaw::RangeUnderflow),
        ("stepMismatch", Flaw::StepMismatch),
        ("tooLong", Flaw::TooLong),
        ("tooShort", Flaw::TooShort),
        ("typeMismatch", Flaw::TypeMismatch),
        ("valueMissing", Flaw::ValueMissing),
    ] {
        if cx.member_bool(dict, name)? {
            flags.push(flaw);
        }
    }
    let mut message = cx.string_or(1, "")?.replace("\r\n", "\n").replace('\r', "\n");
    if flags.is_empty() {
        message.clear();
    } else if message.is_empty() {
        return cx.type_error("An invalid control requires a validation message");
    }
    let anchor = if cx.has(2) {
        let target = cx.node(2)?;
        if !cx.is(cx.arg(2), "HTMLElement") {
            return cx.type_error("The validation anchor must be an HTML element");
        }
        if !cx.world.document.borrow().is_shadow_including_ancestor(node, target) {
            return cx.throw("NotFoundError", "The validation anchor is outside the control");
        }
        Some(cx.arg(2))
    } else {
        None
    };
    let state = cx.state::<custom_elements::Internals>()?;
    mark_custom_error(cx, node, !flags.is_empty());
    state.validation.replace(CustomValidity { flags, message, anchor });
    Ok(Value::Undefined)
}

impl State for Validity {
    fn trace(&self, tracer: &mut spook_js::Tracer) {
        tracer.value(self.0);
    }
}

fn has_flaw(cx: &mut Cx, flaw: Flaw) -> JsResult {
    let owner = cx.state::<Validity>()?.0;
    let Some(node) = cx.node_of(owner) else { return Ok(Value::FALSE) };
    Ok(flaws(cx, node).contains(&flaw).into())
}

pub const VALIDITY: Interface = interface("ValidityState").members(&[
    Get("valueMissing", |cx| has_flaw(cx, Flaw::ValueMissing)),
    Get("typeMismatch", |cx| has_flaw(cx, Flaw::TypeMismatch)),
    Get("patternMismatch", |cx| has_flaw(cx, Flaw::PatternMismatch)),
    Get("tooLong", |cx| has_flaw(cx, Flaw::TooLong)),
    Get("tooShort", |cx| has_flaw(cx, Flaw::TooShort)),
    Get("rangeUnderflow", |cx| has_flaw(cx, Flaw::RangeUnderflow)),
    Get("rangeOverflow", |cx| has_flaw(cx, Flaw::RangeOverflow)),
    Get("stepMismatch", |cx| has_flaw(cx, Flaw::StepMismatch)),
    Get("badInput", |cx| has_flaw(cx, Flaw::BadInput)),
    Get("customError", |cx| has_flaw(cx, Flaw::CustomError)),
    Get("valid", |cx| {
        let owner = cx.state::<Validity>()?.0;
        let Some(node) = cx.node_of(owner) else { return Ok(Value::TRUE) };
        Ok(flaws(cx, node).is_empty().into())
    }),
]);

/// What a script said is wrong with a control.
fn custom_message(cx: &mut Cx, node: NodeId) -> String {
    let Some(object) = cx.world.wrapper(node) else { return String::new() };
    let Some(platform) = cx.world.platform(cx.vm, object.into()) else { return String::new() };
    let message = platform.cache.borrow().iter().find(|(name, _)| *name == "customValidity").map(|(_, v)| *v);
    message.and_then(|message| cx.text(message).ok()).unwrap_or_default()
}

fn mark_custom_error(cx: &Cx, node: NodeId, invalid: bool) {
    let mut document = cx.world.document.borrow_mut();
    let was = document.element(node).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.custom_invalid);
    if was != invalid
        && let Some(element) = document.element_mut(node)
    {
        element.extra_mut().custom_invalid = invalid;
    }
}

/// Whether a control is checked at all.
pub(super) fn is_candidate(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    if element.namespace != Namespace::Html {
        return false;
    }
    let is_kind = match element.name.as_str() {
        // Even input states where readonly does not affect editing are
        // barred from constraint validation when the attribute is present.
        "input" => {
            element.attr("readonly").is_none()
                && !matches!(element.input_type(), "hidden" | "reset" | "button")
        }
        "button" => is_submit_button(document, node),
        "select" => true,
        "textarea" => element.attr("readonly").is_none(),
        _ => element.is_custom_control() && element.attr("readonly").is_none(),
    };
    let in_list =
        || document.ancestors(node).any(|n| document.element(n).is_some_and(|e| e.is_html("datalist")));
    is_kind && !document.is_disabled(node) && !in_list()
}

/// The first option of a dropdown can be a placeholder through ordinary
/// wrappers, but a choice in an optgroup is never the placeholder.
fn missing_selection(document: &Document, select: NodeId, element: &Element) -> bool {
    let selected = document.selected_options(select);
    let Some(&option) = selected.first() else { return true };
    element.attr("multiple").is_none()
        && element.attr("size").and_then(reflect::parse_integer).unwrap_or(1) <= 1
        && document.option_group(option).is_none()
        && document.options(select).first() == Some(&option)
        && option_value(document, option).is_empty()
}

fn flaws(cx: &mut Cx, node: NodeId) -> Vec<Flaw> {
    let document = cx.world.document.borrow();
    if document.element(node).is_some_and(Element::is_custom_control) {
        return custom_elements::internals_for(cx, node)
            .map(|state| state.validation.borrow().flags.clone())
            .unwrap_or_default();
    }
    native_flaws(&document, node)
}

fn native_flaws(document: &Document, node: NodeId) -> Vec<Flaw> {
    let mut found = Vec::new();
    let Some(element) = document.element(node) else { return found };
    // validationMessage uses the first failure. Keep the author's message
    // visible even when the value also fails a built-in constraint.
    if element.extra.as_ref().is_some_and(|e| e.custom_invalid) {
        found.push(Flaw::CustomError);
    }
    {
        let kind = if element.name == "input" { element.input_type() } else { element.name.as_str() };
        let text = if kind == "select" { String::new() } else { value(document, node) };
        let is_required = element.attr("required").is_some();
        let is_mutable =
            !document.is_disabled(node) && !(element.is_text_control() && element.attr("readonly").is_some());
        let is_missing = match kind {
            "checkbox" => is_required && !element.is_checked(),
            // Those without a name are in no group that could miss one.
            "radio" if element.is_checked() || element.attr("name").is_none_or(str::is_empty) => false,
            "radio" => {
                let group = radio_group(document, node);
                let mut others = group.iter().filter_map(|id| document.element(*id));
                (is_required || others.clone().any(|e| e.attr("required").is_some()))
                    && !others.any(Element::is_checked)
            }
            "file" => is_required && element.extra.as_ref().is_none_or(|extra| extra.files.is_empty()),
            "select" => is_required && missing_selection(document, node, element),
            "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button" | "output"
            | "fieldset" | "object" => false,
            _ => is_required && is_mutable && text.is_empty(),
        };
        if text.is_empty()
            && element.extra.as_ref().is_some_and(|extra| match kind {
                "date" => extra.date.as_deref().is_some_and(|d| d.has_input()),
                "number" => extra.user_edited && extra.value.as_ref().is_some_and(|v| !v.is_empty()),
                _ => false,
            })
        {
            found.push(Flaw::BadInput);
        }
        if is_missing {
            found.push(Flaw::ValueMissing);
        }
        let multiple_emails = kind == "email" && element.attr("multiple").is_some();
        let is_wrong = match kind {
            "url" => url::Url::parse(&text).is_err(),
            "email" if multiple_emails => !text.split(',').all(is_email),
            "email" => !is_email(&text),
            _ => false,
        };
        if is_wrong && !text.is_empty() {
            found.push(Flaw::TypeMismatch);
        }
        if matches!(kind, "text" | "search" | "url" | "tel" | "email" | "password")
            && !text.is_empty()
            && let Some(pattern) = element.attr("pattern")
            && fits_pattern(pattern, &text, multiple_emails) == Some(false)
        {
            found.push(Flaw::PatternMismatch);
        }
        // Lengths only count for what the user typed.
        if !matches!(kind, "date" | "number")
            && element.is_text_control()
            && element.extra.as_ref().is_some_and(|e| e.user_edited)
        {
            let limit = |name: &str| {
                element.attr(name).and_then(reflect::parse_integer).and_then(|n| u32::try_from(n).ok())
            };
            if limit("maxlength").is_some_and(|max| length(&text) > max) {
                found.push(Flaw::TooLong);
            }
            if limit("minlength").is_some_and(|min| !text.is_empty() && length(&text) < min) {
                found.push(Flaw::TooShort);
            }
        }
        if let Some(number) = Some(()).filter(|()| has_number(kind)).and_then(|()| as_number(element, &text))
        {
            if let Some((below, above)) = range_errors(element, Some(number)) {
                if below {
                    found.push(Flaw::RangeUnderflow);
                }
                if above {
                    found.push(Flaw::RangeOverflow);
                }
            }
            if step_mismatch(element, number) {
                found.push(Flaw::StepMismatch);
            }
        }
    }
    found
}

/// Whether text matches a `pattern`, or `None` if that is not a valid one.
fn fits_pattern(pattern: &str, text: &str, multiple_emails: bool) -> Option<bool> {
    // Test the pattern itself first: wrapping an invalid pattern could make
    // it valid. Use the JS engine directly so CSS never calls page code.
    use spook_js::regexp::Program;
    Program::new(pattern, "v").ok()?;
    let expression = Program::new(&format!("^(?:{pattern})$"), "v").ok()?;
    // Bound backtracking even outside a script task, across all addresses.
    let mut checks = 0;
    let mut interrupt = || {
        checks += 1;
        checks > 128
    };
    for part in text.split(|c| multiple_emails && c == ',') {
        if !matches!(expression.find_in(part, &mut interrupt), Ok(Some(_))) {
            return Some(false);
        }
    }
    Some(true)
}

pub(super) fn show_feedback(document: &mut Document, node: NodeId) {
    let Some(element) = document.element(node) else { return };
    if matches!(element.name.as_str(), "input" | "textarea" | "select")
        && !element.extra.as_ref().is_some_and(|extra| extra.user_validity)
        && let Some(element) = document.element_mut(node)
    {
        element.extra_mut().user_validity = true;
    }
}

fn valid_control(document: &Document, node: NodeId) -> Option<bool> {
    let element = document.element(node)?;
    if !is_candidate(document, node) {
        return None;
    }
    if element.is_custom_control() {
        return Some(!element.extra.as_ref().is_some_and(|e| e.custom_invalid));
    }
    Some(native_flaws(document, node).is_empty())
}

/// A selector only observes constraint state. A form checks the controls it
/// owns in the same tree; a fieldset checks all its descendant controls.
pub fn selector_validity(document: &Document, node: NodeId) -> Option<bool> {
    let element = document.element(node)?;
    let invalid = |n| valid_control(document, n) == Some(false);
    if element.is_html("form") {
        let fails = |n| owner(document, n) == Some(node) && invalid(n);
        return Some(
            !document.descendants(node).any(fails)
                && !document.external_form_controls(node).into_iter().any(fails),
        );
    }
    if element.is_html("fieldset") {
        return Some(!document.descendants(node).any(invalid));
    }
    valid_control(document, node)
}

fn is_invalid(cx: &Cx, node: NodeId) -> bool {
    valid_control(&cx.world.document.borrow(), node) == Some(false)
}

/// An anchor may have moved since the page set the validation message.
fn correction(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let anchor = custom_elements::internals_for(cx, node)
        .and_then(|state| state.validation.borrow().anchor)
        .and_then(|value| cx.node_of(value))
        .filter(|target| cx.world.document.borrow().is_shadow_including_ancestor(node, *target));
    anchor.and_then(|target| super::focus::delegate(cx, target)).or_else(|| super::focus::delegate(cx, node))
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#statically-validate-the-constraints>
fn validate(cx: &mut Cx, form: Option<NodeId>, controls: &[NodeId], report: bool) -> bool {
    // Determine the invalid controls before handlers can edit or remove them.
    let invalid: Vec<_> = controls.iter().copied().filter(|node| is_invalid(cx, *node)).collect();
    if invalid.is_empty() {
        return true;
    }
    let targets: Vec<_> = invalid.iter().filter_map(|node| cx.wrap(*node).ok()).collect();
    cx.hold(&targets);
    let before = cx.world.document.borrow().interaction().focused;
    let revision = cx.world.input.focus_revision.get();
    let mut unhandled = Vec::new();
    for node in invalid {
        if events::fire_at(cx, node, "invalid", false, true) && report {
            unhandled.push(node);
        }
    }
    // Canceling an event suppresses reporting, but the form is still invalid.
    // Respect a listener that moved focus elsewhere. Removing the focused
    // field clears focus, so the next unhandled field still needs reporting.
    let after = cx.world.document.borrow().interaction().focused;
    let lost_field = after.is_none()
        && before.is_some_and(|id| {
            let document = cx.world.document.borrow();
            !document.is_connected(id) || document.is_disabled(id)
        });
    let unchanged = after == before && cx.world.input.focus_revision.get() == revision;
    if report && (lost_field || unchanged) {
        for node in unhandled {
            let candidate = |cx: &Cx| {
                let document = cx.world.document.borrow();
                if !document.is_connected(node)
                    || owner(&document, node) != form
                    || valid_control(&document, node) != Some(false)
                {
                    return None;
                }
                drop(document);
                correction(cx, node)
            };
            if let Some(target) = candidate(cx) {
                let stale = |cx: &Cx| candidate(cx) != Some(target);
                super::focus::focus_correction(cx, target, &stale);
                let focused = cx.world.document.borrow().interaction().focused;
                // A focus listener can also correct or reassign its own
                // control. Keep looking unless it chose a different target.
                if focused.is_some_and(|id| id != target) {
                    break;
                }
                if stale(cx) {
                    continue;
                }
                if focused == Some(target) {
                    cx.view_of(target).reveal(target);
                }
                break;
            }
        }
    }
    false
}

pub fn check_form(cx: &mut Cx, form: NodeId, report: bool) -> bool {
    let controls = listed_with_images(&cx.world.document.borrow(), form);
    validate(cx, Some(form), &controls, report)
}

pub(super) fn check_control(cx: &mut Cx, node: NodeId, report: bool) -> bool {
    // An unassociated control must still be unassociated when we report.
    let form = owner(&cx.world.document.borrow(), node);
    validate(cx, form, &[node], report)
}

pub const VALIDATION: &[Member] = &[
    Get("willValidate", |cx| {
        let node = cx.this_node()?;
        Ok(is_candidate(&cx.world.document.borrow(), node).into())
    }),
    Get("validity", |cx| validity(cx, cx.this)),
    Get("validationMessage", |cx| {
        let node = cx.this_node()?;
        let is_candidate = is_candidate(&cx.world.document.borrow(), node);
        let first = if is_candidate { flaws(cx, node).first().copied() } else { None };
        let message = match first {
            Some(Flaw::CustomError) => custom_message(cx, node),
            Some(Flaw::BadInput)
                if cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "date") =>
            {
                "Please enter a valid date.".to_owned()
            }
            Some(flaw) => flaw.message().to_owned(),
            None => String::new(),
        };
        cx.new_string(&message)
    }),
    Method("checkValidity", 0, |cx| {
        let node = cx.this_node()?;
        Ok(check_control(cx, node, false).into())
    }),
    Method("reportValidity", 0, |cx| {
        let node = cx.this_node()?;
        Ok(check_control(cx, node, true).into())
    }),
    Method("setCustomValidity", 1, |cx| {
        let node = cx.this_node()?;
        let message = cx.string(0)?.replace("\r\n", "\n").replace('\r', "\n");
        mark_custom_error(cx, node, !message.is_empty());
        let message = cx.vm.new_string(&message);
        cx.set_cached("customValidity", message);
        Ok(Value::Undefined)
    }),
];

/// The byte offsets of the selected part of a value.
pub fn selected_bytes(text: &str, (start, end): (u32, u32)) -> (usize, usize) {
    (byte(text, start), byte(text, end.max(start)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_some_nodes_change_whose_controls_are_whose() {
        for (html, expected) in [
            ("text", false),
            ("<p class=a>one <b>two</b></p>", false),
            ("<p><input></p>", true),
            ("<div><form></form></div>", true),
            ("<p><img></p>", true),
            ("<p id=a></p>", true),
        ] {
            let document = spook_html::parse(&format!("<!doctype html><body>{html}"));
            let is_body = |node: &NodeId| document.element(*node).is_some_and(|e| e.is_html("body"));
            let body = document.descendants(document.root()).find(is_body).unwrap();
            let nodes: Vec<NodeId> = document.children(body).collect();
            assert_eq!(may_change_owners(&document, &nodes), expected, "{html}");
        }
    }

    #[test]
    fn clamping_does_not_change_the_dirty_flag_even_when_values_match() {
        for dirty in [false, true] {
            let mut input = Element::new(
                "input",
                vec![
                    spook_dom::Attribute::new("type", "range"),
                    spook_dom::Attribute::new("value", "85"),
                    spook_dom::Attribute::new("max", "40"),
                ],
            );
            if dirty {
                input.extra_mut().value = Some("85".into());
            }
            range_constraint_changed(&mut input, "max", None);
            input.attributes.pop();
            range_constraint_changed(&mut input, "max", Some("40"));
            let extra = input.extra.as_deref().unwrap();
            assert_eq!(extra.value.as_deref(), Some("40"));
            assert_eq!(extra.value_from_type, !dirty);
            assert_eq!(input.attr("value"), Some("85"));
        }
    }

    #[test]
    fn color_fallback_is_distinct_from_a_stored_color_on_type_change() {
        let mut input = Element::new("input", Vec::new());
        assert_eq!(sanitize_as(&input, "color", ""), "#000000");
        assert_eq!(outgoing_value(&input, "color", "text"), "");
        input.extra_mut().selection = (0, 0);
        assert_eq!(outgoing_value(&input, "color", "search"), "");
        for kind in ["hidden", "checkbox", "radio", "submit"] {
            assert_eq!(outgoing_value(&input, "color", kind), "#000000");
        }
        for color in ["#000000", "#ffffff"] {
            input.extra_mut().value = Some(color.to_owned());
            assert_eq!(outgoing_value(&input, "color", "text"), color);
        }
    }

    #[test]
    fn type_transitions_read_the_previous_mode_before_sanitizing_the_next() {
        let input = Element::new("input", vec![spook_dom::Attribute::new("value", "#ABCDEF")]);
        assert_eq!(outgoing_value(&input, "color", "text"), "#abcdef");
        assert_eq!(outgoing_value(&input, "checkbox", "text"), "#ABCDEF");
        let empty = Element::new("input", Vec::new());
        assert_eq!(outgoing_value(&empty, "radio", "text"), "");
        assert_eq!(outgoing_value(&empty, "range", "text"), "50");
    }

    #[test]
    fn dates_go_both_ways() {
        for (kind, text) in [
            ("date", "2024-02-29"),
            ("date", "1969-12-31"),
            ("month", "1968-03"),
            ("week", "2020-W53"),
            ("week", "2019-W01"),
            ("time", "13:05"),
            ("time", "13:05:07.25"),
            ("datetime-local", "2001-01-01T00:00:01"),
        ] {
            let value = moment(kind, text).unwrap_or_else(|| panic!("{text} is valid"));
            assert_eq!(moment_text(kind, value), text);
        }
        assert_eq!(moment("date", "2023-02-29"), None);
        assert_eq!(moment("week", "2019-W53"), None);
        assert_eq!(moment("date", "2023-2-9"), None);
    }

    #[test]
    fn numbers_and_addresses_follow_the_rules() {
        assert_eq!(number("-1.5e2"), Some(-150.0));
        assert_eq!(number("1."), None);
        assert_eq!(number("+1"), None);
        assert!(is_email("a.b+c@example.org"));
        assert!(!is_email("a@-b.c"));
        assert!(!is_email("a"));
    }
}
