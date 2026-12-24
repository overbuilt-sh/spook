//! <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes>

use crate::dom::{aria, mutation};
use crate::webidl::{Cx, Reflect};
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, PropertyKey, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers>
pub fn parse_integer(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: i64 = digits[..end].parse().ok()?;
    Some(if negative { -number } else { number })
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values>
pub fn parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let mut end = 0;
    let mut seen = (false, false);
    for (at, c) in text.char_indices() {
        let before = text[..at].chars().next_back();
        let fits = match c {
            '0'..='9' => {
                seen.0 = true;
                true
            }
            '+' | '-' => matches!(before, None | Some('e' | 'E')),
            '.' => !text[..at].contains(['.', 'e', 'E']),
            'e' | 'E' => seen.0 && !std::mem::replace(&mut seen.1, true),
            _ => false,
        };
        if !fits {
            break;
        }
        end = at + 1;
    }
    // An exponent without digits does not count.
    (1..=end).rev().find_map(|end| text[..end].parse().ok()).filter(|n: &f64| n.is_finite())
}

/// The elements that scripts gave for attributes which name elements, by the
/// element and the attribute.
#[derive(Default)]
pub struct Linked {
    given: RefCell<HashMap<(NodeId, String), Vec<NodeId>>>,
    /// What scripts last got for those with several elements.
    seen: RefCell<HashMap<(NodeId, &'static str), Vec<NodeId>>>,
    pub defaults: aria::Defaults,
    /// How often scripts changed any of that.
    pub version: Cell<u64>,
}

impl Linked {
    pub fn note(&self) {
        self.version.set(self.version.get() + 1);
    }

