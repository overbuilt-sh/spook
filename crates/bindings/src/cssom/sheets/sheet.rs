//! <https://drafts.csswg.org/cssom/#the-cssstylesheet-interface>

use super::lists;
use super::rule::RuleObject;
use super::shared::{Rule, ScriptSheet};
use crate::webidl::Member::{Async, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::{RuleKind, inner_rule_text, media_text, rule_text_with};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub struct SheetObject {
    pub sheet: Rc<ScriptSheet>,
    /// The element that it is of.
    owner: Value,
    /// The import that it is of.
    import: Value,
    /// The objects of its rules, by the address of the rule.
    rules: RefCell<HashMap<*const Rule, (Rc<Rule>, Value)>>,
    /// Whether `replace` is at work.
    is_locked: Cell<bool>,
    /// What was in the element, if its document has no window.
    text: Option<String>,
}

impl State for SheetObject {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
        tracer.value(self.import);
        self.rules.borrow().values().for_each(|(_, object)| tracer.value(*object));
    }
}

impl SheetObject {
    fn new(sheet: Rc<ScriptSheet>, owner: Value) -> Self {
        let (rules, is_locked) = (RefCell::default(), Cell::new(false));
        Self { sheet, owner, import: Value::Null, rules, is_locked, text: None }
    }

    /// The sheet that a rule imports.
    pub fn imported(sheet: Rc<ScriptSheet>, rule: Value) -> Self {
        Self { import: rule, ..Self::new(sheet, Value::Null) }
    }

    /// The import that it is of, if that is still in a sheet.
    fn importer(&self, cx: &Cx) -> Option<Rc<RuleObject>> {
        cx.state_of::<RuleObject>(self.import).filter(|rule| !rule.is_removed.get())
    }

    /// The object of a rule. `this` is that of the sheet.
    pub fn rule(&self, cx: &mut Cx, this: Value, rule: &Rc<Rule>) -> JsResult {
        let key = Rc::as_ptr(rule);
        if let Some((_, object)) = self.rules.borrow().get(&key) {
            return Ok(cx.vm.keep(*object));
        }
        let name = super::rule::interface_name(rule.kind);
        let object = cx.create(name, RuleObject::new(rule.clone(), this))?;
        self.rules.borrow_mut().insert(key, (rule.clone(), object));
        Ok(object)
    }

    /// Loads what a rule imports that a script added.
    fn import(&self, cx: &Cx, rule: &Rc<Rule>) {
        let mut around = vec![self.sheet.clone()];
        let (mut owner, mut importer) = (self.owner, self.importer(cx));
        while let Some(outer) = importer.and_then(|rule| cx.state_of::<Self>(rule.sheet)) {
            around.push(outer.sheet.clone());
            (owner, importer) = (outer.owner, outer.importer(cx));
        }
        if let Some(node) = cx.node_of(owner) {
            cx.view_of(node).import(around, rule);
        }
    }

    /// Lets the page show what has changed.
    pub fn changed(&self, cx: &mut Cx) {
        self.sheet.touch();
        let around = self.importer(cx).and_then(|rule| cx.state_of::<Self>(rule.sheet));
        if let Some(around) = around {
            around.changed(cx);
        } else if let Some(node) = self.sheet.constructor.or(cx.node_of(self.owner)) {
            cx.view_of(node).rules_changed(&self.sheet);
        }
    }
}

/// The style sheet of `<style>` or `<link>`, or null if it has none.
pub fn of_element(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    object_for(cx, node)
}

/// The text of `<style>` in a document without a window. The engine shows no
/// such document, but scripts parse style sheets with them.
fn unshown_text(cx: &Cx, node: NodeId) -> Option<String> {
    if cx.world.window_for(node).is_some() {
        return None;
    }
    let document = cx.world.document.borrow();
    let element = document.element(node).filter(|element| element.name.as_str() == "style")?;
    let kind = element.attr("type").unwrap_or("");
    let is_css = kind.is_empty() || kind.eq_ignore_ascii_case("text/css");
    (is_css && document.is_connected(node)).then(|| document.text_content(node))
}

/// The elements in a document or shadow tree that have a style sheet.
pub fn nodes(cx: &Cx, root: NodeId) -> Vec<NodeId> {
    if cx.world.window_for(root).is_some() {
        return cx.view_of(root).sheets(root);
    }
    let inside: Vec<NodeId> = cx.world.document.borrow().descendants(root).collect();
    inside.into_iter().filter(|node| unshown_text(cx, *node).is_some()).collect()
}

