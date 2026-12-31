//! <https://drafts.csswg.org/css-fonts/#om-fontfeaturevalues>

use super::rule::{RuleObject, prelude, set_prelude};
use super::shared::Rule;
use crate::webidl::Member::{Attr, Get, Method, OrderedMap};
use crate::webidl::{Cx, Interface, Op, State, interface};
use spook_css::{DeclarationText, RuleKind, RuleText, feature_families_text};
use spook_js::{JsResult, Tracer, Value};
use std::rc::Rc;

/// What the names of one kind of features stand for in a rule.
struct FeatureValuesMap {
    /// The object of the rule.
    owner: Value,
    /// What the block in the rule is called.
    kind: &'static str,
}

impl State for FeatureValuesMap {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
    }
}

fn map(cx: &mut Cx, kind: &'static str) -> JsResult {
    cx.cached(kind, |cx| {
        let owner = cx.this;
        cx.create("CSSFontFeatureValuesMap", FeatureValuesMap { owner, kind })
    })
}

const STYLISTIC: Op = |cx| map(cx, "stylistic");
const STYLESET: Op = |cx| map(cx, "styleset");
const CHARACTER_VARIANT: Op = |cx| map(cx, "character-variant");
const SWASH: Op = |cx| map(cx, "swash");
const ORNAMENTS: Op = |cx| map(cx, "ornaments");
const ANNOTATION: Op = |cx| map(cx, "annotation");

pub const FONT_FEATURE_VALUES_RULE: Interface =
    interface("CSSFontFeatureValuesRule").extends("CSSRule").members(&[
        Attr("fontFamily", prelude, |cx| {
            let text = cx.string(0)?;
            match feature_families_text(&text) {
                Some(text) => set_prelude(cx, text),
                None => Ok(Value::Undefined),
            }
        }),
        Get("annotation", ANNOTATION),
        Get("ornaments", ORNAMENTS),
        Get("stylistic", STYLISTIC),
        Get("swash", SWASH),
        Get("characterVariant", CHARACTER_VARIANT),
        Get("styleset", STYLESET),
    ]);

/// The names in the map, with their numbers.
fn entries(cx: &mut Cx) -> JsResult<Vec<DeclarationText>> {
    let map = cx.state::<FeatureValuesMap>()?;
    let Some(owner) = cx.state_of::<RuleObject>(map.owner) else { return Ok(Vec::new()) };
    let rules = owner.rule.rules.borrow();
    let block = rules.iter().find(|block| *block.prelude.borrow() == map.kind);
    Ok(block.map(|block| block.declarations.borrow().clone()).unwrap_or_default())
}

fn set_entries(cx: &mut Cx, entries: Vec<DeclarationText>) -> JsResult<()> {
    let map = cx.state::<FeatureValuesMap>()?;
    let Some(owner) = cx.state_of::<RuleObject>(map.owner) else { return Ok(()) };
    let at = owner.rule.rules.borrow().iter().position(|block| *block.prelude.borrow() == map.kind);
    let mut rules = owner.rule.rules.borrow_mut();
    match at {
        Some(at) if entries.is_empty() => _ = rules.remove(at),
        Some(at) => *rules[at].declarations.borrow_mut() = entries,
        None if entries.is_empty() => return Ok(()),
        None => {
            let block = Rule::new(RuleText {
                kind: RuleKind::FeatureValues,
                prelude: map.kind.to_owned(),
                declarations: entries,
                rules: Vec::new(),
                source: String::new(),
            });
            block.set_parent(Some(&owner.rule));
            rules.push(block);
        }
    }
    drop(rules);
    owner.changed(cx);
    Ok(())
}

fn numbers(cx: &mut Cx, entry: &DeclarationText) -> Value {
    let numbers = entry.value.split_whitespace().filter_map(|n| n.parse::<f64>().ok()).map(Value::from);
    let numbers = numbers.collect();
    cx.vm.new_array(numbers).into()
}

pub const FONT_FEATURE_VALUES_MAP: Interface = interface("CSSFontFeatureValuesMap").members(&[
    Get("size", |cx| Ok(entries(cx)?.len().into())),
    Method("get", 1, |cx| {
        let name = cx.string(0)?;
        let found = entries(cx)?.into_iter().find(|entry| entry.name == name);
        Ok(found.map_or(Value::Undefined, |entry| numbers(cx, &entry)))
    }),
    Method("has", 1, |cx| {
        let name = cx.string(0)?;
        Ok(entries(cx)?.iter().any(|entry| entry.name == name).into())
    }),
    Method("set", 2, |cx| {
        let name = cx.string(0)?;
        let values = cx.arg(1);
        let values = if values.is_object() {
            cx.vm.convert_sequence(values, |vm, value| vm.to_uint32(value))?
        } else {
            vec![cx.ulong(1)?]
        };
        let value = values.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
        let mut all = entries(cx)?;
        match all.iter_mut().find(|entry| entry.name == name) {
            Some(entry) => entry.value = value,
            None => all.push(DeclarationText { name, value, important: false }),
        }
        set_entries(cx, all)?;
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let name = cx.string(0)?;
        let mut all = entries(cx)?;
        let count = all.len();
        all.retain(|entry| entry.name != name);
        let is_gone = all.len() < count;
        if is_gone {
            set_entries(cx, all)?;
        }
        Ok(is_gone.into())
    }),
    Method("clear", 0, |cx| {
        set_entries(cx, Vec::new())?;
        Ok(Value::Undefined)
    }),
    OrderedMap(|cx, at| {
        let Some(entry) = entries(cx)?.into_iter().nth(*at) else { return Ok(None) };
        *at += 1;
        let (name, values) = (cx.new_string(&entry.name)?, numbers(cx, &entry));
        Ok(Some((name, values)))
    }),
]);
