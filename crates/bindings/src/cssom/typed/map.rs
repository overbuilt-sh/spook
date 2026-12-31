//! StylePropertyMap and the StylePropertyMapReadOnly interface:
//! <https://drafts.css-houdini.org/css-typed-om-1/#the-stylepropertymap>

use super::numeric::{UnitValue, numeric_of, numeric_type};
use super::value::{
    computes_to_several, is_grid_line, is_image_property, is_list_valued, new_opaque, property_argument,
    reify,
};
use super::{opaque_property, style_value_text};
use crate::cssom::declaration::Declaration;
use crate::webidl::Member::{Get, IterableAt, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_css::typed::{MAX_COMPONENTS, is_position_property, specified_value};
use spook_css::{UnparsedPart, parse_unparsed};
use spook_js::{FastSet, JsResult, Value};

/// The StylePropertyMap of an element's inline style, cached on the element.
pub fn inline_style_map(cx: &mut Cx) -> JsResult {
    cx.cached("attributeStyleMap", |cx| {
        let element = cx.this;
        cx.create("StylePropertyMap", Declaration::new(element, None))
    })
}

/// The StylePropertyMap of a style rule, cached on the rule.
pub fn rule_style_map(cx: &mut Cx) -> JsResult {
    let rule = cx.this;
    cx.cached("styleMap", |cx| cx.create("StylePropertyMap", Declaration::new(rule, None)))
}

/// `element.computedStyleMap()`.
pub fn computed_style_map(cx: &mut Cx) -> JsResult {
    let element = cx.this;
    cx.cached("computedStyleMap", |cx| {
        cx.create("StylePropertyMapReadOnly", Declaration::new(element, Some(None)))
    })
}

fn declaration(cx: &mut Cx) -> JsResult<std::rc::Rc<Declaration>> {
    cx.state::<Declaration>()
}

pub(super) fn is_wide_keyword(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "revert-rule"
    )
}

fn has_variable(cx: &mut Cx, text: &str) -> JsResult<bool> {
    if !text.contains('(') {
        return Ok(false);
    }
    let Some(parts) = parse_unparsed(text) else {
        return cx.type_error("Invalid or deeply nested CSS value");
    };
    Ok(parts.iter().any(|part| matches!(part, UnparsedPart::Variable { .. })))
}

fn get_values(cx: &mut Cx, property: &str, all: bool) -> JsResult<Vec<Value>> {
    let decl = declaration(cx)?;
    let Some(text) = decl.map_value(cx, property) else { return Ok(Vec::new()) };
    if decl.is_computed() && computes_to_several(property) {
        return Ok(vec![new_opaque(cx, &text, Some(property))?]);
    }
    reify(cx, property, &text, all)
}

fn keys(cx: &mut Cx) -> JsResult<Vec<String>> {
    let decl = declaration(cx)?;
    let mut names = decl.map_names(cx);
    if decl.is_computed() {
        let group = |name: &str| name.bytes().take(2).take_while(|c| *c == b'-').count();
        names.sort_by(|a, b| group(a).cmp(&group(b)).then_with(|| a.encode_utf16().cmp(b.encode_utf16())));
    } else {
        // An explicit longhand can also appear through a shorthand.
        let mut seen = FastSet::default();
        names.retain(|name| seen.insert(name.clone()));
    }
    Ok(names)
}

fn size(cx: &mut Cx) -> JsResult {
    let count = keys(cx)?.len();
    Ok((count as f64).into())
}

fn get(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    let values = get_values(cx, &property, false)?;
    Ok(values.first().copied().unwrap_or(Value::Undefined))
}

fn get_all(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    let values = get_values(cx, &property, true)?;
    Ok(cx.vm.new_array(values).into())
}

fn has(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    Ok(declaration(cx)?.map_value(cx, &property).is_some().into())
}

fn pair_at(cx: &mut Cx, index: usize, key_only: bool) -> JsResult<Option<(Value, Value)>> {
    let names = keys(cx)?;
    let Some(name) = names.get(index) else { return Ok(None) };
    let value = if key_only {
        Value::Undefined
    } else {
        let values = get_values(cx, name, true)?;
        cx.vm.new_array(values).into()
    };
    Ok(Some((cx.vm.new_string(name), value)))
}

