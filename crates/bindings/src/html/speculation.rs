//! Pages that the user may go to next, as a page says:
//! <https://html.spec.whatwg.org/multipage/speculative-loading.html>
//!
//! These are only ever loaded from the page's own origin, which learns nothing
//! that it could not find out with a script. Addresses of others, which would
//! learn that someone is here, are left alone. Pages are loaded ahead, but
//! nothing in them runs before the user goes there.

use super::{navigable, policy};
use crate::dom::mutation;
use crate::embedder::{Credentials, Destination, Mode, Priority, ReferrerPolicy, Request, Response};
use crate::streams::queue_microtask;
use crate::url_pattern::UrlPattern;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_css::{Display, SelectorList, SelectorTree, parse_selector_list};
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, Value};
use spook_net::Redirect;
use spook_net::policies::fields;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use url::{Position, Url};

/// How many sets of rules a header can name.
const MAX_SETS: usize = 10;
/// How many addresses one page may have loaded without waiting for the user.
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

struct Rule {
    targets: Targets,
    eagerness: Eagerness,
    referrer_policy: ReferrerPolicy,
    tags: Tags,
}

/// What servers hear of who asks. The one without a name comes first.
type Tags = BTreeSet<Option<String>>;

/// A document that rules ask for.
struct Candidate {
    /// Who leads there.
    node: NodeId,
    url: Url,
    referrer_policy: ReferrerPolicy,
    tags: Tags,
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

/// The rules of one document.
#[derive(Default)]
pub struct Speculation {
    sets: RefCell<Vec<RuleSet>>,
    /// Whether they will be looked at soon.
    is_planned: Cell<bool>,
    /// Whether what changes in the document can make rules ask for more.
    is_watching: Cell<bool>,
    /// What the document was like when that was looked at.
    seen: RefCell<Option<(u64, Url)>>,
    /// What rules asked for without waiting for the user.
    asked: RefCell<Vec<Url>>,
}

struct RuleSet {
    /// The `<script>` that they are in, unless a header named them.
    script: Option<NodeId>,
    text: String,
    bases: Bases,
    rules: Vec<Rule>,
}

/// What addresses in rules can be relative to.
struct Bases {
    set: Url,
    document: Url,
}

impl Bases {
    /// None if it is relative to something else.
    fn choose(&self, relative_to: Option<&str>) -> Option<&Url> {
        match relative_to {
            None | Some("ruleset") => Some(&self.set),
            Some("document") => Some(&self.document),
            Some(_) => None,
        }
    }
}

impl Speculation {
    /// Whether links may have come that rules ask for at once.
    pub fn wants_look(&self, world: &World, document: NodeId) -> bool {
        self.is_watching.get() && *self.seen.borrow() != Some(state(world, document))
    }
}

fn state(world: &World, document: NodeId) -> (u64, Url) {
    (world.document.borrow().version(), world.info(document).url.borrow().clone())
}

/// Takes in what a `<script type=speculationrules>` says.
pub fn add(cx: &mut Cx, script: NodeId, text: &str) {
    // Nobody goes anywhere from within a frame.
    if !cx.window().navigable.is_top() {
        return;
    }
    let base = cx.world.base_url(script);
    let bases = Bases { set: base.clone(), document: base };
    match read(cx, text, &bases) {
        Ok(rules) => {
            let set = RuleSet { script: Some(script), text: text.to_owned(), bases, rules };
            cx.window().speculation.sets.borrow_mut().push(set);
            plan(cx);
        }
        Err(error) => _ = cx.check(Err(error)),
    }
}

/// Loads the rules that a header names:
/// <https://html.spec.whatwg.org/multipage/speculative-loading.html#the-speculation-rules-header>
pub fn fetch(cx: &mut Cx, window: &Rc<Window>, list: &str) {
    if !window.navigable.is_top() {
        return;
    }
    let document = window.document.get();
    let client = cx.world.info(document).client();
    let base = cx.world.base_url(document);
    let named = fields::list(list).unwrap_or_default();
    let urls = named.iter().filter_map(|field| base.join(field.item.string()?).ok());
    for url in urls.filter(|url| matches!(url.scheme(), "http" | "https")).take(MAX_SETS) {
        let request = Request {
            mode: Mode::Cors,
            credentials: Credentials::SameOrigin,
            destination: Destination::SpeculationRules,
            priority: Priority::Low,
            ..Request::get(url, client.clone())
        };
        cx.world.request_for(Some(window), request, Vec::new(), false, move |cx, _, result| {
            let is_meant = |response: &Response| {
                response.is_ok() && response.mime_type() == "application/speculationrules+json"
            };
            let Some(response) = result.ok().filter(is_meant) else { return };
            let text = String::from_utf8_lossy(&response.body);
            let text = text.trim_start_matches('\u{feff}').to_owned();
            let bases = Bases { set: response.url, document: cx.world.base_url(document) };
            // Nobody hears if it is wrong.
            if let Ok(rules) = read(cx, &text, &bases) {
                let set = RuleSet { script: None, text, bases, rules };
                cx.window().speculation.sets.borrow_mut().push(set);
                plan(cx);
            }
        });
    }
}

/// A `<script>` left the document, and its rules with it.
pub fn removed(cx: &mut Cx, script: NodeId) {
    let Some(window) = cx.world.window_for(script) else { return };
    let mut sets = window.speculation.sets.borrow_mut();
    let count = sets.len();
    sets.retain(|set| set.script != Some(script));
    if sets.len() != count
        && let Some(element) = cx.world.document.borrow_mut().element_mut(script)
    {
        // They count again if it comes back.
        element.extra_mut().already_started = false;
    }
}

/// Looks at all rules once the script that changed them is done:
/// <https://html.spec.whatwg.org/multipage/speculative-loading.html#consider-speculative-loads>
fn plan(cx: &mut Cx) {
    if !cx.window().speculation.is_planned.replace(true) {
        queue_microtask(cx, Vec::new(), |cx, _| look(cx));
    }
}

/// Loads what rules ask for without waiting for the user.
pub fn look(cx: &mut Cx) {
    let window = cx.window();
    let (speculation, document) = (&window.speculation, window.document.get());
    speculation.is_planned.set(false);
    follow_base(cx);
    let mut found: Vec<Candidate> = Vec::new();
    let may_count = |url: &Url, found: &[Candidate]| {
        let asked = speculation.asked.borrow();
        let has_room = || asked.len() + found.len() < MAX_AT_ONCE;
        !asked.iter().any(|other| is_same(other, url))
            && (has_room() || found.iter().any(|other| is_same(&other.url, url)))
    };
    // Several rules for the same document make one request, as the first wants it.
    let add = |new: Candidate, found: &mut Vec<Candidate>| match found
        .iter_mut()
        .find(|other| is_same(&other.url, &new.url))
    {
        Some(known) => known.tags.extend(new.tags),
        None => found.push(new),
    };
    let mut links = None;
    let mut is_watching = false;
    for rule in speculation.sets.borrow().iter().flat_map(|set| &set.rules) {
        if rule.eagerness != Eagerness::Immediate {
            continue;
        }
        match &rule.targets {
            Targets::These(urls) => {
                for url in urls {
                    if may_count(url, &found) && may_ask(cx, document, url) {
                        add(rule.candidate(document, url, rule.referrer_policy), &mut found);
                    }
                }
            }
            Targets::Links(condition) => {
                is_watching = true;
                let links: &Vec<_> = links.get_or_insert_with(|| all_links(cx, document));
                for (link, url) in links {
                    if may_count(url, &found)
                        && may_ask(cx, document, url)
                        && condition.holds(cx, *link, url)
                        && is_rendered(cx, *link)
                    {
                        add(rule.candidate(*link, url, policy_of(cx, rule, *link)), &mut found);
                    }
                }
            }
        }
    }
    speculation.asked.borrow_mut().extend(found.iter().map(|candidate| candidate.url.clone()));
    // Without room for more, nothing that comes makes a difference.
    speculation.is_watching.set(is_watching && speculation.asked.borrow().len() < MAX_AT_ONCE);
    *speculation.seen.borrow_mut() = Some(state(&cx.world, document));
    for candidate in found {
        ask(cx, candidate);
    }
}

/// Reads rules again whose addresses now mean others.
fn follow_base(cx: &mut Cx) {
    let window = cx.window();
    let mut sets = window.speculation.sets.take();
    let base = cx.world.base_url(window.document.get());
    for set in sets.iter_mut().filter(|set| set.bases.document != base) {
        set.bases.document = base.clone();
        if set.script.is_some() {
            set.bases.set = base.clone();
        }
        set.rules = read(cx, &set.text, &set.bases).unwrap_or_default();
    }
    *window.speculation.sets.borrow_mut() = sets;
}

/// Loads where a link leads, if a rule is for that. `is_pressed` tells whether
/// the user is about to go there, or only thinks about it.
pub fn consider(cx: &mut Cx, link: NodeId, is_pressed: bool) {
    let window = cx.window();
    if window.speculation.sets.borrow().is_empty() {
        return;
    }
    follow_base(cx);
    let Some(url) = target_of(cx, link) else { return };
    let mut found: Option<Candidate> = None;
    for rule in window.speculation.sets.borrow().iter().flat_map(|set| &set.rules) {
        let is_time = is_pressed || rule.eagerness != Eagerness::Pressed;
        let is_meant = || match &rule.targets {
            Targets::These(urls) => urls.iter().any(|own| is_same(own, &url)),
            Targets::Links(condition) => condition.holds(cx, link, &url),
        };
        if is_time && is_meant() {
            match &mut found {
                Some(known) => known.tags.extend(rule.tags.iter().cloned()),
                None => found = Some(rule.candidate(link, &url, policy_of(cx, rule, link))),
            }
        }
    }
    if let Some(found) = found
        && may_ask(cx, link, &url)
    {
        ask(cx, found);
    }
}

impl Rule {
    fn candidate(&self, node: NodeId, url: &Url, referrer_policy: ReferrerPolicy) -> Candidate {
        Candidate { node, url: url.clone(), referrer_policy, tags: self.tags.clone() }
    }
}

fn policy_of(cx: &Cx, rule: &Rule, link: NodeId) -> ReferrerPolicy {
    if rule.referrer_policy != ReferrerPolicy::Unset {
        return rule.referrer_policy;
    }
    let rel = mutation::attr(cx, link, "rel").unwrap_or_default();
    let is_secret = rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("noreferrer"));
    if is_secret { ReferrerPolicy::NoReferrer } else { navigable::referrer_policy(cx, link) }
}