/// The sheet of an element if that has one now.
fn current(cx: &mut Cx, node: NodeId) -> Option<Rc<ScriptSheet>> {
    let object = object_for(cx, node).ok()?;
    Some(cx.state_of::<SheetObject>(object)?.sheet.clone())
}

pub fn object_for(cx: &mut Cx, node: NodeId) -> JsResult {
    let text = unshown_text(cx, node);
    let sheet = cx.view_of(node).sheet(node);
    if text.is_none() && sheet.is_none() {
        return Ok(Value::Null);
    }
    let owner = cx.wrap(node)?;
    let outer = std::mem::replace(&mut cx.this, owner);
    let known = cx.platform().and_then(|platform| {
        let cache = platform.cache.borrow();
        cache.iter().find(|(name, _)| *name == "sheet").map(|(_, value)| *value)
    });
    let is_it = |known: &Value| {
        cx.state_of::<SheetObject>(*known).is_some_and(|state| match &sheet {
            Some(sheet) => Rc::ptr_eq(&state.sheet, sheet),
            None => state.text == text,
        })
    };
    let result = match known.filter(is_it) {
        Some(known) => Ok(cx.vm.keep(known)),
        None => {
            let realm = cx.world.window_for(node).map_or(0, |window| window.realm);
            let sheet = sheet.unwrap_or_else(|| {
                let media = crate::dom::mutation::attr(cx, node, "media").unwrap_or_default();
                let base = Some(cx.world.base_url(node));
                ScriptSheet::loaded(
                    text.as_deref().unwrap_or("").into(),
                    media,
                    base,
                    None,
                    None,
                    true,
                    Vec::new(),
                )
            });
            let state = SheetObject { text, ..SheetObject::new(sheet, owner) };
            let object = cx.in_realm(realm, |cx| cx.create("CSSStyleSheet", state));
            if let Ok(object) = object {
                cx.set_cached("sheet", object);
            }
            object
        }
    };
    cx.this = outer;
    result
}

/// `disabled` of `<style>`
pub fn is_disabled(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    Ok(current(cx, node).is_some_and(|sheet| sheet.is_disabled()).into())
}

pub fn set_disabled(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if let Some(sheet) = current(cx, node) {
        sheet.set_disabled(cx.bool(0));
        sheet.touch();
        cx.view_of(node).rules_changed(&sheet);
    }
    Ok(Value::Undefined)
}

/// The sheet, if scripts of this page may look into it.
fn readable(cx: &mut Cx) -> JsResult<Rc<SheetObject>> {
    let state = cx.state::<SheetObject>()?;
    if !state.sheet.is_readable {
        return cx.throw("SecurityError", "The style sheet is from another origin");
    }
    Ok(state)
}

fn changeable(cx: &mut Cx) -> JsResult<Rc<SheetObject>> {
    let state = readable(cx)?;
    if state.is_locked.get() {
        return cx.throw("NotAllowedError", "The style sheet is being replaced");
    }
    Ok(state)
}

/// Puts a rule into a sheet, or into one of its rules:
/// <https://drafts.csswg.org/cssom/#insert-a-css-rule>
pub fn insert(
    cx: &mut Cx,
    state: &SheetObject,
    group: Option<&Rc<Rule>>,
    text: &str,
    index: u32,
) -> JsResult {
    let count = group.map_or_else(|| state.sheet.rules().len(), |group| group.rules.borrow().len());
    if index as usize > count {
        return cx.throw("IndexSizeError", "There are not that many rules");
    }
    let namespaces = state.sheet.namespaces();
    let found = match group {
        None => rule_text_with(text, &namespaces),
        Some(group) => inner_rule_text(text, group.clone().selectors().as_deref(), &namespaces),
    };
    let Some(found) = found else {
        if group.is_some() && rule_text_with(text, &namespaces).is_some() {
            return cx.throw("HierarchyRequestError", "The rule cannot be inside of another one");
        }
        return cx.throw("SyntaxError", "The rule is not valid");
    };
    let index = index as usize;
    if found.kind == RuleKind::Import && state.sheet.constructor.is_some() {
        return cx.throw("SyntaxError", "Style sheets that scripts make cannot import others");
    }
    if group.is_none() {
        let is_import = |rule: &Rc<Rule>| rule.kind == RuleKind::Import;
        let is_early = |rule: &Rc<Rule>| is_import(rule) || rule.kind == RuleKind::LayerStatement;
        let is_namespace = |rule: &Rc<Rule>| rule.kind == RuleKind::Namespace;
        let fits = {
            let rules = state.sheet.rules();
            match found.kind {
                RuleKind::Import => rules[..index].iter().all(is_early),
                RuleKind::LayerStatement => true,
                RuleKind::Namespace => {
                    rules[..index].iter().all(|rule| is_early(rule) || is_namespace(rule))
                        && !rules[index..].iter().any(is_import)
                }
                _ => !rules[index..].iter().any(|rule| is_import(rule) || is_namespace(rule)),
            }
        };
        if !fits {
            return cx.throw("HierarchyRequestError", "Imports and namespaces have to come first");
        }
        if found.kind == RuleKind::Namespace && !state.sheet.can_change_namespaces() {
            return cx.throw("InvalidStateError", "Other rules may use the namespaces");
        }
    }
    let rule = Rule::new(found);
    match group {
        None => state.sheet.rules_mut().insert(index, rule.clone()),
        Some(group) => {
            rule.set_parent(Some(group));
            group.rules.borrow_mut().insert(index, rule.clone());
            group.touch();
        }
    }
    state.changed(cx);
    if rule.kind == RuleKind::Import {
        state.import(cx, &rule);
    }
    Ok(index.into())
}