fn input_from(cx: &mut Cx, property: &str, arg: Value, in_list: bool) -> JsResult<String> {
    let typed = cx.is(arg, "CSSStyleValue");
    let text = if typed {
        // A single length or percentage can supply the horizontal
        // coordinate. A typed number, including zero, cannot.
        if is_position_property(property)
            && let Some(numeric) = numeric_of(cx, arg)
            && !numeric_type(cx, &numeric).is_some_and(|kind| kind.matches_length_percentage())
        {
            return cx.type_error("A coordinate must be a length or percentage");
        }
        if is_grid_line(property) && numeric_of(cx, arg).is_some() {
            return cx.type_error("A grid line cannot be a typed number");
        }
        if let Some(associated) = opaque_property(cx, arg)
            && associated != property
        {
            return cx.type_error("The value belongs to another property");
        }
        let Some(text) = style_value_text(cx, arg) else {
            return cx.vm.throw_range("The CSS value is too large to serialize");
        };
        text
    } else {
        cx.text(arg)?
    };
    if text.len() > super::MAX_TEXT_BYTES {
        return cx.vm.throw_range("The CSS value is too large");
    }
    let variable = has_variable(cx, &text)?;
    if in_list && (variable || is_wide_keyword(&text)) {
        return cx.type_error("Variables and CSS-wide keywords must stand alone");
    }
    if typed {
        let unparsed = cx.is(arg, "CSSUnparsedValue");
        if property.starts_with("--") {
            if !(unparsed || cx.is(arg, "CSSKeywordValue") && is_wide_keyword(&text)) {
                return cx.type_error("A custom property needs an unparsed value");
            }
        } else if unparsed && !variable
            || cx.is(arg, "CSSImageValue") && !is_image_property(property)
            || cx.is(arg, "CSSTransformValue") && property != "transform"
        {
            return cx.type_error("The type does not match the property");
        }
    }
    let normalized = match specified_value(property, &text) {
        Some(value) => value,
        // A typed number can be outside a property's literal range or not be
        // whole. A calculation still has to match the property's grammar.
        None if cx.state_of::<UnitValue>(arg).is_some() => {
            let Some(value) = specified_value(property, &format!("calc({text})")) else {
                return cx.type_error("The unit is not valid for this property");
            };
            value
        }
        None => return cx.type_error("The value is not valid for this property"),
    };
    // Unitless CSS zero can have a length in a string. A CSS.number(0)
    // already has a type and cannot be reinterpreted as CSS.px(0).
    if typed && text == "0" && normalized == "0px" {
        return cx.type_error("A number cannot be used as a length");
    }
    Ok(normalized)
}

/// What goes between the values of a property that takes several.
fn separator_of(property: &str) -> Option<&'static str> {
    match property {
        "filter" | "backdrop-filter" => Some(" "),
        _ => is_list_valued(property).then_some(", "),
    }
}

fn set(cx: &mut Cx) -> JsResult {
    write(cx, false)
}

fn append(cx: &mut Cx) -> JsResult {
    write(cx, true)
}

fn write(cx: &mut Cx, append: bool) -> JsResult {
    let property = property_argument(cx)?;
    let decl = declaration(cx)?;
    let count = cx.arg_count().saturating_sub(1);
    let in_list = append || count > 1;
    let separator = separator_of(&property);
    if in_list && separator.is_none() {
        return cx.type_error("The property is not list-valued");
    }
    let separator = separator.unwrap_or_default();
    if count == 0 {
        return if append { Ok(Value::Undefined) } else { cx.type_error("Expected a value") };
    }
    if count > MAX_COMPONENTS {
        return cx.vm.throw_range("Too many CSS values");
    }
    let mut text = String::new();
    for index in 1..cx.arg_count() {
        let value = input_from(cx, &property, cx.arg(index), in_list)?;
        if index > 1 {
            text.push_str(separator);
        }
        if text.len() + value.len() > super::MAX_TEXT_BYTES {
            return cx.vm.throw_range("The CSS value is too large");
        }
        text.push_str(&value);
    }
    // Conversion can run script and change the property. Use the latest
    // declaration and validate the complete list before making one write.
    if append && let Some(old) = decl.map_value(cx, &property) {
        if is_wide_keyword(&old) || has_variable(cx, &old)? {
            return cx.type_error("Cannot append to a variable or CSS-wide keyword");
        }
        if old.len() + separator.len() + text.len() > super::MAX_TEXT_BYTES {
            return cx.vm.throw_range("The CSS value is too large");
        }
        text = format!("{old}{separator}{text}");
    }
    if in_list && specified_value(&property, &text).is_none() {
        return cx.type_error("The values are not valid for this property");
    }
    // Empty custom declarations are present; set(..., "") would delete one.
    if text.is_empty() && property.starts_with("--") {
        text.push(' ');
    }
    decl.set(cx, &property, &text, false)?;
    Ok(Value::Undefined)
}

fn delete(cx: &mut Cx) -> JsResult {
    let property = property_argument(cx)?;
    let decl = declaration(cx)?;
    decl.set(cx, &property, "", false)?;
    Ok(Value::Undefined)
}

fn clear(cx: &mut Cx) -> JsResult {
    declaration(cx)?.clear(cx)?;
    Ok(Value::Undefined)
}

pub const STYLE_PROPERTY_MAP_READ_ONLY: Interface =
    interface("StylePropertyMapReadOnly").everywhere().members(&[
        Get("size", size),
        Method("get", 1, get),
        Method("getAll", 1, get_all),
        Method("has", 1, has),
        IterableAt(pair_at),
    ]);

pub const STYLE_PROPERTY_MAP: Interface =
    interface("StylePropertyMap").extends("StylePropertyMapReadOnly").members(&[
        Method("set", 1, set),
        Method("append", 1, append),
        Method("delete", 1, delete),
        Method("clear", 0, clear),
    ]);
