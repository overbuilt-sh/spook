//! Path data as objects: <https://svgwg.org/specs/paths/#InterfaceSVGPathData>

use super::float;
use crate::dom::mutation;
use crate::webidl::Cx;
use spook_css::path::{Segment, segments, text};
use spook_js::{JsResult, Value};
use spook_svg::{normalized, segment_at as find_segment};

fn data(cx: &mut Cx) -> JsResult<String> {
    let node = cx.this_node()?;
    Ok(mutation::attr(cx, node, "d").unwrap_or_default())
}

fn object(cx: &mut Cx, segment: Segment) -> JsResult {
    let command = cx.new_string(&char::from(segment.command).to_string())?;
    let numbers = segment.values().iter().map(|n| f64::from(*n).into()).collect();
    let numbers = cx.vm.new_array(numbers);
    let object = cx.vm.new_object();
    for (name, value) in [("type", command), ("values", numbers.into())] {
        let key = cx.vm.key(name);
        cx.vm.set(object, key, value)?;
    }
    Ok(object.into())
}

pub fn get(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let normalize = cx.member_bool(options, "normalize")?;
    let data = data(cx)?;
    let list = if normalize { normalized(&data) } else { segments(&data).collect() };
    let mut objects = Vec::with_capacity(list.len());
    for segment in list {
        objects.push(object(cx, segment)?);
    }
    Ok(cx.vm.new_array(objects).into())
}

/// A `sequence` of another object. Strings are not one.
fn sequence(cx: &mut Cx, value: Value) -> JsResult<Vec<Value>> {
    if value.as_object().is_none() {
        return cx.type_error("The value is not a sequence");
    }
    cx.vm.values_of(value)
}

pub fn set(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    // Everything is read before anything is checked.
    let mut read = Vec::new();
    for item in sequence(cx, cx.arg(0))? {
        let Some(item) = item.as_object() else { return cx.type_error("The segment is not an object") };
        let (Some(command), Some(values)) =
            (cx.member(Some(item), "type")?, cx.member(Some(item), "values")?)
        else {
            return cx.type_error("The segment has no type or no values");
        };
        let command = cx.text(command)?;
        let mut numbers = Vec::new();
        for value in sequence(cx, values)? {
            numbers.push(cx.vm.to_number(value)? as f32);
        }
        read.push((command, numbers));
    }
    let mut list: Vec<Segment> = Vec::new();
    for (command, numbers) in read {
        let [command] = command.as_bytes() else { break };
        let segment = Segment::new(*command, &numbers);
        match segment.filter(|s| !list.is_empty() || s.command.eq_ignore_ascii_case(&b'M')) {
            Some(segment) => list.push(segment),
            None => break,
        }
    }
    if list.is_empty() {
        mutation::remove_attr(cx, node, "d");
    } else {
        mutation::set_attr(cx, node, "d", &text(&list));
    }
    Ok(Value::Undefined)
}

pub fn segment_at(cx: &mut Cx) -> JsResult {
    let distance = float(cx, 0)?;
    match find_segment(&data(cx)?, distance) {
        Some(segment) => object(cx, segment),
        None => Ok(Value::Null),
    }
}
