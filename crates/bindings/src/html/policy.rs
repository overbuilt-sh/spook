//! Holds documents to the policies they come with, and tells them what those
//! did not allow: <https://w3c.github.io/webappsec-csp/#report-violation>

use super::reporting::{self, Entries};
use super::trusted_types::{self, Kind};
use crate::dom::{document, events, mutation};
use crate::embedder::{Policies, ReferrerPolicy, Request};
use crate::webidl::{Cx, world_of};
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, Element, NodeId};
use spook_js::{CodeFrom, JsResult, Value, Vm};
use spook_net::policies::{Cause, Entry, Inline, Violation, reported};
use std::rc::Rc;
use url::Url;

/// Who is about to do something: an element, or the script that runs.
pub fn cause(cx: &Cx, node: Option<NodeId>) -> Cause {
    let element = node.map(NodeId::to_bits);
    let (file, line, column) = cx.vm.position().unwrap_or_default();
    Cause { element, file, line, column }
}

/// Decides whether a script may make code of text:
/// <https://w3c.github.io/webappsec-csp/#can-compile-strings>
pub fn guard_code(vm: &mut Vm, arguments: &mut [Value], from: CodeFrom) -> JsResult<()> {
    let Some(world) = world_of(vm) else { return Ok(()) };
    let mut cx = Cx::new(vm, &world);
    let is_trusted = arguments.last().is_some_and(|body| trusted_types::script(&cx, *body).is_some())
        && arguments.iter().all(|argument| trusted_types::script(&cx, *argument).is_some());
    for argument in arguments.iter_mut() {
        if let Some(text) = trusted_types::script(&cx, *argument) {
            *argument = cx.vm.new_string(&text);
            cx.hold(&[*argument]);
        }
    }
    if !world.info(cx.window().document.get()).policies().has_csp() {
        return Ok(());
    }
    let text = match from {
        CodeFrom::Eval => match arguments.first() {
            Some(text @ Value::String(_)) => cx.text(*text)?,
            _ => return Ok(()),
        },
        CodeFrom::Function(start) => {
            let mut parts = Vec::new();
            for argument in arguments.iter_mut() {
                let text = cx.vm.to_js_string(*argument)?;
                *argument = cx.vm.new_js_string(text);
                cx.hold(&[*argument]);
                parts.push(cx.text(*argument)?);
            }
            let body = parts.pop().unwrap_or_default();
            format!("{start} anonymous({}\n) {{\n{body}\n}}", parts.join(","))
        }
    };
    let sink = if from == CodeFrom::Eval { "eval" } else { "Function" };
    let is_same = is_trusted
        || trusted_types::check(&mut cx, None, Kind::Script, text.clone().into(), sink)
            .is_ok_and(|checked| checked == text);
    if is_same && allows_eval(&cx, &text) {
        Ok(())
    } else {
        cx.vm.throw_eval("The policy of this page does not allow to make code of text")
    }
}

pub fn allows_eval(cx: &Cx, text: &str) -> bool {
    let policies = cx.world.info(cx.window().document.get()).policies();
    !policies.has_csp() || policies.allows_eval(text, &cause(cx, None))
}

/// <https://webassembly.github.io/spec/web-api/#integration-with-content-security-policy>
pub fn allows_wasm(cx: &Cx) -> bool {
    let policies = cx.world.info(cx.window().document.get()).policies();
    !policies.has_csp() || policies.allows_wasm(&cause(cx, None))
}

/// Whether a script may have calls with other pages.
pub fn allows_webrtc(cx: &Cx) -> bool {
    let policies = cx.policies();
    !policies.has_csp() || policies.allows_webrtc(&cause(cx, None))
}

/// Fills a request with what an element says about it.
pub fn describe(cx: &Cx, node: NodeId, request: &mut Request) {
    request.cause = cause(cx, None);
    let document = cx.world.document.borrow();
    let Some(element) = document.element(node) else { return };
    let policy = element.attr("referrerpolicy").and_then(ReferrerPolicy::from_name);
    request.referrer_policy = policy.unwrap_or_default();
    if matches!(element.name.as_str(), "script" | "link") {
        nonce_of(element).clone_into(&mut request.nonce);
        element.attr("integrity").unwrap_or("").clone_into(&mut request.integrity);
    }
}

