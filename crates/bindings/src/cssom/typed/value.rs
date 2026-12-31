//! CSSStyleValue and the simple subclasses it has:
//! <https://drafts.css-houdini.org/css-typed-om-1/#stylevalue-objects>

use super::map::is_wide_keyword;
use super::{numeric, transform};
use crate::webidl::Member::{ArrayLike, Attr, Get, InWindows, IterableList, Method, Static};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::typed::{MAX_COMPONENTS, is_position_property, specified_value};
use spook_css::{UnparsedPart, parse_unparsed, split_value_list};
use spook_js::{Flags, HostClass, JsResult, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A plain CSSStyleValue: a value no other type represents.
pub struct Opaque {
    pub text: String,
    /// The property it was parsed for, which set() insists on.
    pub property: Option<String>,
}

impl State for Opaque {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.text.capacity() + self.property.as_ref().map_or(0, String::capacity));
    }
}

/// An image value is opaque too, but has its own interface.
pub struct ImageValue {
    pub text: String,
}

impl State for ImageValue {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.text.capacity());
    }
}

pub struct KeywordValue {
    pub value: RefCell<String>,
}

impl State for KeywordValue {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.value.borrow().capacity());
    }
}

/// One piece of a CSSUnparsedValue.
#[derive(Clone)]
pub enum Segment {
    Text(String),
    Variable(Value),
}

impl Segment {
    fn bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Variable(_) => 0,
        }
    }
}

pub struct UnparsedValue {
    items: RefCell<Vec<Segment>>,
    text_bytes: Cell<usize>,
}