pub fn delete(cx: &mut Cx, state: &SheetObject, group: Option<&Rc<Rule>>, index: u32) -> JsResult {
    let index = index as usize;
    let count = group.map_or_else(|| state.sheet.rules().len(), |group| group.rules.borrow().len());
    if index >= count {
        return cx.throw("IndexSizeError", "There is no such rule");
    }
    let is_namespace = group.is_none() && state.sheet.rules()[index].kind == RuleKind::Namespace;
    if is_namespace && !state.sheet.can_change_namespaces() {
        return cx.throw("InvalidStateError", "Other rules may use the namespaces");
    }
    let old = match group {
        None => state.sheet.rules_mut().remove(index),
        Some(group) => {
            let old = group.rules.borrow_mut().remove(index);
            group.touch();
            old
        }
    };
    old.set_parent(None);
    let known = state.rules.borrow_mut().remove(&Rc::as_ptr(&old));
    if let Some(removed) = known.and_then(|(_, object)| cx.state_of::<RuleObject>(object)) {
        removed.is_removed.set(true);
    }
    state.changed(cx);
    Ok(Value::Undefined)
}

/// <https://drafts.csswg.org/cssom/#dom-cssstylesheet-replace>
fn constructed(cx: &mut Cx) -> JsResult<Rc<SheetObject>> {
    let state = cx.state::<SheetObject>()?;
    if state.sheet.constructor.is_none() || state.is_locked.get() {
        return cx.throw("NotAllowedError", "This style sheet cannot be replaced now");
    }
    Ok(state)
}

fn replace(cx: &mut Cx, state: &SheetObject, text: &str) {
    state.rules.borrow_mut().clear();
    state.sheet.replace(text);
    state.changed(cx);
}

/// The style sheet that a module exports, whose text came from `address`.
/// <https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-css-module-script>
pub fn of_module(cx: &mut Cx, text: &str, address: &str) -> JsResult {
    let document = cx.window().document.get();
    let base = url::Url::parse(address).unwrap_or_else(|_| cx.world.base_url(document));
    let sheet = ScriptSheet::constructed(document, base, String::new(), false);
    sheet.replace(text);
    cx.create("CSSStyleSheet", SheetObject::new(sheet, Value::Null))
}

/// Those that are imported have the media of the import.
fn with_media(cx: &mut Cx, act: fn(&mut Cx) -> JsResult) -> JsResult {
    let import = cx.state::<SheetObject>()?.import;
    if import == Value::Null {
        return act(cx);
    }
    let sheet = std::mem::replace(&mut cx.this, import);
    let result = act(cx);
    cx.this = sheet;
    result
}