/// Whether two addresses are of the same document.
fn is_same(a: &Url, b: &Url) -> bool {
    a[..Position::AfterQuery] == b[..Position::AfterQuery]
}

/// Where a link leads, if it is one that this page is left for.
fn target_of(cx: &Cx, link: NodeId) -> Option<Url> {
    let attr = |name: &str| mutation::attr(cx, link, name);
    let opens_other = attr("target").is_some_and(|target| !matches!(target.as_str(), "" | "_self"));
    if opens_other || attr("download").is_some() {
        return None;
    }
    cx.world.resolve(link, &attr("href")?)
}

fn all_links(cx: &Cx, document: NodeId) -> Vec<(NodeId, Url)> {
    let nodes: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_link = |node: &NodeId| {
            tree.element(*node)
                .is_some_and(|e| (e.is_html("a") || e.is_html("area")) && e.attr("href").is_some())
        };
        tree.shadow_including_descendants(document).into_iter().filter(is_link).collect()
    };
    nodes.into_iter().filter_map(|node| Some((node, target_of(cx, node)?))).collect()
}

/// Whether the user could get to see a link by scrolling.
fn is_rendered(cx: &Cx, link: NodeId) -> bool {
    let view = cx.view_of(link);
    if view.is_skipped(link) {
        return false;
    }
    let around: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let around: Vec<NodeId> =
            tree.flat_ancestors(link).take_while(|node| tree.element(*node).is_some()).collect();
        // What is in no slot ends up nowhere.
        let is_whole = around.last().is_some_and(|last| tree.parent(*last) == Some(tree.owner(link)));
        if is_whole { around } else { return false }
    };
    around.iter().all(|node| {
        view.layout_style(*node)
            .is_some_and(|style| style.display != Display::None && (*node == link || !style.skips_content()))
    })
}

