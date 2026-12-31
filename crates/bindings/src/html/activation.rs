//! What a click on an element does:
//! <https://dom.spec.whatwg.org/#eventtarget-activation-behavior>

use super::media::controls;
use super::navigable::Trip;
use super::navigation::Cause;
use super::overlays::{command, popover};
use super::{files, focus, forms, html_name, navigable, navigation};
use crate::dom::{events, mutation};
use crate::embedder::{Credentials, ReferrerPolicy, Request};
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_js::Value;
use spook_net::policies::Sandbox;
use url::Url;

/// A listener can change any input into a checkbox before canceling the click.
pub struct Undo {
    checked: bool,
    indeterminate: bool,
    previous_radio: Option<NodeId>,
}

fn input_type(cx: &Cx, node: NodeId) -> &'static str {
    cx.world.document.borrow().element(node).map_or("", |e| e.input_type())
}

#[derive(Clone, Copy)]
enum Source {
    Script,
    User,
    AssistiveLabel,
}

/// `element.click()`
pub fn click(cx: &mut Cx, node: NodeId) {
    synthetic_click(cx, node, None, Source::Script);
}

/// The user clicked an element without a pointer, such as with a key.
pub fn press(cx: &mut Cx, node: NodeId) {
    let shows_summary = focus::has_default_summary(&cx.world.document.borrow(), node);
    let allowed = synthetic_click(cx, node, None, Source::User);
    // Listeners may have added a summary, which works by itself.
    if shows_summary && allowed && focus::has_default_summary(&cx.world.document.borrow(), node) {
        toggle_details(cx, node);
    }
}

pub(super) fn press_label(cx: &mut Cx, node: NodeId) {
    synthetic_click(cx, node, None, Source::AssistiveLabel);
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
/// `from` is the click on a label that this one follows from. Returns whether
/// there was one that nothing canceled.
fn synthetic_click(cx: &mut Cx, node: NodeId, from: Option<Value>, source: Source) -> bool {
    if cx.world.document.borrow().blocks_clicks(node) {
        return false;
    }
    // A label may be inside of what it clicks.
    if cx.world.input.clicking.borrow().contains(&node) {
        return false;
    }
    let mut allowed = false;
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
            event.trusted.set(!matches!(source, Source::Script));
            event.assistive_label.set(matches!(source, Source::AssistiveLabel));
        }
        allowed = events::dispatch(cx, target, event);
    }
    cx.world.input.clicking.borrow_mut().retain(|n| *n != node);
    allowed
}

/// Keep the original click path for the label's interactive-content rule.
/// The label's control, in contrast, is resolved after listeners have run.
/// <https://html.spec.whatwg.org/multipage/forms.html#the-label-element>
pub fn click_target(cx: &Cx, path: &[(NodeId, bool)], bubbles: bool) -> Option<NodeId> {
    let mut found = (0..path.len()).filter(|&at| (bubbles || path[at].1) && has_behavior(cx, path[at].0));
    let mut at = found.next()?;
    // A label in a button is only its text, if it is not for anything.
    let is_idle = |node| {
        let document = cx.world.document.borrow();
        document.element(node).is_some_and(|e| e.is_html("label"))
            && forms::labeled(&document, node).is_none()
    };
    if is_idle(path[at].0)
        && let Some(button) = found.find(|&at| html_name(cx, path[at].0) == "button")
    {
        at = button;
    }
    let node = path[at].0;
    let document = cx.world.document.borrow();
    if document.element(node)?.is_html("label") {
        // Links, buttons and other descendants with activation behavior
        // already win the search above. These are interactive without it.
        for &(child, _) in &path[..at] {
            let Some(element) = document.element(child) else { continue };
            if element.namespace == spook_dom::Namespace::Html
                && match element.name.as_str() {
                    "details" | "embed" | "iframe" | "select" | "textarea" => true,
                    "img" => element.attr("usemap").is_some(),
                    "object" => element.holds_document(),
                    _ => false,
                }
            {
                return None;
            }
        }
    }
    Some(node)
}