pub const STYLE_SHEET: Interface = interface("StyleSheet").members(&[
    Get("type", |cx| cx.new_string("text/css")),
    Get("href", |cx| {
        let state = cx.state::<SheetObject>()?;
        cx.nullable(state.sheet.address.as_ref().map(url::Url::as_str))
    }),
    Get("ownerNode", |cx| {
        let state = cx.state::<SheetObject>()?;
        let node = cx.node_of(state.owner);
        let sheet = node.and_then(|node| current(cx, node));
        let is_current = sheet.is_some_and(|sheet| Rc::ptr_eq(&sheet, &state.sheet));
        Ok(if is_current { state.owner } else { Value::Null })
    }),
    Get("parentStyleSheet", |cx| {
        let state = cx.state::<SheetObject>()?;
        Ok(state.importer(cx).map_or(Value::Null, |rule| rule.sheet))
    }),
    Get("title", |cx| {
        let state = cx.state::<SheetObject>()?;
        // Those in shadow trees have none.
        let is_in_page = |node: &NodeId| {
            let document = cx.world.document.borrow();
            document.host(document.root_of(*node)).is_none()
        };
        let node = cx.node_of(state.owner).filter(is_in_page);
        let title = node.and_then(|node| crate::dom::mutation::attr(cx, node, "title"));
        cx.nullable(title.as_deref().filter(|title| !title.is_empty()))
    }),
    Attr("media", |cx| with_media(cx, lists::media), |cx| with_media(cx, lists::set_media)),
    Attr(
        "disabled",
        |cx| Ok(cx.state::<SheetObject>()?.sheet.is_disabled().into()),
        |cx| {
            let state = cx.state::<SheetObject>()?;
            state.sheet.set_disabled(cx.bool(0));
            state.changed(cx);
            Ok(Value::Undefined)
        },
    ),
]);

pub const SHEET: Interface = interface("CSSStyleSheet")
    .extends("StyleSheet")
    .constructor(0, |cx| {
        let document = cx.window().document.get();
        let options = cx.dict(0)?;
        let mut base = cx.world.base_url(document);
        if let Some(address) = cx.member_string(options, "baseURL")? {
            let Ok(url) = base.join(&address) else {
                return cx.throw("NotAllowedError", "The base URL is not valid");
            };
            base = url;
        }
        let is_disabled = cx.member_bool(options, "disabled")?;
        let media = match cx.member(options, "media")? {
            None => String::new(),
            Some(list) => match lists::media_of(cx, list) {
                Some(media) => media,
                None => media_text(&cx.text(list)?),
            },
        };
        let sheet = ScriptSheet::constructed(document, base, media, is_disabled);
        cx.construct(SheetObject::new(sheet, Value::Null))
    })
    .members(&[
        Get("ownerRule", |cx| {
            let state = cx.state::<SheetObject>()?;
            Ok(state.importer(cx).map_or(Value::Null, |_| state.import))
        }),
        Get("cssRules", rules),
        Get("rules", rules),
        Method("insertRule", 1, |cx| {
            let text = cx.string(0)?;
            let index = if cx.has(1) { cx.ulong(1)? } else { 0 };
            let state = changeable(cx)?;
            insert(cx, &state, None, &text, index)
        }),
        Method("deleteRule", 1, |cx| {
            let index = cx.ulong(0)?;
            let state = changeable(cx)?;
            delete(cx, &state, None, index)
        }),
        Async("replace", 1, |cx| {
            let text = cx.string(0)?;
            let state = constructed(cx)?;
            state.is_locked.set(true);
            let promise = cx.vm.new_host_promise();
            cx.queue(vec![cx.this, promise.into()], move |cx, values| {
                if let Some(state) = cx.state_of::<SheetObject>(values[0]) {
                    replace(cx, &state, &text);
                    state.is_locked.set(false);
                }
                cx.vm.settle_promise(promise, Ok(values[0]));
            });
            Ok(promise.into())
        }),
        Method("replaceSync", 1, |cx| {
            let text = cx.string(0)?;
            let state = constructed(cx)?;
            replace(cx, &state, &text);
            Ok(Value::Undefined)
        }),
        // These are old names: <https://drafts.csswg.org/cssom/#legacy-css-style-sheet-members>
        Method("addRule", 0, |cx| {
            let selector = cx.string_or(0, "undefined")?;
            let block = cx.string_or(1, "undefined")?;
            let state = changeable(cx)?;
            let index = if cx.has(2) { cx.ulong(2)? } else { state.sheet.rules().len() as u32 };
            insert(cx, &state, None, &format!("{selector} {{ {block} }}"), index)?;
            Ok((-1).into())
        }),
        Method("removeRule", 0, |cx| {
            let index = if cx.has(0) { cx.ulong(0)? } else { 0 };
            let state = changeable(cx)?;
            delete(cx, &state, None, index)
        }),
    ]);

fn rules(cx: &mut Cx) -> JsResult {
    readable(cx)?;
    cx.cached("cssRules", |cx| lists::rule_list(cx, cx.this, None))
}