/// Takes in the policy that a `<meta>` names, if it does.
pub fn read_meta(document: &Document, node: NodeId, url: &Url, policies: &Policies) {
    let Some(element) = document.element(node).filter(|element| element.is_html("meta")) else { return };
    let Some(content) = element.attr("content") else { return };
    let is = |name: &str, value: &str| element.attr(name).is_some_and(|v| v.eq_ignore_ascii_case(value));
    let in_head = document
        .parent(node)
        .and_then(|parent| document.element(parent))
        .is_some_and(|parent| parent.is_html("head"));
    if is("http-equiv", "content-security-policy") && in_head {
        policies.add_meta(content, url);
    }
    if is("name", "referrer")
        && let Some(policy) = ReferrerPolicy::from_meta(content)
    {
        policies.set_referrer(policy);
    }
}

fn meta(cx: &Cx, node: NodeId) {
    let info = cx.world.info(node);
    read_meta(&cx.world.document.borrow(), node, &info.client(), &info.policies());
    let mut document = cx.world.document.borrow_mut();
    document.read_language(node);
    document.read_scheme(node);
}

/// Looks at elements that the parser added.
pub fn find_new(cx: &mut Cx, document: NodeId, new: &[NodeId]) {
    let Some(window) = cx.world.window_for(document) else { return };
    let policies = cx.world.info(document).policies();
    let world = cx.world.clone();
    let find = |matters: &dyn Fn(&spook_dom::Element) -> bool| -> Vec<NodeId> {
        let tree = world.document.borrow();
        let mut examined = window.scripts.examined.borrow_mut();
        let found = new.iter().copied().filter(|n| tree.element(*n).is_some_and(matters));
        found.filter(|n| examined.insert(*n)).collect()
    };
    let matters = |e: &Element| e.is_html("meta") || e.is_html("base") || e.attr("autofocus").is_some();
    for node in find(&matters) {
        super::autofocus::connected(cx, node);
        match super::html_name(cx, node).as_str() {
            "meta" => {
                meta(cx, node);
                super::refresh::meta(cx, node);
            }
            "base" => base_changed(cx, node),
            _ => {}
        }
    }
    if !policies.has_csp() {
        return;
    }
    let nodes = find(&|e| {
        let matters = |name: &str| name.starts_with("on") || matches!(name, "style" | "nonce");
        e.attributes.iter().any(|a| matters(&a.name))
    });
    for node in nodes {
        check_attributes(cx, node);
        hide_nonce(cx, node);
    }
    // These get the attributes of later tags like them.
    let outer = {
        let tree = cx.world.document.borrow();
        [document::root_element(&tree, document), document::body(&tree, document)]
    };
    outer.into_iter().flatten().for_each(|node| hide_nonce(cx, node));
}

/// Looks at the code and style in the attributes of an element that markup
/// made.
pub fn check_attributes(cx: &mut Cx, node: NodeId) {
    let policies = cx.world.info(node).policies();
    if !policies.has_csp() {
        return;
    }
    let attributes = cx.world.document.borrow().element(node).map(|e| e.attributes.clone());
    for attribute in attributes.unwrap_or_default() {
        match attribute.name.as_str() {
            "style" => check_style(cx, node, &attribute.value),
            name if name.strip_prefix("on").is_some_and(super::handlers::is_handler) => {
                let cause = cause(cx, Some(node));
                policies.allows_inline(Inline::ScriptAttribute, "", &attribute.value, &cause);
            }
            _ => {}
        }
    }
}

/// Asks about an `<object>` or `<embed>` that says what kind of thing it
/// shows, but not where that is. There is nothing to show either way.
pub fn check_object(cx: &Cx, node: NodeId) {
    let info = cx.world.info(node);
    let policies = info.policies();
    if policies.has_csp() {
        policies.allows_object(&info.client(), &cause(cx, Some(node)));
    }
}