impl State for UnparsedValue {
    fn trace(&self, tracer: &mut Tracer) {
        let items = self.items.borrow();
        tracer.add_bytes(items.capacity() * size_of::<Segment>());
        for item in items.iter() {
            match item {
                Segment::Variable(value) => tracer.value(*value),
                Segment::Text(text) => tracer.add_bytes(text.capacity()),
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
        tracer.add_bytes(self.variable.borrow().capacity());
        if let Some(value) = *self.fallback.borrow() {
            tracer.value(value);
        }
    }
}

pub fn new_keyword(cx: &mut Cx, value: &str) -> JsResult {
    cx.vm.add_external_bytes(value.len());
    cx.create("CSSKeywordValue", KeywordValue { value: RefCell::new(value.to_owned()) })
}

pub fn new_opaque(cx: &mut Cx, text: &str, property: Option<&str>) -> JsResult {
    cx.vm.add_external_bytes(text.len() + property.map_or(0, str::len));
    cx.create("CSSStyleValue", Opaque { text: text.to_owned(), property: property.map(str::to_owned) })
}

pub fn new_image(cx: &mut Cx, text: &str) -> JsResult {
    cx.vm.add_external_bytes(text.len());
    cx.create("CSSImageValue", ImageValue { text: text.to_owned() })
}

pub fn new_unparsed(cx: &mut Cx, parts: &[UnparsedPart]) -> JsResult {
    cx.vm.add_external_bytes(parts.len() * size_of::<Segment>());
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        items.push(part_to_segment(cx, part)?);
    }
    let bytes = items.iter().map(Segment::bytes).sum();
    if bytes > super::MAX_TEXT_BYTES {
        return cx.vm.throw_range("The CSS value is too large");
    }
    cx.create("CSSUnparsedValue", UnparsedValue { items: RefCell::new(items), text_bytes: Cell::new(bytes) })
}

fn part_to_segment(cx: &mut Cx, part: &UnparsedPart) -> JsResult<Segment> {
    match part {
        UnparsedPart::Text(text) => {
            cx.vm.add_external_bytes(text.len());
            Ok(Segment::Text(text.clone()))
        }
        UnparsedPart::Variable { name, fallback } => {
            let fallback = match fallback {
                Some(parts) => Some(new_unparsed(cx, parts)?),
                None => None,
            };
            cx.vm.add_external_bytes(name.len());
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

/// Whether a property accepts more than one value in a style map.
pub fn is_list_valued(name: &str) -> bool {
    matches!(
        name,
        "background-image"
            | "background-position"
            | "background-position-x"
            | "background-position-y"
            | "background-size"
            | "background-repeat"
            | "background-attachment"
            | "background-clip"
            | "background-origin"
            | "mask-image"
            | "mask-position"
            | "mask-size"
            | "mask-repeat"
            | "mask-origin"
            | "mask-clip"
            | "mask-composite"
            | "font-family"
            | "box-shadow"
    ) || name.starts_with("animation-")
        || name.starts_with("transition-")
}

pub(super) fn is_image_property(name: &str) -> bool {
    matches!(name, "background-image" | "border-image-source" | "list-style-image" | "mask-image")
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
                | "grid-gap"
                | "grid-template"
                | "flex-flow"
                | "font-variant"
                | "font-synthesis"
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

/// Whether a single word is an author's name or a color, for which level 1 has
/// no object, and not a keyword of the property.
fn is_opaque_word(name: &str, word: &str) -> bool {
    if is_wide_keyword(word) {
        return false;
    }
    let is = |keyword: &str| word.eq_ignore_ascii_case(keyword);
    match name {
        "font-family" => true,
        "will-change" => !is("auto"),
        "transition-property" | "counter-increment" | "counter-reset" | "counter-set" => !is("none"),
        "color" => !is("currentcolor"),
        _ => name.ends_with("-color") && !is("currentcolor") && !is("auto"),
    }
}

/// Whether the computed value always has a part for each side, corner or axis,
/// even if they are the same.
pub(super) fn computes_to_several(name: &str) -> bool {
    name.strip_prefix("border-").is_some_and(|own| {
        own.ends_with("-radius")
            || matches!(own, "image-slice" | "image-width" | "image-outset" | "image-repeat")
    })
}

/// The start and end of an item in a grid, whose numbers are not CSS numbers.
pub(super) fn is_grid_line(name: &str) -> bool {
    matches!(name, "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end")
}

/// Reify an already validated value. A computed value or an individual list
/// item need not be valid as a standalone specified declaration.
fn reify_one(cx: &mut Cx, property: &str, text: &str) -> JsResult {
    if property == "transform"
        && let Some(value) = transform::parse_transform_list(cx, text)?
    {
        return Ok(value);
    }
    // Level 1 has no position interface. Keep both coordinates together
    // and associated with the property, including each layer in a list.
    let opaque = if is_position_property(property) {
        text.contains(' ')
    } else {
        is_shorthand(property) || is_grid_line(property) && spook_css::parse_numeric_text(text).is_some()
    };
    if opaque {
        return new_opaque(cx, text, Some(property));
    }
    if let Some(ident) = spook_css::single_ident(text) {
        if is_opaque_word(property, &ident) {
            return new_opaque(cx, text, Some(property));
        }
        return new_keyword(cx, &ident);
    }
    if is_image_property(property) {
        return new_image(cx, text);
    }
    if let Some(expr) = spook_css::parse_numeric_text(text) {
        return numeric::from_math_expr(cx, &expr);
    }
    new_opaque(cx, text, Some(property))
}

/// Reifies a value or list of values for style maps and parse().
pub(super) fn reify(cx: &mut Cx, property: &str, text: &str, all: bool) -> JsResult<Vec<Value>> {
    if text.len() > super::MAX_TEXT_BYTES {
        return cx.vm.throw_range("The CSS value is too large");
    }
    let custom = property.starts_with("--");
    if custom || text.contains('(') {
        let Some(parts) = parse_unparsed(text) else {
            return cx.type_error("Invalid or deeply nested CSS value");
        };
        if custom || parts.iter().any(|part| matches!(part, UnparsedPart::Variable { .. })) {
            return Ok(vec![new_unparsed(cx, &parts)?]);
        }
    }
    if !is_list_valued(property) {
        return Ok(vec![reify_one(cx, property, text)?]);
    }
    let Some(pieces) = split_value_list(text, false) else {
        return cx.vm.throw_range("Too many CSS values");
    };
    let count = if all { pieces.len() } else { pieces.len().min(1) };
    let mut values = Vec::with_capacity(count);
    for piece in pieces.iter().take(count) {
        values.push(reify_one(cx, property, piece)?);
    }
    Ok(values)
}

const MAX_UNPARSED_DEPTH: usize = 32;

pub(super) fn unparsed_text(cx: &Cx, value: Value) -> Option<String> {
    let mut out = String::new();
    let mut remaining = MAX_COMPONENTS;
    write_unparsed(cx, value, &mut Vec::new(), &mut remaining, &mut out)?;
    Some(out)
}

fn write_unparsed(
    cx: &Cx,
    value: Value,
    path: &mut Vec<Value>,
    remaining: &mut usize,
    out: &mut String,
) -> Option<()> {
    // Only suppress a cycle on this path; a sibling can reuse the fallback.
    if path.contains(&value) {
        return Some(());
    }
    if path.len() > MAX_UNPARSED_DEPTH {
        return None;
    }
    path.push(value);
    let unparsed = cx.state_of::<UnparsedValue>(value)?;
    let mut previous_text = false;
    let items = unparsed.items.borrow();
    *remaining = remaining.checked_sub(items.len())?;
    for item in items.iter() {
        match item {
            Segment::Text(text) => {
                if previous_text && !previous_ends_space(out) && !text.starts_with(char::is_whitespace) {
                    out.push_str("/**/");
                }
                if out.len() + text.len() > super::MAX_TEXT_BYTES {
                    return None;
                }
                out.push_str(text);
                previous_text = true;
            }
            Segment::Variable(value) => {
                if previous_text && starts_ident_part(out) {
                    out.push_str("/**/");
                }
                let variable = cx.state_of::<VariableReference>(*value)?;
                out.push_str("var(");
                let name = variable.variable.borrow();
                if out.len() + name.len() > super::MAX_TEXT_BYTES {
                    return None;
                }
                out.push_str(&crate::cssom::css::escaped(&name));
                if let Some(fallback) = *variable.fallback.borrow() {
                    out.push(',');
                    write_unparsed(cx, fallback, path, remaining, out)?;
                }
                out.push(')');
                previous_text = false;
            }
        }
    }
    path.pop();
    (out.len() <= super::MAX_TEXT_BYTES).then_some(())
}

fn previous_ends_space(text: &str) -> bool {
    text.chars().last().is_some_and(char::is_whitespace)
}

fn starts_ident_part(text: &str) -> bool {
    text.chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

pub(super) fn property_argument(cx: &mut Cx) -> JsResult<String> {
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

fn parse_values(cx: &mut Cx, all: bool) -> JsResult<Vec<Value>> {
    let property = property_argument(cx)?;
    let text = cx.string(1)?;
    let Some(normalized) = specified_value(&property, &text) else {
        return cx.type_error("The value is not valid for this property");
    };
    if property.starts_with("--") {
        if text.is_empty() {
            return cx.type_error("A custom property needs a value");
        }
        return reify(cx, &property, &text, all);
    }
    reify(cx, &property, &normalized, all)
}

fn parse(cx: &mut Cx) -> JsResult {
    let values = parse_values(cx, false)?;
    Ok(values.first().copied().unwrap_or(Value::Undefined))
}

fn parse_all(cx: &mut Cx) -> JsResult {
    let values = parse_values(cx, true)?;
    Ok(cx.vm.new_array(values).into())
}

fn to_string(cx: &mut Cx) -> JsResult {
    let Some(text) = super::style_value_text(cx, cx.this) else {
        return cx.vm.throw_range("The CSS value is too large to serialize");
    };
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
    cx.vm.add_external_bytes(value.capacity());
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
    cx.vm.add_external_bytes(value.capacity());
    cx.state::<KeywordValue>()?.value.replace(value);
    Ok(Value::Undefined)
}

pub const CSSKEYWORD_VALUE: Interface = interface("CSSKeywordValue")
    .everywhere()
    .extends("CSSStyleValue")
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
    cx.vm.add_external_bytes(variable.capacity());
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
    cx.vm.add_external_bytes(variable.capacity());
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

fn segment(cx: &mut Cx, value: Value) -> JsResult<Segment> {
    if cx.is(value, "CSSVariableReferenceValue") {
        return Ok(Segment::Variable(value));
    }
    let text = cx.text(value)?;
    cx.vm.add_external_bytes(text.capacity());
    Ok(Segment::Text(text))
}

fn unparsed_construct(cx: &mut Cx) -> JsResult {
    let mut bytes = 0;
    let items = super::sequence(cx, 0, |cx, value| {
        let item = segment(cx, value)?;
        bytes += item.bytes();
        if bytes > super::MAX_TEXT_BYTES {
            return cx.vm.throw_range("The CSS value is too large");
        }
        Ok(item)
    })?;
    cx.vm.add_external_bytes(items.capacity() * size_of::<Segment>());
    cx.construct(UnparsedValue { items: RefCell::new(items), text_bytes: Cell::new(bytes) })
}

fn unparsed_length(cx: &mut Cx) -> JsResult {
    let length = cx.state::<UnparsedValue>()?.items.borrow().len();
    Ok((length as f64).into())
}

pub const CSSUNPARSED_VALUE: Interface = interface("CSSUnparsedValue")
    .everywhere()
    .extends("CSSStyleValue")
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
        let segment = segment(&mut cx, value)?;
        let mut items = state.items.borrow_mut();
        let index = index as usize;
        // String conversion may have run script and changed the same list.
        let bytes = state.text_bytes.get() - items.get(index).map_or(0, Segment::bytes) + segment.bytes();
        if bytes > super::MAX_TEXT_BYTES {
            drop(items);
            return cx.vm.throw_range("The CSS value is too large");
        }
        if index < items.len() {
            items[index] = segment;
        } else if index == items.len() && index < MAX_COMPONENTS {
            cx.vm.add_external_bytes(size_of::<Segment>());
            items.push(segment);
        } else {
            drop(items);
            return cx.vm.throw_range("The index is past the end");
        }
        state.text_bytes.set(bytes);
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, object: spook_js::ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: spook_js::ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let cx = Cx::new(vm, &world);
        let length =
            cx.state_of::<UnparsedValue>(object.into()).map_or(0, |state| state.items.borrow().len());
        Ok((0..length as u32).map(PropertyKey::Index).collect())
    }
}

pub const CSSIMAGE_VALUE: Interface = interface("CSSImageValue").everywhere().extends("CSSStyleValue");