pub fn has_behavior(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let Some(element) = document.element(node) else { return false };
    match element.name.as_str() {
        "a" => element.link().is_some(),
        "area" => element.is_html("area") && element.attr("href").is_some(),
        "input" => element.is_html("input") && element.input_type() != "hidden",
        "button" | "label" => element.namespace == spook_dom::Namespace::Html,
        "summary" => focus::is_details_summary(&document, node),
        "audio" | "video" => element.attr("controls").is_some(),
        _ => false,
    }
}

/// <https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior>
pub fn before(cx: &mut Cx, node: NodeId) -> Option<Undo> {
    let (kind, mut undo) = {
        let document = cx.world.document.borrow();
        let element = document.element(node).filter(|e| e.is_html("input"))?;
        let undo = Undo {
            checked: element.is_checked(),
            indeterminate: element.extra.as_ref().is_some_and(|extra| extra.indeterminate),
            previous_radio: None,
        };
        (element.input_type(), undo)
    };
    match kind {
        "checkbox" => {
            let mut document = cx.world.document.borrow_mut();
            let element = document.element_mut(node)?;
            let extra = element.extra_mut();
            extra.checked = Some(!undo.checked);
            extra.dirty_checked = true;
            extra.indeterminate = false;
        }
        "radio" => {
            undo.previous_radio = {
                let document = cx.world.document.borrow();
                let is_checked = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_checked());
                std::iter::once(node).chain(forms::radio_group(&document, node)).find(is_checked)
            };
            forms::set_checked(cx, node, true);
        }
        _ => {}
    }
    Some(undo)
}

/// <https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-canceled-activation-behavior>
pub fn cancel(cx: &mut Cx, node: NodeId, undo: Undo) {
    match input_type(cx, node) {
        "checkbox" => {
            if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
                let extra = element.extra_mut();
                extra.checked = Some(undo.checked);
                extra.indeterminate = undo.indeterminate;
            }
        }
        "radio" => {
            let mut document = cx.world.document.borrow_mut();
            let previous = undo
                .previous_radio
                .filter(|id| *id == node || forms::radio_group(&document, node).contains(id));
            if let Some(previous) = previous {
                if let Some(element) = document.element_mut(previous) {
                    element.extra_mut().checked = Some(true);
                }
                spook_dom::forms::radio::enforce(&mut document, previous);
            } else if let Some(element) = document.element_mut(node) {
                element.extra_mut().checked = Some(false);
            }
        }
        _ => {}
    }
}

/// `clicked` is what was clicked, which the event may not tell anymore if that is
/// in a shadow tree.
pub fn run(cx: &mut Cx, node: NodeId, clicked: Option<NodeId>, event: Value, undo: Option<Undo>) {
    let disabled = cx.world.document.borrow().is_disabled(node);
    if disabled {
        return;
    }
    // The click was dispatched, but a checked radio was already selected.
    if undo.is_some_and(|undo| undo.previous_radio == Some(node)) && input_type(cx, node) == "radio" {
        return;
    }
    let is_user = cx.state_of::<events::Event>(event).is_some_and(|event| event.trusted.get());
    let outer = cx.world.input.is_by_user.replace(is_user);
    activate(cx, node, clicked, event, is_user);
    cx.world.input.is_by_user.set(outer);
}