/// Whether the text of a handler may run, without telling anyone.
pub fn allows_handler(cx: &Cx, node: NodeId, text: &str) -> bool {
    cx.world.info(node).policies().would_allow_inline(Inline::ScriptAttribute, "", text)
}

/// Asks about something in the document that is about to run or apply.
pub fn allows_inline(cx: &Cx, node: NodeId, kind: Inline, text: &str) -> bool {
    let nonce = {
        let document = cx.world.document.borrow();
        document.element(node).map(|e| nonce_of(e).to_owned())
    };
    let policies = cx.world.info(node).policies();
    !policies.has_csp() || {
        let mut cause = cause(cx, Some(node));
        let start = match kind {
            Inline::Script => Some(cx.window().scripts.parsed_at.get()),
            // Those that scripts made come from the script.
            Inline::Style => {
                let document = cx.world.document.borrow();
                let extra = document.element(node).and_then(|element| element.extra.as_ref());
                extra.filter(|extra| extra.parser_inserted).map(|extra| extra.text_start)
            }
            _ => None,
        };
        if let Some((lines, before)) = start.filter(|_| cause.line == 0) {
            let file = cx.world.info(node).client().to_string();
            cause = Cause { file, line: lines + 1, column: before + 1, ..cause };
        }
        policies.allows_inline(kind, &nonce.unwrap_or_default(), text, &cause)
    }
}

/// The nonce of an element, if it counts. It does not on elements that look as if somebody put them around
/// another one's: <https://w3c.github.io/webappsec-csp/#is-element-nonceable>
pub fn nonce_of(element: &spook_dom::Element) -> &str {
    let is_suspicious = |text: &str| {
        let text = text.to_ascii_lowercase();
        ["<script", "<style", "<link"].iter().any(|start| text.contains(start))
    };
    let is_nonceable = element.name != "script"
        || !element.extra.as_ref().is_some_and(|extra| extra.had_duplicates)
            && !element.attributes.iter().any(|a| is_suspicious(&a.name) || is_suspicious(&a.value));
    if is_nonceable { element.nonce() } else { "" }
}

/// A style parsed in another document (including inert template contents)
/// has not been checked against the receiving document's policy.
pub fn adopted_style(cx: &mut Cx, node: NodeId) {
    let needs_check = cx.world.document.borrow().element(node).is_some_and(|element| {
        element.attr("style").is_some()
            && (element.extra.as_ref().is_some_and(|extra| extra.has_blocked_style)
                || cx.world.info(node).policies().has_csp())
    });
    if needs_check && let Some(text) = mutation::attr(cx, node, "style") {
        check_style(cx, node, &text);
    }
}

fn check_style(cx: &mut Cx, node: NodeId, text: &str) {
    let is_blocked = !allows_inline(cx, node, Inline::StyleAttribute, text);
    let mut document = cx.world.document.borrow_mut();
    let was_blocked = document
        .element(node)
        .and_then(|element| element.extra.as_ref())
        .is_some_and(|extra| extra.has_blocked_style);
    if is_blocked != was_blocked
        && let Some(element) = document.element_mut(node)
    {
        element.extra_mut().has_blocked_style = is_blocked;
    }
}

/// Keeps the nonce from style sheets and others that can only read attributes:
/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#nonce-attributes>
fn hide_nonce(cx: &mut Cx, node: NodeId) {
    if !cx.world.info(node).policies().has_header_csp() {
        return;
    }
    let nonce = mutation::attr(cx, node, "nonce").filter(|nonce| !nonce.is_empty());
    if let Some(nonce) = nonce {
        mutation::set_attr(cx, node, "nonce", "");
        if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
            element.extra_mut().nonce = Some(nonce);
        }
    }
}

/// An element was put into a document by a script.
pub fn connected(cx: &mut Cx, node: NodeId) {
    match super::html_name(cx, node).as_str() {
        "meta" => {
            meta(cx, node);
            super::refresh::meta(cx, node);
        }
        "base" => base_changed(cx, node),
        _ => {}
    }
    hide_nonce(cx, node);
}

