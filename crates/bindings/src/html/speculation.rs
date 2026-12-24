//! Pages that the user may go to next, as a page says:
//! <https://html.spec.whatwg.org/multipage/speculative-loading.html>
//!
//! These are only ever loaded from the page's own origin, which learns nothing
//! that it could not find out with a script. Addresses of others, which would
//! learn that someone is here, are left alone. Pages are loaded ahead, but
//! nothing in them runs before the user goes there.

use super::policy;
use crate::dom::mutation;
use crate::embedder::{Destination, Mode, ReferrerPolicy, Request};
use crate::url_pattern::UrlPattern;
use crate::webidl::Cx;
use spook_css::{SelectorList, SelectorTree, parse_selector_list};
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Value};
use spook_net::Redirect;
use url::Url;

/// How many addresses one page may name for right now.
const MAX_AT_ONCE: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eagerness {
    /// At once, if the address is known.
    Immediate,
    /// When the mouse rests on a link.
    Hovered,
    /// When a link is pressed.
    Pressed,
}

pub struct Rule {
    targets: Targets,
    eagerness: Eagerness,
    referrer_policy: ReferrerPolicy,
}

enum Targets {
    These(Vec<Url>),
    Links(Condition),
}

enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
    Href(Vec<UrlPattern>),
    Selector(Vec<SelectorList>),
}

/// Takes in what a `<script type=speculationrules>` says.
pub fn add(cx: &mut Cx, node: NodeId, text: &str) {
    // Nobody goes anywhere from within a frame.
    if !cx.window().navigable.is_top() {
        return;
    }
    let parsed = cx.vm.builtin("JSON.parse").and_then(|parse| {
        let text = cx.vm.new_string(text);
        cx.vm.call(parse, Value::Undefined, &[text])
    });
    let Some(Value::Object(all)) = cx.check(parsed) else { return };
    let base = cx.world.base_url(node);
    let mut rules = Vec::new();
    // Pages that should be ready to show are at least loaded.
    for name in ["prefetch", "prerender"] {
        let read = list(cx, all, name).and_then(|list| {
            for rule in list {
                if let Value::Object(rule) = rule {
                    rules.extend(read_rule(cx, rule, &base)?);
                }
            }
            Ok(Value::Undefined)
        });
        cx.check(read);
    }
    let now = rules.iter().filter(|rule| rule.eagerness == Eagerness::Immediate).flat_map(|rule| {
        let urls = match &rule.targets {
            Targets::These(urls) => urls.as_slice(),
            Targets::Links(_) => &[],
        };
        urls.iter().map(|url| (url.clone(), rule.referrer_policy))
    });
    for (url, referrer_policy) in now.take(MAX_AT_ONCE).collect::<Vec<_>>() {
        if let Some(request) = request(cx, node, url, referrer_policy) {
            cx.view_of(node).prefetch(request);
        }
    }
    cx.window().speculation.borrow_mut().extend(rules);
}

/// Loads where a link leads, if a rule is for that. `is_pressed` tells whether
/// the user is about to go there, or only thinks about it.
pub fn consider(cx: &mut Cx, link: NodeId, is_pressed: bool) {
    let window = cx.window();
    if window.speculation.borrow().is_empty() {
        return;
    }
    let attr = |name: &str| mutation::attr(cx, link, name);
    let opens_other = attr("target").is_some_and(|target| !matches!(target.as_str(), "" | "_self"));
    if opens_other || attr("download").is_some() {
        return;
    }
    let Some(url) = attr("href").and_then(|href| cx.world.resolve(link, &href)) else { return };
    let policy = window.speculation.borrow().iter().find_map(|rule| {
        let is_time = is_pressed || rule.eagerness != Eagerness::Pressed;
        let is_meant = || match &rule.targets {
            Targets::These(urls) => urls.contains(&url),
            Targets::Links(condition) => condition.holds(cx, link, &url),
        };
        (is_time && is_meant()).then_some(rule.referrer_policy)
    });
    if let Some(policy) = policy
        && let Some(request) = request(cx, link, url, policy)
    {
        cx.view_of(link).prefetch(request);
    }
}

/// The same request that going there would send.
fn request(cx: &mut Cx, node: NodeId, url: Url, referrer_policy: ReferrerPolicy) -> Option<Request> {
    let info = cx.world.info(node);
    let own = info.url.borrow().clone();
    let is_here = url[..url::Position::AfterQuery] == own[..url::Position::AfterQuery];
    if !matches!(url.scheme(), "http" | "https") || url.origin() != own.origin() || is_here {
        return None;
    }
    let policies = info.policies();
    Some(Request {
        mode: Mode::Navigate,
        destination: Destination::Document,
        headers: vec![("Sec-Purpose".to_owned(), "prefetch".to_owned())],
        // Who knows where that leads.
        redirect: Redirect::Error,
        referrer_policy,
        cause: policy::cause(cx, None),
        policies: Some(policies),
        ..Request::get(url, info.client())
    })
}

fn list(cx: &mut Cx, object: ObjectId, name: &str) -> JsResult<Vec<Value>> {
    let Some(Value::Object(list)) = cx.member(Some(object), name)? else { return Ok(Vec::new()) };
    let keys = cx.vm.own_keys(list)?;
    let mut items = Vec::new();
    for key in keys {
        if cx.vm.key_name(key).to_string() != "length" {
            items.push(cx.vm.get(list, key)?);
        }
    }
    Ok(items)
}

