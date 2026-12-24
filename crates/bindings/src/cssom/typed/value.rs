//! CSSStyleValue and the simple subclasses it has:
//! <https://drafts.css-houdini.org/css-typed-om-1/#stylevalue-objects>

use super::{numeric, transform};
use crate::webidl::Member::{ArrayLike, Attr, Get, InWindows, IterableList, Method, Static};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::{UnparsedPart, parse_unparsed, split_value_list, value_text};
use spook_js::{Flags, HostClass, JsResult, PropertyKey, Tracer, Value, Vm};
use std::cell::RefCell;
use std::rc::Rc;

/// A plain CSSStyleValue: a value no other type represents.
pub struct Opaque {
    pub text: String,
    /// The property it was parsed for, which set() insists on.
    pub property: Option<String>,
}

impl State for Opaque {}

/// An image value is opaque too, but has its own interface.
pub struct ImageValue {
    pub text: String,
}

impl State for ImageValue {}

pub struct KeywordValue {
    pub value: RefCell<String>,
}

impl State for KeywordValue {}

/// One piece of a CSSUnparsedValue.
#[derive(Clone)]
pub enum Segment {
    Text(String),
    Variable(Value),
}

pub struct UnparsedValue {
    pub items: RefCell<Vec<Segment>>,
}

impl State for UnparsedValue {
    fn trace(&self, tracer: &mut Tracer) {
        for item in self.items.borrow().iter() {
            if let Segment::Variable(value) = item {
                tracer.value(*value);
            }
        }
    }
}

pub struct VariableReference {
    pub variable: RefCell<String>,
    pub fallback: RefCell<Option<Value>>,
}

impl State for VariableReference {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(value) = *self.fallback.borrow() {
            tracer.value(value);
        }
    }
}

pub fn new_keyword(cx: &mut Cx, value: &str) -> JsResult {
    cx.create("CSSKeywordValue", KeywordValue { value: RefCell::new(value.to_owned()) })
}

pub fn new_opaque(cx: &mut Cx, text: &str, property: Option<&str>) -> JsResult {
    cx.create("CSSStyleValue", Opaque { text: text.to_owned(), property: property.map(str::to_owned) })
}

pub fn new_image(cx: &mut Cx, text: &str) -> JsResult {
    cx.create("CSSImageValue", ImageValue { text: text.to_owned() })
}

pub fn new_unparsed(cx: &mut Cx, parts: &[UnparsedPart]) -> JsResult {
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        items.push(part_to_segment(cx, part)?);
    }
    cx.create("CSSUnparsedValue", UnparsedValue { items: RefCell::new(items) })
}

fn part_to_segment(cx: &mut Cx, part: &UnparsedPart) -> JsResult<Segment> {
    match part {
        UnparsedPart::Text(text) => Ok(Segment::Text(text.clone())),
        UnparsedPart::Variable { name, fallback } => {
            let fallback = match fallback {
                Some(parts) => Some(new_unparsed(cx, parts)?),
                None => None,
            };
            let value = cx.create(
                "CSSVariableReferenceValue",
                VariableReference { variable: RefCell::new(name.clone()), fallback: RefCell::new(fallback) },
            )?;
            Ok(Segment::Variable(value))
        }
    }
}

/// A custom property name string.
pub fn is_custom_name(name: &str) -> bool {
    if !name.starts_with("--") || name.len() <= 2 {
        return false;
    }
    let mut chars = name[2..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if chars.next().is_none() {
                return false;
            }
        } else if !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()) {
            return false;
        }
    }
    true
}

/// Whether a property takes a comma-separated list of values.
pub fn is_list_valued(name: &str) -> bool {
    matches!(
        name,
        "animation"
            | "transition"
            | "background"
            | "background-image"
            | "background-position"
            | "background-size"
            | "background-repeat"
            | "background-attachment"
            | "background-clip"
            | "background-origin"
            | "mask"
            | "mask-image"
            | "mask-position"
            | "mask-size"
            | "mask-repeat"
            | "mask-origin"
            | "mask-clip"
            | "mask-composite"
            | "font-family"
            | "box-shadow"
            | "text-shadow"
            | "filter"
            | "backdrop-filter"
    ) || name.starts_with("animation-")
        || name.starts_with("transition-")
}