fn base_changed(cx: &Cx, node: NodeId) {
    let info = cx.world.info(node);
    let base = mutation::attr(cx, node, "href")
        .and_then(|href| cx.world.resolve_against(node, &info.fallback_base(), &href));
    if let Some(base) = base.filter(|url| !matches!(url.scheme(), "data" | "javascript")) {
        info.policies().allows_base(&base);
    }
    super::loads::base_changed(cx, node);
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str, new: Option<&str>) {
    match name {
        "content" | "name" | "http-equiv" if super::is_shown(cx, node) => meta(cx, node),
        "href" if super::html_name(cx, node) == "base" && super::is_shown(cx, node) => base_changed(cx, node),
        "nonce" => {
            let mut document = cx.world.document.borrow_mut();
            if document.element(node).is_some_and(|e| e.extra.as_ref().is_some_and(|x| x.nonce.is_some()))
                && let Some(element) = document.element_mut(node)
            {
                element.extra_mut().nonce = None;
            }
        }
        // Scripts may still change single properties.
        "style" if !cx.world.is_styling.get() => check_style(cx, node, new.unwrap_or("")),
        "style" => {
            if let Some(extra) =
                cx.world.document.borrow_mut().element_mut(node).and_then(|e| e.extra.as_deref_mut())
            {
                extra.has_blocked_style = false;
            }
        }
        _ => {}
    }
}

/// Queues what the policies of all windows did not allow since the last time.
pub fn collect(world: &Rc<World>) {
    // Those of a worklet are the ones of its page, which has to hear of them.
    if world.worklet().is_some() {
        return;
    }
    for window in world.open_windows() {
        let info = world.info(window.document.get());
        for (at, violation) in info.policies().timed_violations() {
            let target = window.clone();
            world.queue_since(at, &window, move |cx, _| tell(cx, &target, &violation));
        }
        for report in info.policies().reports() {
            let info = info.clone();
            world.queue_for(Some(&window), Vec::new(), move |cx, _| {
                reporting::publish(cx, &info, report);
            });
        }
    }
}

fn tell(cx: &mut Cx, window: &Rc<Window>, violation: &Violation) {
    let document = window.document.get();
    let entries = describe_violation(cx, window, violation);
    let values: Vec<(&'static str, Value)> = {
        let names = [
            ("documentURI", "documentURL"),
            ("referrer", "referrer"),
            ("blockedURI", "blockedURL"),
            ("violatedDirective", "effectiveDirective"),
            ("effectiveDirective", "effectiveDirective"),
            ("originalPolicy", "originalPolicy"),
            ("sourceFile", "sourceFile"),
            ("sample", "sample"),
            ("disposition", "disposition"),
            ("statusCode", "statusCode"),
            ("lineNumber", "lineNumber"),
            ("columnNumber", "columnNumber"),
        ];
        let find = |key: &str| entries.iter().find(|(name, _)| *name == key).map(|(_, entry)| entry);
        names
            .iter()
            .map(|(name, key)| {
                let value = match find(key) {
                    Some(Entry::Text(text)) => cx.vm.new_string(text),
                    Some(Entry::Number(number)) => (*number).into(),
                    _ if key.ends_with("Number") => 0.0.into(),
                    _ => cx.vm.new_string(""),
                };
                (*name, value)
            })
            .collect()
    };
    let element = violation.cause.element.map(NodeId::from_bits).filter(|node| {
        let tree = cx.world.document.borrow();
        tree.contains(*node) && tree.shadow_including_root(*node) == document
    });
    let target =
        if cx.world.is_worker() { Ok(window.this.into()) } else { cx.wrap(element.unwrap_or(document)) };
    let event = events::create(
        cx,
        "SecurityPolicyViolationEvent",
        "securitypolicyviolation",
        [true, false, true],
        &values,
    );
    if let Ok(target) = target {
        events::dispatch(cx, target, event);
    }
    let info = cx.world.info(document);
    let client = info.client();
    send(cx, &info.policies(), &client, Some(&client), violation, entries);
}