    /// Forgets about nodes that are gone.
    pub fn sweep(&self, document: &Document) {
        self.given.borrow_mut().retain(|(node, _), _| document.data(*node).is_some());
        self.seen.borrow_mut().retain(|(node, _), _| document.data(*node).is_some());
        self.defaults.sweep(document);
    }
}

/// Once the attribute says something else, that counts.
pub fn attribute_changed(cx: &Cx, node: NodeId, attribute: &str) {
    let mut given = cx.world.linked.given.borrow_mut();
    if !given.is_empty() {
        given.remove(&(node, attribute.to_owned()));
    }
}

/// The elements that an attribute is for, if it is there:
/// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-elements>
fn elements(world: &World, node: NodeId, attribute: &str, has_several: bool) -> Option<Vec<NodeId>> {
    let document = world.document.borrow();
    let given = world.linked.given.borrow();
    if let Some(given) = given.get(&(node, attribute.to_owned())) {
        // They can be in the same tree or in one around it.
        let is_known = |n: &NodeId| {
            let root = document.root_of(*n);
            root != *n && document.is_shadow_including_ancestor(root, node)
        };
        return Some(given.iter().copied().filter(is_known).collect());
    }
    let value = document.element(node)?.attr(attribute)?;
    let root = document.root_of(node);
    let find = |id: &str| document.element_by_id(root, id);
    Some(match has_several {
        true => value.split_ascii_whitespace().filter_map(find).collect(),
        false => find(value).into_iter().collect(),
    })
}

/// The elements that an attribute names or a script gave for it, if it is there.
pub fn linked(world: &World, node: NodeId, attribute: &str) -> Option<Vec<NodeId>> {
    let own = elements(world, node, attribute, attribute != "aria-activedescendant");
    own.or_else(|| world.linked.defaults.elements(node, attribute))
}

/// The element that an attribute names or a script gave for it.
pub fn element(cx: &Cx, node: NodeId, attribute: &str) -> Option<NodeId> {
    elements(&cx.world, node, attribute, false)?.first().copied()
}

/// A frozen array, the same one until its elements change.
fn element_array(cx: &mut Cx, node: NodeId, attribute: &'static str) -> JsResult {
    let Some(found) = elements(&cx.world, node, attribute, true) else { return Ok(Value::Null) };
    let last = cx.world.linked.seen.borrow_mut().insert((node, attribute), found.clone());
    if last.as_ref() != Some(&found) {
        let array = array_of(cx, &found)?;
        cx.set_cached(attribute, array);
    }
    cx.cached(attribute, |_| Ok(Value::Null))
}

/// A frozen array of elements.
pub fn array_of(cx: &mut Cx, elements: &[NodeId]) -> JsResult {
    let values = elements.iter().map(|n| cx.wrap(*n)).collect::<JsResult<Vec<_>>>()?;
    let array = cx.vm.new_array(values);
    cx.freeze(array)?;
    Ok(array.into())
}

/// A frozen array of texts, the same one until they change.
pub fn frozen_strings(cx: &mut Cx, name: &'static str, texts: Vec<String>) -> JsResult {
    let known = cx.cached(name, |_| Ok(Value::Null))?;
    if let Some(array) = known.as_object() {
        let mut now = Vec::new();
        while let value = cx.vm.get(array, PropertyKey::Index(now.len() as u32))?
            && !value.is_undefined()
        {
            now.push(cx.text(value)?);
        }
        if now == texts {
            return Ok(known);
        }
    }
    let values = texts.iter().map(|text| cx.vm.new_string(text)).collect();
    let array = cx.vm.new_array(values);
    cx.freeze(array)?;
    cx.set_cached(name, array.into());
    Ok(array.into())
}

fn set_elements(cx: &mut Cx, node: NodeId, attribute: &str, elements: Option<Vec<NodeId>>) {
    let Some(elements) = elements else { return mutation::remove_attr(cx, node, attribute) };
    mutation::set_attr(cx, node, attribute, "");
    cx.world.linked.note();
    cx.world.linked.given.borrow_mut().insert((node, attribute.to_owned()), elements);
}

fn unsigned(text: Option<&str>) -> Option<u32> {
    text.and_then(parse_integer).filter(|n| (0..=2_147_483_647).contains(n)).map(|n| n as u32)
}

pub fn get(cx: &mut Cx, attribute: &'static str, kind: Reflect) -> JsResult {
    let Some(node) = cx.node_of(cx.this) else { return aria::get(cx, attribute, kind) };
    match kind {
        Reflect::Element => {
            let element = element(cx, node, attribute);
            return cx.wrap_opt(element);
        }
        Reflect::Elements => return element_array(cx, node, attribute),
        _ => {}
    }
    let world = cx.world.clone();
    let document = world.document.borrow();
    let value = document.element(node).and_then(|element| element.attr(attribute));
    let number = |n: f64| Ok(n.into());
    match kind {
        Reflect::Str => cx.new_string(value.unwrap_or("")),
        Reflect::NullableStr => cx.nullable(value),
        Reflect::Bool => Ok(value.is_some().into()),
        Reflect::Long(default) => {
            let n = value.and_then(parse_integer).and_then(|n| i32::try_from(n).ok());
            number(f64::from(n.unwrap_or(default)))
        }
        Reflect::ULong(default) => number(f64::from(unsigned(value).unwrap_or(default))),
        Reflect::Positive(default) => {
            number(f64::from(unsigned(value).filter(|n| *n > 0).unwrap_or(default)))
        }
        Reflect::NonNegative(default) => number(unsigned(value).map_or(f64::from(default), f64::from)),
        Reflect::Clamped(low, default, high) => {
            let n = value.and_then(parse_integer).filter(|n| *n >= 0);
            number(n.map_or(f64::from(default), |n| n.clamp(low.into(), high.into()) as f64))
        }
        Reflect::Double(default) => number(value.and_then(parse_float).unwrap_or(default)),
        Reflect::Url => {
            let Some(value) = value else { return cx.new_string("") };
            let url = cx.world.resolve(node, value);
            cx.new_string(url.as_ref().map_or(value, |url| url.as_str()))
        }
        Reflect::Enum(known, missing, invalid) => {
            let found = value.map(|v| known.iter().find(|k| k.eq_ignore_ascii_case(v)).unwrap_or(&invalid));
            cx.new_string(found.unwrap_or(&missing))
        }
        Reflect::NullableEnum(known, invalid) => {
            let found = value.map(|v| *known.iter().find(|k| k.eq_ignore_ascii_case(v)).unwrap_or(&invalid));
            cx.nullable(found)
        }
        Reflect::Element | Reflect::Elements => Ok(Value::Null),
    }
}

fn element_from(cx: &mut Cx, value: Value) -> JsResult<NodeId> {
    match cx.node_of(value).filter(|n| cx.world.document.borrow().element(*n).is_some()) {
        Some(node) => Ok(node),
        None => cx.type_error("The value is not an element"),
    }
}

/// The elements that a script gives for an attribute, or `None` to remove it.
pub fn elements_from(cx: &mut Cx, kind: Reflect) -> JsResult<Option<Vec<NodeId>>> {
    let value = cx.arg(0);
    if value.is_nullish() {
        return Ok(None);
    }
    let values = if matches!(kind, Reflect::Element) { vec![value] } else { cx.vm.values_of(value)? };
    values.into_iter().map(|value| element_from(cx, value)).collect::<JsResult<_>>().map(Some)
}

pub fn set(cx: &mut Cx, attribute: &'static str, kind: Reflect) -> JsResult {
    let Some(node) = cx.node_of(cx.this) else { return aria::set(cx, attribute, kind) };
    let text = match kind {
        Reflect::Str | Reflect::Url | Reflect::Enum(..) => cx.string(0)?,
        Reflect::NullableStr | Reflect::NullableEnum(..) => match cx.nullable_string(0)? {
            Some(text) => text,
            None => {
                mutation::remove_attr(cx, node, attribute);
                return Ok(Value::Undefined);
            }
        },
        Reflect::Bool => {
            if cx.bool(0) {
                mutation::set_attr(cx, node, attribute, "");
            } else {
                mutation::remove_attr(cx, node, attribute);
            }
            return Ok(Value::Undefined);
        }
        Reflect::Element | Reflect::Elements => {
            let elements = elements_from(cx, kind)?;
            set_elements(cx, node, attribute, elements);
            return Ok(Value::Undefined);
        }
        Reflect::Long(_) => cx.long(0)?.to_string(),
        Reflect::NonNegative(_) => {
            let n = cx.long(0)?;
            if n < 0 {
                return cx.throw("IndexSizeError", "The value must not be negative");
            }
            n.to_string()
        }
        Reflect::ULong(default) | Reflect::Clamped(_, default, _) => {
            let n = cx.ulong(0)?;
            (if n > 2_147_483_647 { default } else { n }).to_string()
        }
        Reflect::Positive(default) => {
            let n = cx.ulong(0)?;
            if n == 0 {
                return cx.throw("IndexSizeError", "The value must not be zero");
            }
            (if n > 2_147_483_647 { default } else { n }).to_string()
        }
        Reflect::Double(_) => {
            let n = cx.double(0)?;
            cx.text(n.into())?
        }
    };
    mutation::set_attr(cx, node, attribute, &text);
    Ok(Value::Undefined)
}
