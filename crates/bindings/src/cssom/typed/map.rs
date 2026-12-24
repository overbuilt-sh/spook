//! StylePropertyMap and the StylePropertyMapReadOnly interface:
//! <https://drafts.css-houdini.org/css-typed-om-1/#the-stylepropertymap>

use super::value::{is_custom_name, is_list_valued, new_opaque, parse_property_values};
use super::{opaque_property, style_value_text};
use crate::cssom::declaration::Declaration;
use crate::webidl::Member::{Get, Iterable, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_css::{DeclarationText, UnparsedPart, parse_unparsed, value_text};
use spook_js::{JsResult, Value};

/// The StylePropertyMap of an element's inline style, cached on the element.
pub fn inline_style_map(cx: &mut Cx) -> JsResult {
    cx.cached("attributeStyleMap", |cx| {
        let element = cx.this;
        cx.create("StylePropertyMap", Declaration { element, computed: None })
    })
}

/// The StylePropertyMap of a style rule, cached on the rule.
pub fn rule_style_map(cx: &mut Cx) -> JsResult {
    let rule = cx.this;
    cx.cached("styleMap", |cx| cx.create("StylePropertyMap", Declaration { element: rule, computed: None }))
}

/// `element.computedStyleMap()`.
pub fn computed_style_map(cx: &mut Cx) -> JsResult {
    let element = cx.this;
    cx.cached("computedStyleMap", |cx| {
        cx.create("StylePropertyMapReadOnly", Declaration { element, computed: Some(None) })
    })
}

fn declaration(cx: &mut Cx) -> JsResult<std::rc::Rc<Declaration>> {
    cx.state::<Declaration>()
}

fn map_property(cx: &mut Cx, index: usize) -> JsResult<String> {
    let name = cx.string(index)?;
    if name.starts_with("--") {
        if !is_custom_name(&name) {
            return cx.type_error("Not a CSS property");
        }
        return Ok(name);
    }
    let lower = name.to_ascii_lowercase();
    if !spook_css::is_property(&lower) {
        return cx.type_error("Not a CSS property");
    }
    Ok(lower)
}

fn is_wide_keyword(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

fn has_variable(text: &str) -> bool {
    parse_unparsed(text)
        .is_some_and(|parts| parts.iter().any(|part| matches!(part, UnparsedPart::Variable { .. })))
}

fn entry_text(cx: &mut Cx, decl: &Declaration, property: &str) -> JsResult<Option<String>> {
    if decl.computed.is_none() {
        let list = decl.list(cx);
        return Ok(list.iter().rev().find(|entry| entry.name == property).map(|entry| entry.value.clone()));
    }
    if property.starts_with("--") && !decl.names(cx).contains(&property.to_owned()) {
        return Ok(None);
    }
    let node = cx.node_of(decl.element);
    let value = node.and_then(|node| cx.view_of(node).computed_style_text(node, None, property));
    Ok(Some(value.unwrap_or_default()))
}

fn get_values(cx: &mut Cx, property: &str) -> JsResult<Vec<Value>> {
    let decl = declaration(cx)?;
    let Some(text) = entry_text(cx, &decl, property)? else { return Ok(Vec::new()) };
    if text.is_empty() && !property.starts_with("--") {
        return Ok(vec![new_opaque(cx, "", Some(property))?]);
    }
    parse_property_values(cx, property, &text, true)
}

fn keys(cx: &mut Cx) -> JsResult<Vec<String>> {
    let decl = declaration(cx)?;
    if decl.computed.is_none() {
        return Ok(decl.list(cx).into_iter().map(|entry| entry.name).collect());
    }
    let mut names = decl.names(cx);
    names.sort_by_key(|name| {
        let group = if name.starts_with("--") {
            2
        } else if name.starts_with('-') {
            1
        } else {
            0
        };
        (group, name.encode_utf16().collect::<Vec<_>>())
    });
    Ok(names)
}

fn size(cx: &mut Cx) -> JsResult {
    let count = keys(cx)?.len();
    Ok((count as f64).into())
}

fn get(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    let values = get_values(cx, &property)?;
    Ok(values.first().copied().unwrap_or(Value::Undefined))
}

fn get_all(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    let values = get_values(cx, &property)?;
    Ok(cx.vm.new_array(values).into())
}

fn has(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    let decl = declaration(cx)?;
    if decl.computed.is_none() {
        let list = decl.list(cx);
        return Ok(list.iter().any(|entry| entry.name == property).into());
    }
    if property.starts_with("--") {
        return Ok(decl.names(cx).contains(&property).into());
    }
    Ok(Value::TRUE)
}

fn pairs(cx: &mut Cx) -> JsResult<Vec<(Value, Value)>> {
    let names = keys(cx)?;
    let mut result = Vec::with_capacity(names.len());
    for name in names {
        let values = get_values(cx, &name)?;
        let array: Value = cx.vm.new_array(values).into();
        let key = cx.vm.new_string(&name);
        result.push((key, array));
    }
    Ok(result)
}

struct Input {
    text: String,
    unparsed: bool,
}

fn input_from(cx: &mut Cx, property: &str, arg: Value) -> JsResult<Input> {
    if arg.is_object() && cx.is(arg, "CSSStyleValue") {
        if let Some(associated) = opaque_property(cx, arg)
            && associated != property
        {
            return cx.type_error("The value belongs to another property");
        }
        let Some(text) = style_value_text(cx, arg) else {
            return cx.type_error("Unsupported CSSStyleValue");
        };
        let is_unparsed = cx.is(arg, "CSSUnparsedValue") || has_variable(&text);
        return Ok(Input { text, unparsed: is_unparsed });
    }
    let text = cx.text(arg)?;
    let unparsed = has_variable(&text);
    Ok(Input { text, unparsed })
}

fn separator(property: &str) -> &'static str {
    if matches!(property, "filter" | "backdrop-filter") { " " } else { ", " }
}

fn set(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    let decl = declaration(cx)?;
    let count = cx.arg_count().saturating_sub(1);
    if count == 0 {
        decl.set(cx, &property, "", false)?;
        return Ok(Value::Undefined);
    }
    if property.starts_with("--") && count > 1 {
        return cx.type_error("A custom property takes one value");
    }
    if count > 1 && !is_list_valued(&property) {
        return cx.type_error("The property is not list-valued");
    }
    let mut inputs = Vec::with_capacity(count);
    for index in 1..cx.arg_count() {
        let arg = cx.arg(index);
        inputs.push(input_from(cx, &property, arg)?);
    }
    if count >= 2 && inputs.iter().any(|input| input.unparsed) {
        return cx.type_error("A var() cannot be one of several values");
    }
    let text = if property.starts_with("--") {
        inputs.remove(0).text
    } else if count == 1 {
        let input = inputs.remove(0);
        match value_text(&property, &input.text) {
            Some(normalized) => normalized,
            None => return cx.type_error("The value is not valid for this property"),
        }
    } else {
        for input in &inputs {
            if is_wide_keyword(&input.text) || value_text(&property, &input.text).is_none() {
                return cx.type_error("The value is not valid for this property");
            }
        }
        let joined =
            inputs.iter().map(|input| input.text.as_str()).collect::<Vec<_>>().join(separator(&property));
        match value_text(&property, &joined) {
            Some(normalized) => normalized,
            None => return cx.type_error("The values are not valid for this property"),
        }
    };
    if property.starts_with("--") {
        let Some(normalized) = value_text(&property, &text) else {
            return cx.type_error("The value is not valid for this property");
        };
        decl.set(cx, &property, &normalized, false)?;
    } else {
        decl.set(cx, &property, &text, false)?;
    }
    Ok(Value::Undefined)
}

fn append(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    if property.starts_with("--") || !is_list_valued(&property) {
        return cx.type_error("The property is not list-valued");
    }
    let count = cx.arg_count().saturating_sub(1);
    if count == 0 {
        return Ok(Value::Undefined);
    }
    let decl = declaration(cx)?;
    let list = decl.list(cx);
    let existing = list.iter().rev().find(|entry| entry.name == property).map(|entry| entry.value.clone());
    if let Some(existing) = &existing
        && is_wide_keyword(existing)
    {
        return cx.type_error("Cannot append to a CSS-wide keyword");
    }
    let mut inputs = Vec::with_capacity(count);
    for index in 1..cx.arg_count() {
        let arg = cx.arg(index);
        let input = input_from(cx, &property, arg)?;
        if input.unparsed || cx.is(arg, "CSSUnparsedValue") {
            return cx.type_error("Append does not accept var() references");
        }
        if is_wide_keyword(&input.text) || value_text(&property, &input.text).is_none() {
            return cx.type_error("The value is not valid for this property");
        }
        inputs.push(input);
    }
    let new_text =
        inputs.iter().map(|input| input.text.as_str()).collect::<Vec<_>>().join(separator(&property));
    let combined = match existing.filter(|value| !value.is_empty()) {
        Some(existing) => format!("{existing}{}{new_text}", separator(&property)),
        None => new_text,
    };
    let Some(normalized) = value_text(&property, &combined) else {
        return cx.type_error("The values are not valid for this property");
    };
    decl.set(cx, &property, &normalized, false)?;
    Ok(Value::Undefined)
}

fn delete(cx: &mut Cx) -> JsResult {
    let property = map_property(cx, 0)?;
    let decl = declaration(cx)?;
    decl.set(cx, &property, "", false)?;
    Ok(Value::Undefined)
}

fn clear(cx: &mut Cx) -> JsResult {
    let decl = declaration(cx)?;
    if !decl.list(cx).is_empty() {
        let empty: Vec<DeclarationText> = Vec::new();
        decl.write(cx, &empty);
    }
    Ok(Value::Undefined)
}

pub const STYLE_PROPERTY_MAP_READ_ONLY: Interface =
    interface("StylePropertyMapReadOnly").everywhere().members(&[
        Get("size", size),
        Method("get", 1, get),
        Method("getAll", 1, get_all),
        Method("has", 1, has),
        Iterable(pairs),
    ]);

pub const STYLE_PROPERTY_MAP: Interface =
    interface("StylePropertyMap").extends("StylePropertyMapReadOnly").members(&[
        Method("set", 1, set),
        Method("append", 1, append),
        Method("delete", 1, delete),
        Method("clear", 0, clear),
    ]);