fn is_image_property(name: &str) -> bool {
    matches!(name, "background-image" | "border-image-source" | "list-style-image" | "mask-image")
}

fn is_transform_property(name: &str) -> bool {
    name == "transform"
}

/// Whether a property is a shorthand that has no Typed OM value of its own.
pub fn is_shorthand(name: &str) -> bool {
    spook_css::part_names(name).is_some()
        || matches!(
            name,
            "background"
                | "border"
                | "border-top"
                | "border-right"
                | "border-bottom"
                | "border-left"
                | "border-block"
                | "border-inline"
                | "border-image"
                | "border-radius"
                | "border-width"
                | "border-style"
                | "border-color"
                | "font"
                | "grid"
                | "transition"
                | "animation"
                | "flex"
                | "overflow"
                | "gap"
                | "list-style"
                | "outline"
                | "text-decoration"
                | "place-content"
                | "place-items"
                | "place-self"
                | "inset"
                | "margin"
                | "padding"
                | "mask"
        )
}

/// Reads one iteration of a property's value into a CSSStyleValue object.
pub fn parse_one(cx: &mut Cx, property: &str, text: &str) -> JsResult {
    if property.starts_with("--") {
        if text.trim().is_empty() {
            return cx.type_error("A custom property needs a value");
        }
        let parts = match parse_unparsed(text) {
            Some(parts) => parts,
            None => return cx.type_error("The value is not a custom property value"),
        };
        return new_unparsed(cx, &parts);
    }
    let Some(normalized) = value_text(property, text) else {
        return cx.type_error("The value is not valid for this property");
    };
    if let Some(parts) = parse_unparsed(&normalized)
        && parts.iter().any(|part| matches!(part, UnparsedPart::Variable { .. }))
    {
        return new_unparsed(cx, &parts);
    }
    if is_transform_property(property)
        && let Some(value) = transform::parse_transform_list(cx, &normalized)?
    {
        return Ok(value);
    }
    if is_image_property(property)
        && !matches!(normalized.as_str(), "none" | "initial" | "inherit" | "unset" | "revert")
    {
        return new_image(cx, &normalized);
    }
    if is_shorthand(property) {
        return new_opaque(cx, &normalized, Some(property));
    }
    if let Some(expr) = spook_css::parse_numeric_text(&normalized) {
        return numeric::from_math_expr(cx, &expr);
    }
    if let Some(ident) = spook_css::single_ident(&normalized) {
        return new_keyword(cx, &ident);
    }
    new_opaque(cx, &normalized, Some(property))
}

/// Reifies a value or list of values for style maps and parse().
pub fn parse_property_values(cx: &mut Cx, property: &str, text: &str, all: bool) -> JsResult<Vec<Value>> {
    if property.starts_with("--") {
        if text.trim().is_empty() {
            return cx.type_error("A custom property needs a value");
        }
        let parts = match parse_unparsed(text) {
            Some(parts) => parts,
            None => return cx.type_error("The value is not a custom property value"),
        };
        return Ok(vec![new_unparsed(cx, &parts)?]);
    }
    let Some(normalized) = value_text(property, text) else {
        return cx.type_error("The value is not valid for this property");
    };
    if let Some(parts) = parse_unparsed(&normalized)
        && parts.iter().any(|part| matches!(part, UnparsedPart::Variable { .. }))
    {
        return Ok(vec![new_unparsed(cx, &parts)?]);
    }
    let pieces = if is_list_valued(property) { split_value_list(&normalized) } else { vec![normalized] };
    let count = if all { pieces.len() } else { pieces.len().min(1) };
    let mut values = Vec::with_capacity(count);
    for piece in pieces.iter().take(count) {
        values.push(parse_one(cx, property, piece)?);
    }
    Ok(values)
}

const MAX_UNPARSED_DEPTH: usize = 32;

pub fn unparsed_text(cx: &Cx, unparsed: &UnparsedValue) -> String {
    unparsed_text_at(cx, unparsed, 0)
}

