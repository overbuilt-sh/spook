//! <https://dom.spec.whatwg.org/#interface-domtokenlist>

use super::collection::Owner;
use super::mutation;
use crate::webidl::Member::{ArrayLike, Attr, Get, IterableList, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_dom::NodeId;
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use spook_net::policies::Sandbox;
use std::rc::Rc;

struct TokenList {
    owner: Owner,
    attribute: &'static str,
}

impl State for TokenList {
    fn trace(&self, tracer: &mut Tracer) {
        self.owner.trace(tracer);
    }

    fn is_fixed(&self) -> bool {
        true
    }
}

/// The list for an attribute of this element. `name` is that of the member.
pub fn for_attribute(cx: &mut Cx, name: &'static str, attribute: &'static str) -> JsResult {
    cx.cached(name, |cx| {
        let owner = Owner(cx.this);
        cx.create("DOMTokenList", TokenList { owner, attribute })
    })
}

pub const DOM_TOKEN_LIST: Interface = interface("DOMTokenList").class(|| Rc::new(Indexed)).members(&[
    Get("length", |cx| Ok((tokens(cx)?.len() as f64).into())),
    Method("item", 1, |cx| {
        let index = cx.ulong(0)? as usize;
        let tokens = tokens(cx)?;
        cx.nullable(tokens.get(index).map(String::as_str))
    }),
    Method("contains", 1, |cx| {
        let token = cx.string(0)?;
        let (element, attribute) = target(cx)?;
        let document = cx.world.document.borrow();
        let value = document.element(element).and_then(|e| e.attr(attribute)).unwrap_or("");
        Ok(value.split_ascii_whitespace().any(|known| known == token).into())
    }),
    Method("add", 0, |cx| {
        let new = arguments(cx, cx.arg_count())?;
        let mut tokens = tokens(cx)?;
        for token in new {
            if !tokens.contains(&token) {
                tokens.push(token);
            }
        }
        update(cx, &tokens)
    }),
    Method("remove", 0, |cx| {
        let old = arguments(cx, cx.arg_count())?;
        let mut tokens = tokens(cx)?;
        tokens.retain(|token| !old.contains(token));
        update(cx, &tokens)
    }),
    Method("toggle", 1, |cx| {
        let token = arguments(cx, 1)?.remove(0);
        let force = cx.has(1).then(|| cx.bool(1));
        let mut tokens = tokens(cx)?;
        let known = tokens.contains(&token);
        if known && force != Some(true) {
            tokens.retain(|t| *t != token);
            update(cx, &tokens)?;
            return Ok(Value::FALSE);
        }
        if !known && force != Some(false) {
            tokens.push(token);
            update(cx, &tokens)?;
            return Ok(Value::TRUE);
        }
        Ok(known.into())
    }),
    Method("replace", 2, |cx| {
        let both = arguments(cx, 2)?;
        let mut tokens = tokens(cx)?;
        let Some(at) = tokens.iter().position(|t| *t == both[0]) else { return Ok(Value::FALSE) };
        tokens[at].clone_from(&both[1]);
        let mut seen = false;
        tokens.retain(|t| *t != both[1] || !std::mem::replace(&mut seen, true));
        update(cx, &tokens)?;
        Ok(Value::TRUE)
    }),
    Method("supports", 1, |cx| {
        let token = cx.string(0)?.to_ascii_lowercase();
        let (element, attribute) = target(cx)?;
        let name = cx.world.document.borrow().element(element).map(|e| e.name.clone()).unwrap_or_default();
        let supported: &[&str] = match (attribute, name.as_str()) {
            ("rel", "link") => &[
                "stylesheet",
                "icon",
                "preload",
                "modulepreload",
                "prefetch",
                "alternate",
                "expect",
                "compression-dictionary",
            ],
            ("rel", _) => &["noopener", "noreferrer", "opener"],
            ("blocking", _) => &["render"],
            ("sandbox", _) => Sandbox::WORDS,
            _ => return cx.type_error("This list has no supported tokens"),
        };
        Ok(supported.contains(&token.as_str()).into())
    }),
    Attr("value", value, |cx| {
        let value = cx.string(0)?;
        let (element, attribute) = target(cx)?;
        mutation::set_attr(cx, element, attribute, &value);
        Ok(Value::Undefined)
    }),
    Method("toString", 0, value),
    ArrayLike,
    IterableList,
]);

fn target(cx: &mut Cx) -> JsResult<(NodeId, &'static str)> {
    let list = cx.state::<TokenList>()?;
    match cx.node_of(list.owner.0) {
        Some(node) => Ok((node, list.attribute)),
        None => cx.type_error("Illegal invocation"),
    }
}

fn value(cx: &mut Cx) -> JsResult {
    let (element, attribute) = target(cx)?;
    let value = mutation::attr(cx, element, attribute);
    cx.new_string(value.as_deref().unwrap_or(""))
}

/// The tokens, each once.
fn tokens(cx: &mut Cx) -> JsResult<Vec<String>> {
    let (element, attribute) = target(cx)?;
    let mut tokens: Vec<String> = Vec::new();
    let value = mutation::attr(cx, element, attribute).unwrap_or_default();
    for token in value.split_ascii_whitespace() {
        if !tokens.iter().any(|known| known == token) {
            tokens.push(token.to_owned());
        }
    }
    Ok(tokens)
}

/// Arguments that have to be single tokens.
fn arguments(cx: &mut Cx, count: usize) -> JsResult<Vec<String>> {
    let tokens = (0..count).map(|index| cx.string(index)).collect::<JsResult<Vec<_>>>()?;
    if tokens.iter().any(String::is_empty) {
        return cx.throw("SyntaxError", "A token must not be empty");
    }
    if tokens.iter().any(|t| t.contains(|c: char| c.is_ascii_whitespace())) {
        return cx.throw("InvalidCharacterError", "A token must not contain spaces");
    }
    Ok(tokens)
}

fn update(cx: &mut Cx, tokens: &[String]) -> JsResult {
    let (element, attribute) = target(cx)?;
    if !tokens.is_empty() || mutation::attr(cx, element, attribute).is_some() {
        mutation::set_attr(cx, element, attribute, &tokens.join(" "));
    }
    Ok(Value::Undefined)
}

struct Indexed;

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        let token = tokens(&mut cx)?.into_iter().nth(index as usize);
        Ok(token.map(|t| (cx.vm.new_string(&t), Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        Ok((0..tokens(&mut cx)?.len() as u32).map(PropertyKey::Index).collect())
    }
}