fn activate(cx: &mut Cx, node: NodeId, clicked: Option<NodeId>, event: Value, is_user: bool) {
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
                    "image" => {
                        select_coordinate(cx, node, event);
                        submit(cx, node);
                    }
                    _ => submit(cx, node),
                }
                popover::activate(cx, node, clicked);
            }
            "file" => files::choose(cx, node),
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
                clicked.is_some_and(|t| cx.world.document.borrow().is_shadow_including_ancestor(control, t));
            if !is_inside && !cx.world.document.borrow().is_disabled(control) {
                let assisted =
                    is_user && cx.state_of::<events::Event>(event).is_some_and(|e| e.assistive_label.get());
                if assisted && super::assist::button_kind(&cx.world.document.borrow(), control).is_some() {
                    if !super::assist::focus_button(cx, control)
                        || forms::labeled(&cx.world.document.borrow(), node) != Some(control)
                    {
                        return;
                    }
                } else if let Some(field) = focus::delegate(cx, control) {
                    // Trusted non-pointer activations carry the synthetic pointer ID.
                    let keyboard = is_user
                        && cx
                            .state_of::<events::Event>(event)
                            .is_some_and(|e| e.field("pointerId").as_number() == Some(-1.0));
                    focus::set(cx, Some(field), keyboard);
                    // Focus listeners may have changed `for` or replaced the
                    // implicit control. Do not click either control in that case.
                    if forms::labeled(&cx.world.document.borrow(), node) != Some(control) {
                        return;
                    }
                }
                // It is as real as the click on the label.
                let source = if is_user { Source::User } else { Source::Script };
                synthetic_click(cx, control, Some(event), source);
            }
        }
        "audio" | "video" if is_user => controls::run(cx, node, controls::Act::Toggle),
        "summary" => {
            // Click handlers can move this summary or insert a new first one.
            let details = {
                let document = cx.world.document.borrow();
                if !focus::is_details_summary(&document, node) {
                    return;
                }
                document.parent(node)
            };
            if let Some(details) = details {
                toggle_details(cx, details);
            }
        }
        _ => {}
    }
}

/// Opens a `<details>` or closes it, as a click on its summary does.
pub fn toggle_details(cx: &mut Cx, details: NodeId) {
    if mutation::attr(cx, details, "open").is_some() {
        mutation::remove_attr(cx, details, "open");
    } else {
        mutation::set_attr(cx, details, "open", "");
    }
}

/// An `input` event for a change that was not typed.
pub fn fire_input(cx: &mut Cx, node: NodeId) {
    forms::show_feedback(&mut cx.world.document.borrow_mut(), node);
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
    // Scripts often click links that they never put into the page.
    // <https://html.spec.whatwg.org/multipage/links.html#cannot-navigate>
    let window = cx.world.window_for(node).filter(navigation::is_active);
    let can_navigate = html_name(cx, node) == "a" || super::is_shown(cx, node);
    if let Some(window) = window.filter(|_| can_navigate)
        && let Some(url) = href.and_then(|href| cx.world.resolve(node, &href))
    {
        let realm = window.realm;
        // By the letter of the standard an empty target selects this window.
        // Every other browser lets it inherit the base target, as WPT expects.
        let own = mutation::attr(cx, node, "target").filter(|target| !target.is_empty());
        let target = target_of(cx, node, own);
        let rel = mutation::attr(cx, node, "rel").unwrap_or_default().to_ascii_lowercase();
        let has = |word: &str| rel.split_ascii_whitespace().any(|w| w == word);
        let is_apart = has("noopener") || has("noreferrer");
        let policy =
            if has("noreferrer") { ReferrerPolicy::NoReferrer } else { navigable::referrer_policy(cx, node) };
        let has_opener = !is_apart && (has("opener") || !target.eq_ignore_ascii_case("_blank"));
        let download = mutation::attr(cx, node, "download");
        let reason = Cause { is_by_user: cx.world.input.is_by_user.get(), element: Some(node) };
        let pings = match html_name(cx, node).as_str() {
            "a" | "area" => mutation::attr(cx, node, "ping").unwrap_or_default(),
            _ => String::new(),
        };
        let pings: Vec<Url> =
            pings.split_ascii_whitespace().filter_map(|ping| cx.world.resolve(node, ping)).collect();
        cx.in_realm(realm, |cx| {
            pings.into_iter().for_each(|ping| tell(cx, ping, &url));
            if let Some(is_in_front) = beside
                && navigable::open_beside(cx, url.clone(), is_in_front, policy)
            {
                return;
            }
            if let Some(name) = &download {
                // What another site has is only a file if it says so.
                let is_own = matches!(url.scheme(), "blob" | "data") || url.origin() == cx.window().origin;
                if is_own {
                    let may = cx.window().sandbox.allows(Sandbox::DOWNLOADS);
                    let name = Some(name.clone()).filter(|name| !name.is_empty());
                    if may && navigation::may_download(cx, &url, name.as_deref(), reason) {
                        let info = cx.world.info(cx.window().document.get());
                        let mut request = Request::get(url, info.client());
                        request.referrer_policy = policy;
                        request.policies = Some(info.policies());
                        cx.world.embedder.download(request, name);
                    }
                    return;
                }
            }
            let finds_text = cx.window().user.is_active();
            if let Some((navigable, _)) = navigable::choose(cx, &target, has_opener, Some(&url)) {
                let trip = Trip { referrer_policy: policy, reason, finds_text, ..Trip::default() };
                navigable::navigate_with(cx, &navigable, url, trip);
            }
        });
    }
}