fn unparsed_text_at(cx: &Cx, unparsed: &UnparsedValue, depth: usize) -> String {
    if depth >= MAX_UNPARSED_DEPTH {
        return String::new();
    }
    let mut out = String::new();
    let mut previous_text = false;
    let items = unparsed.items.borrow();
    for item in items.iter() {
        match item {
            Segment::Text(text) => {
                if previous_text && !previous_ends_space(&out) && !text.starts_with(char::is_whitespace) {
                    out.push_str("/**/");
                }
                out.push_str(text);
                previous_text = true;
            }
            Segment::Variable(value) => {
                if previous_text && starts_ident_part(&out) {
                    out.push_str("/**/");
                }
                if let Some(variable) = cx.state_of::<VariableReference>(*value) {
                    out.push_str(&variable_text_at(cx, &variable, depth + 1));
                }
                previous_text = false;
            }
        }
    }
    out
}

fn previous_ends_space(text: &str) -> bool {
    text.chars().last().is_some_and(char::is_whitespace)
}

fn starts_ident_part(text: &str) -> bool {
    text.chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

pub fn variable_text(cx: &Cx, variable: &VariableReference) -> String {
    variable_text_at(cx, variable, 0)
}

fn variable_text_at(cx: &Cx, variable: &VariableReference, depth: usize) -> String {
    let mut out = format!("var({}", crate::cssom::css::escaped(&variable.variable.borrow()));
    if depth < MAX_UNPARSED_DEPTH
        && let Some(fallback) = *variable.fallback.borrow()
        && let Some(unparsed) = cx.state_of::<UnparsedValue>(fallback)
    {
        out.push(',');
        out.push_str(&unparsed_text_at(cx, &unparsed, depth));
    }
    out.push(')');
    out
}

fn property_argument(cx: &mut Cx) -> JsResult<String> {
    let property = cx.string(0)?;
    if is_custom_name(&property) {
        return Ok(property);
    }
    let property = property.to_ascii_lowercase();
    if property.starts_with("--") || !spook_css::is_property(&property) {
        return cx.type_error("Not a CSS property");
    }
    Ok(property)
}

fn parse(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    let text = cx.string(1)?;
    let values = parse_property_values(cx, &property, &text, false)?;
    Ok(values.first().copied().unwrap_or(Value::Undefined))
}

fn parse_all(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    let text = cx.string(1)?;
    let values = parse_property_values(cx, &property, &text, true)?;
    Ok(cx.vm.new_array(values).into())
}

fn to_string(cx: &mut Cx) -> JsResult {
    let text = super::style_value_text(cx, cx.this).unwrap_or_default();
    cx.new_string(&text)
}

pub const CSS_STYLE_VALUE: Interface = interface("CSSStyleValue").everywhere().members(&[
    InWindows(&Static("parse", 2, parse)),
    InWindows(&Static("parseAll", 2, parse_all)),
    Method("toString", 0, to_string),
]);

fn keyword_construct(cx: &mut Cx) -> JsResult {
    let value = cx.string(0)?;
    if value.is_empty() {
        return cx.type_error("A keyword cannot be empty");
    }
    cx.construct(KeywordValue { value: RefCell::new(value) })
}

fn keyword_get(cx: &mut Cx) -> JsResult {
    let state = cx.state::<KeywordValue>()?;
    let value = state.value.borrow().clone();
    cx.new_string(&value)
}

fn keyword_set(cx: &mut Cx) -> JsResult {
    let value = cx.string(0)?;
    if value.is_empty() {
        return cx.type_error("A keyword cannot be empty");
    }
    cx.state::<KeywordValue>()?.value.replace(value);
    Ok(Value::Undefined)
}

pub const CSSKEYWORD_VALUE: Interface = interface("CSSKeywordValue")
    .extends("CSSStyleValue")
    .everywhere()
    .constructor(1, keyword_construct)
    .members(&[Attr("value", keyword_get, keyword_set)]);

fn variable_construct(cx: &mut Cx) -> JsResult {
    let variable = cx.string(0)?;
    if !is_custom_name(&variable) {
        return cx.type_error("Not a custom property name");
    }
    let fallback = if cx.has(1) && !cx.arg(1).is_nullish() {
        let value = cx.arg(1);
        if !cx.is(value, "CSSUnparsedValue") {
            return cx.type_error("The fallback is not a CSSUnparsedValue");
        }
        Some(value)
    } else {
        None
    };
    cx.construct(VariableReference { variable: RefCell::new(variable), fallback: RefCell::new(fallback) })
}

fn variable_get(cx: &mut Cx) -> JsResult {
    let state = cx.state::<VariableReference>()?;
    let variable = state.variable.borrow().clone();
    cx.new_string(&variable)
}

fn variable_set(cx: &mut Cx) -> JsResult {
    let variable = cx.string(0)?;
    if !is_custom_name(&variable) {
        return cx.type_error("Not a custom property name");
    }
    cx.state::<VariableReference>()?.variable.replace(variable);
    Ok(Value::Undefined)
}

fn fallback_get(cx: &mut Cx) -> JsResult {
    let state = cx.state::<VariableReference>()?;
    Ok(state.fallback.borrow().unwrap_or(Value::Null))
}

pub const CSSVARIABLE_REFERENCE_VALUE: Interface = interface("CSSVariableReferenceValue")
    .everywhere()
    .constructor(1, variable_construct)
    .members(&[Attr("variable", variable_get, variable_set), Get("fallback", fallback_get)]);

fn unparsed_construct(cx: &mut Cx) -> JsResult {
    let values = cx.vm.values_of(cx.arg(0))?;
    let mut items = Vec::with_capacity(values.len());
    for value in values {
        if value.is_object() && cx.is(value, "CSSVariableReferenceValue") {
            items.push(Segment::Variable(value));
        } else {
            items.push(Segment::Text(cx.text(value)?));
        }
    }
    cx.construct(UnparsedValue { items: RefCell::new(items) })
}

fn unparsed_length(cx: &mut Cx) -> JsResult {
    let length = cx.state::<UnparsedValue>()?.items.borrow().len();
    Ok((length as f64).into())
}

pub const CSSUNPARSED_VALUE: Interface = interface("CSSUnparsedValue")
    .extends("CSSStyleValue")
    .everywhere()
    .class(|| Rc::new(UnparsedIndexed))
    .constructor(1, unparsed_construct)
    .members(&[Get("length", unparsed_length), ArrayLike, IterableList]);

struct UnparsedIndexed;

impl HostClass for UnparsedIndexed {
    fn get(
        &self,
        vm: &mut Vm,
        object: spook_js::ObjectId,
        key: PropertyKey,
    ) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        let Some(state) = cx.state_of::<UnparsedValue>(cx.this) else { return Ok(None) };
        let item = state.items.borrow().get(index as usize).cloned();
        Ok(match item {
            None => None,
            Some(Segment::Text(text)) => Some((cx.vm.new_string(&text), Flags::ALL)),
            Some(Segment::Variable(value)) => Some((value, Flags::ALL)),
        })
    }

    fn set(
        &self,
        vm: &mut Vm,
        object: spook_js::ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> JsResult<Option<bool>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        let Some(state) = cx.state_of::<UnparsedValue>(cx.this) else { return Ok(None) };
        let segment = if value.is_object() && cx.is(value, "CSSVariableReferenceValue") {
            Segment::Variable(value)
        } else {
            Segment::Text(cx.text(value)?)
        };
        let mut items = state.items.borrow_mut();
        let index = index as usize;
        if index < items.len() {
            items[index] = segment;
        } else if index == items.len() {
            items.push(segment);
        } else {
            return cx.vm.throw_range("The index is past the end");
        }
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: spook_js::ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let length =
            cx.state_of::<UnparsedValue>(object.into()).map_or(0, |state| state.items.borrow().len());
        Ok((0..length as u32).map(PropertyKey::Index).collect())
    }
}

pub const CSSIMAGE_VALUE: Interface = interface("CSSImageValue").extends("CSSStyleValue").everywhere();