/// Whether an address may hear of someone who did not go there yet.
fn may_ask(cx: &Cx, node: NodeId, url: &Url) -> bool {
    let info = cx.world.info(node);
    let own = info.url.borrow();
    matches!(url.scheme(), "http" | "https") && url.origin() == own.origin() && !is_same(url, &own)
}

/// Sends the same request that going there would send.
fn ask(cx: &mut Cx, candidate: Candidate) {
    let Candidate { node, url, referrer_policy, tags } = candidate;
    let info = cx.world.info(node);
    let policies = info.policies();
    let request = Request {
        mode: Mode::Navigate,
        destination: Destination::Document,
        headers: vec![
            ("Sec-Purpose".to_owned(), "prefetch".to_owned()),
            ("Sec-Speculation-Tags".to_owned(), written(&tags)),
        ],
        // Who knows where that leads.
        redirect: Redirect::Error,
        referrer_policy,
        cause: policy::cause(cx, None),
        policies: Some(policies),
        ..Request::get(url, info.client())
    };
    cx.view_of(node).prefetch(request);
}

/// <https://html.spec.whatwg.org/multipage/speculative-loading.html#the-sec-speculation-tags-header>
fn written(tags: &Tags) -> String {
    let write = |tag: &Option<String>| match tag {
        Some(tag) => format!("\"{}\"", tag.replace('\\', "\\\\").replace('"', "\\\"")),
        None => "null".to_owned(),
    };
    tags.iter().map(write).collect::<Vec<_>>().join(", ")
}