/// Tells a server that the user followed a link of this window:
/// <https://html.spec.whatwg.org/multipage/links.html#hyperlink-auditing>
fn tell(cx: &Cx, ping: Url, target: &Url) {
    if !matches!(ping.scheme(), "http" | "https") {
        return;
    }
    let info = cx.world.info(cx.window().document.get());
    let from = info.url.borrow().clone();
    let is_told = from.origin() == ping.origin() || from.scheme() != "https";
    let mut request = Request::get(ping, info.client());
    request.method = "POST".to_owned();
    request.body = Some(b"PING".to_vec());
    request.headers = vec![
        ("Content-Type".to_owned(), "text/ping".to_owned()),
        ("Ping-To".to_owned(), target.as_str().to_owned()),
    ];
    if is_told {
        request.headers.push(("Ping-From".to_owned(), from.into()));
    }
    request.credentials = Credentials::Include;
    request.referrer = None;
    request.initiator = "ping";
    request.keepalive = true;
    cx.request(request, Vec::new(), false, |_, _, _| {});
}

/// The name of the window that a link or form is for:
/// <https://html.spec.whatwg.org/multipage/semantics.html#get-an-element's-target>
pub fn target_of(cx: &Cx, node: NodeId, own: Option<String>) -> String {
    // An explicit empty formtarget selects the current window, even when
    // the document supplies a base target.
    let target = own.or_else(|| {
        let document = cx.world.document.borrow();
        let mut all = document.descendants(document.owner(node)).filter_map(|n| document.element(n));
        all.find(|e| e.is_html("base") && e.attr("target").is_some())
            .and_then(|e| e.attr("target").map(str::to_owned))
    });
    let target = target.unwrap_or_default();
    if target.contains('<') && target.contains(['\t', '\n', '\r']) {
        return "_blank".to_owned();
    }
    target
}

/// Keep a selected coordinate on the image button itself. Submission
/// listeners can construct a fresh FormData before the form is sent.
fn select_coordinate(cx: &mut Cx, node: NodeId, event: Value) {
    let Some(event) = cx.state_of::<events::Event>(event) else { return };
    let (Some(x), Some(y)) = (event.field("clientX").as_number(), event.field("clientY").as_number()) else {
        return;
    };
    if forms::owner(&cx.world.document.borrow(), node).is_none() || !super::is_shown(cx, node) {
        return;
    }
    let Some(source) = super::loads::image_source(cx, node) else { return };
    let view = cx.view_of(node);
    if !matches!(view.picture(&source), crate::embedder::Picture::Loaded(..)) {
        return;
    }
    let Some([x, y]) = view.image_coordinate(node, x, y) else { return };
    if let Ok(object) = cx.wrap(node) {
        cx.set_cached_in(object, "imageX", f64::from(x).into());
        cx.set_cached_in(object, "imageY", f64::from(y).into());
    }
}

pub(super) fn selected_coordinate(cx: &Cx, node: NodeId) -> [i32; 2] {
    let Some(object) = cx.world.wrapper(node) else { return [0; 2] };
    let Some(platform) = cx.world.platform(cx.vm, object.into()) else { return [0; 2] };
    let cache = platform.cache.borrow();
    ["imageX", "imageY"].map(|name| {
        cache.iter().find(|(key, _)| *key == name).and_then(|(_, v)| v.as_number()).unwrap_or(0.0) as i32
    })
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
        forms::reset(cx, form, forms::Reset::Activation);
    }
}