fn describe_violation(cx: &Cx, window: &Window, violation: &Violation) -> Entries {
    let info = cx.world.info(window.document.get());
    let referrer = info.referrer.borrow().clone();
    entries(&info.client(), &referrer, info.policies().status(), violation)
}

fn entries(url: &Url, referrer: &str, status: u16, violation: &Violation) -> Entries {
    let text = |text: &str| Entry::Text(text.to_owned());
    let cause = &violation.cause;
    let file = Url::parse(&cause.file).ok().map(|mut file| {
        if !matches!(file.scheme(), "http" | "https" | "ws" | "wss") {
            return file.scheme().to_owned();
        }
        file.set_query(None);
        spook_net::policies::without_secrets(&file)
    });
    let number = |number: u32| if file.is_some() { Entry::Number(number.into()) } else { Entry::Nothing };
    let entries = [
        ("documentURL", Entry::Text(reported(url))),
        ("referrer", Entry::Text(Url::parse(referrer).map(|url| reported(&url)).unwrap_or_default())),
        ("blockedURL", text(&violation.blocked)),
        ("effectiveDirective", text(&violation.directive)),
        ("originalPolicy", text(&violation.policy)),
        ("sourceFile", file.clone().map_or(Entry::Nothing, Entry::Text)),
        ("sample", text(&violation.sample)),
        ("disposition", text(if violation.reports_only { "report" } else { "enforce" })),
        ("statusCode", Entry::Number(status.into())),
        ("lineNumber", number(cause.line)),
        ("columnNumber", number(cause.column)),
    ];
    entries.map(|(name, entry)| (name.into(), entry)).into()
}

/// Reports for a document that is not shown because of its own policy.
/// What is around it does not get to know more than that, and neither does the
/// server know what happened.
pub fn report_unshown(cx: &mut Cx, policies: &Policies, url: &Url) {
    for violation in policies.violations() {
        let entries = entries(url, "", 0, &violation);
        send(cx, policies, url, None, &violation, entries);
    }
}

/// Sends a violation to where its policy says. `client` is the document that
/// may know of it.
fn send(
    cx: &mut Cx,
    policies: &Policies,
    url: &Url,
    client: Option<&Url>,
    violation: &Violation,
    entries: Entries,
) {
    let is_new = client.is_none()
        || cx.window().reports.is_new(format!("{}{:?}", reporting::to_json(&entries), violation.report_uris));
    if is_new && violation.report_to.is_none() {
        let names = [
            ("document-uri", "documentURL"),
            ("referrer", "referrer"),
            ("violated-directive", "effectiveDirective"),
            ("effective-directive", "effectiveDirective"),
            ("original-policy", "originalPolicy"),
            ("disposition", "disposition"),
            ("blocked-uri", "blockedURL"),
            ("status-code", "statusCode"),
            ("script-sample", "sample"),
            ("source-file", "sourceFile"),
            ("line-number", "lineNumber"),
            ("column-number", "columnNumber"),
        ];
        let old: Entries = names
            .iter()
            .filter_map(|(name, key)| {
                Some(((*name).into(), entries.iter().find(|(known, _)| *known == *key)?.1.clone()))
            })
            .filter(|(_, entry)| *entry != Entry::Nothing)
            .collect();
        let body = format!("{{\"csp-report\":{}}}", reporting::to_json(&old));
        for address in &violation.report_uris {
            if let Ok(target) = url.join(address) {
                reporting::post(cx, target, url, client, "application/csp-report", body.clone());
            }
        }
    }
    let endpoint = violation.report_to.as_deref().filter(|_| is_new);
    let subject = reporting::Subject { policies, url, client: url, referrer: client };
    reporting::send(cx, subject, "csp-violation", endpoint, &entries);
    if client.is_some() {
        reporting::tell(cx, url, "csp-violation", entries);
    }
}