/// The tag of a rule or a set of them. The inner `None` is for one that is not
/// allowed.
fn read_tag(cx: &mut Cx, object: ObjectId) -> JsResult<Option<Option<String>>> {
    let Some(value) = cx.member(Some(object), "tag")? else { return Ok(None) };
    let Value::String(_) = value else { return Ok(Some(None)) };
    let text = cx.text(value)?;
    Ok(Some(Some(text).filter(|text| text.bytes().all(|byte| matches!(byte, b' '..=b'~')))))
}

/// <https://html.spec.whatwg.org/multipage/speculative-loading.html#parse-a-speculation-rule-set-string>
fn read(cx: &mut Cx, text: &str, bases: &Bases) -> JsResult<Vec<Rule>> {
    let parse = cx.vm.builtin("JSON.parse")?;
    let text = cx.vm.new_string(text);
    let Value::Object(all) = cx.vm.call(parse, Value::Undefined, &[text])? else {
        return cx.type_error("The rules have to be an object.");
    };
    let mut tags = Tags::new();
    match read_tag(cx, all)? {
        Some(None) => return cx.type_error("The tag of the rules has to be plain text."),
        Some(tag) => _ = tags.insert(tag),
        None => {}
    }
    let mut rules = Vec::new();
    // Pages that should be ready to show are at least loaded.
    for name in ["prefetch", "prerender"] {
        for rule in list(cx, all, name)? {
            if let Value::Object(rule) = rule {
                rules.extend(read_rule(cx, rule, bases, &tags)?);
            }
        }
    }
    Ok(rules)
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
fn read_rule(cx: &mut Cx, rule: ObjectId, bases: &Bases, tags: &Tags) -> JsResult<Option<Rule>> {
    const KNOWN: [&str; 10] = [
        "source",
        "urls",
        "where",
        "eagerness",
        "referrer_policy",
        "relative_to",
        "requires",
        "expects_no_vary_search",
        "target_hint",
        "tag",
    ];
    for key in cx.vm.own_keys(rule)? {
        if !KNOWN.contains(&cx.vm.key_name(key).to_string().as_str()) {
            return Ok(None);
        }
    }
    let mut tags = tags.clone();
    match read_tag(cx, rule)? {
        Some(None) => return Ok(None),
        Some(tag) => _ = tags.insert(tag),
        // Only those without any have to say so.
        None if tags.is_empty() => _ = tags.insert(None),
        None => {}
    }
    let mut text = |name: &str| -> JsResult<Option<String>> {
        cx.member(Some(rule), name)?.map(|value| cx.text(value)).transpose()
    };
    let eagerness = text("eagerness")?;
    let referrer_policy = text("referrer_policy")?;
    let source = text("source")?;
    let relative_to = text("relative_to")?;
    // It is about the way to others, which are left alone anyway.
    let requirements = match cx.member(Some(rule), "requires")? {
        None => Some(Vec::new()),
        Some(Value::Object(_)) => texts(cx, rule, "requires")?,
        Some(_) => None,
    };
    if requirements.is_none_or(|all| all.iter().any(|one| one != "anonymous-client-ip-when-cross-origin")) {
        return Ok(None);
    }
    // What it says is not used yet, but it has to be a text.
    if !matches!(cx.member(Some(rule), "expects_no_vary_search")?, None | Some(Value::String(_))) {
        return Ok(None);
    }
    let (urls, condition) = (cx.member(Some(rule), "urls")?, cx.member(Some(rule), "where")?);
    let targets = match (source.as_deref(), urls, condition) {
        (None | Some("list"), Some(Value::Object(_)), None) => {
            let Some(base) = bases.choose(relative_to.as_deref()) else { return Ok(None) };
            let Some(urls) = texts(cx, rule, "urls")? else { return Ok(None) };
            Targets::These(urls.iter().filter_map(|url| base.join(url).ok()).collect())
        }
        (Some("document"), None, None) if relative_to.is_none() => Targets::Links(Condition::All(Vec::new())),
        (None | Some("document"), None, Some(Value::Object(condition))) if relative_to.is_none() => {
            let Some(condition) = read_condition(cx, condition, bases, 0)? else { return Ok(None) };
            Targets::Links(condition)
        }
        _ => return Ok(None),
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
    Ok(Some(Rule { targets, eagerness, referrer_policy, tags }))
}

/// None if this is not understood, as then nobody knows what to leave out.
fn read_condition(cx: &mut Cx, object: ObjectId, bases: &Bases, depth: usize) -> JsResult<Option<Condition>> {
    let mut keys = cx.vm.own_keys(object)?;
    let relative_to = cx.member_string(Some(object), "relative_to")?;
    if relative_to.is_some() {
        keys.retain(|key| cx.vm.key_name(*key).to_string() != "relative_to");
    }
    let [key] = keys[..] else { return Ok(None) };
    let name = cx.vm.key_name(key).to_string();
    if depth > 20 || relative_to.is_some() && name != "href_matches" {
        return Ok(None);
    }
    Ok(match name.as_str() {
        "and" | "or" => {
            let mut inner = Vec::new();
            for value in list(cx, object, &name)? {
                let Value::Object(value) = value else { return Ok(None) };
                let Some(condition) = read_condition(cx, value, bases, depth + 1)? else { return Ok(None) };
                inner.push(condition);
            }
            Some(if name == "and" { Condition::All(inner) } else { Condition::Any(inner) })
        }
        "not" => {
            let Value::Object(inner) = cx.vm.get(object, key)? else { return Ok(None) };
            read_condition(cx, inner, bases, depth + 1)?.map(|inner| Condition::Not(inner.into()))
        }
        "href_matches" => {
            let Some(base) = bases.choose(relative_to.as_deref()) else { return Ok(None) };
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