/// One text, or a list of them. None if there is anything else.
fn texts(cx: &mut Cx, object: ObjectId, name: &str) -> JsResult<Option<Vec<String>>> {
    let values = match cx.member(Some(object), name)? {
        Some(value @ Value::String(_)) => vec![value],
        _ => list(cx, object, name)?,
    };
    let mut texts = Vec::new();
    for value in values {
        let Value::String(_) = value else { return Ok(None) };
        texts.push(cx.text(value)?);
    }
    Ok(Some(texts))
}

/// Rules with anything unknown do not count, as it could be what limits them.
fn read_rule(cx: &mut Cx, rule: ObjectId, base: &Url) -> JsResult<Option<Rule>> {
    const KNOWN: [&str; 9] = [
        "source",
        "urls",
        "where",
        "eagerness",
        "referrer_policy",
        "relative_to",
        "expects_no_vary_search",
        "target_hint",
        "tag",
    ];
    for key in cx.vm.own_keys(rule)? {
        if !KNOWN.contains(&cx.vm.key_name(key).to_string().as_str()) {
            return Ok(None);
        }
    }
    let mut text = |name: &str| -> JsResult<Option<String>> {
        cx.member(Some(rule), name)?.map(|value| cx.text(value)).transpose()
    };
    let eagerness = text("eagerness")?;
    let referrer_policy = text("referrer_policy")?;
    // Both are the same for rules inside of the document.
    if !matches!(text("relative_to")?.as_deref(), None | Some("ruleset" | "document")) {
        return Ok(None);
    }
    let targets = if let Some(Value::Object(condition)) = cx.member(Some(rule), "where")? {
        let Some(condition) = read_condition(cx, condition, base, 0)? else { return Ok(None) };
        Targets::Links(condition)
    } else {
        let Some(urls) = texts(cx, rule, "urls")? else { return Ok(None) };
        Targets::These(urls.iter().filter_map(|url| base.join(url).ok()).collect())
    };
    let eagerness = match (eagerness.as_deref(), &targets) {
        (None, Targets::These(_)) | (Some("immediate"), _) => Eagerness::Immediate,
        (Some("eager" | "moderate"), _) => Eagerness::Hovered,
        (None, Targets::Links(_)) | (Some("conservative"), _) => Eagerness::Pressed,
        _ => return Ok(None),
    };
    let referrer_policy = match referrer_policy.as_deref() {
        None | Some("") => ReferrerPolicy::Unset,
        Some(name) => match ReferrerPolicy::from_name(name) {
            Some(policy) => policy,
            None => return Ok(None),
        },
    };
    Ok(Some(Rule { targets, eagerness, referrer_policy }))
}

/// None if this is not understood, as then nobody knows what to leave out.
fn read_condition(cx: &mut Cx, object: ObjectId, base: &Url, depth: usize) -> JsResult<Option<Condition>> {
    let keys = cx.vm.own_keys(object)?;
    let [key] = keys[..] else { return Ok(None) };
    if depth > 20 {
        return Ok(None);
    }
    let name = cx.vm.key_name(key).to_string();
    Ok(match name.as_str() {
        "and" | "or" => {
            let mut inner = Vec::new();
            for value in list(cx, object, &name)? {
                let Value::Object(value) = value else { return Ok(None) };
                let Some(condition) = read_condition(cx, value, base, depth + 1)? else { return Ok(None) };
                inner.push(condition);
            }
            Some(if name == "and" { Condition::All(inner) } else { Condition::Any(inner) })
        }
        "not" => {
            let Value::Object(inner) = cx.vm.get(object, key)? else { return Ok(None) };
            read_condition(cx, inner, base, depth + 1)?.map(|inner| Condition::Not(inner.into()))
        }
        "href_matches" => {
            let texts = texts(cx, object, &name)?.unwrap_or_default();
            let all = texts.iter().map(|text| UrlPattern::parse(text, Some(base.as_str()), false).ok());
            all.collect::<Option<Vec<_>>>().filter(|all| !all.is_empty()).map(Condition::Href)
        }
        "selector_matches" => {
            let texts = texts(cx, object, &name)?.unwrap_or_default();
            let all = texts.iter().map(|text| parse_selector_list(text)).collect::<Option<Vec<_>>>();
            all.filter(|all| !all.is_empty()).map(Condition::Selector)
        }
        _ => None,
    })
}

impl Condition {
    fn holds(&self, cx: &Cx, link: NodeId, url: &Url) -> bool {
        match self {
            Self::All(inner) => inner.iter().all(|condition| condition.holds(cx, link, url)),
            Self::Any(inner) => inner.iter().any(|condition| condition.holds(cx, link, url)),
            Self::Not(inner) => !inner.holds(cx, link, url),
            Self::Href(patterns) => patterns.iter().any(|pattern| pattern.matches(url, &mut 64)),
            Self::Selector(lists) => {
                let document = cx.world.document.borrow();
                let tree = SelectorTree::new(&document);
                lists.iter().any(|list| list.matches(&tree, link))
            }
        }
    }
}
