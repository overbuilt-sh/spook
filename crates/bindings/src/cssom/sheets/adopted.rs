//! `adoptedStyleSheets`:
//! <https://drafts.csswg.org/cssom/#extensions-to-the-document-or-shadow-root-interface>
//!
//! It is an observable array, which is a proxy around an array that checks
//! what comes in: <https://webidl.spec.whatwg.org/#idl-observable-array>

use super::sheet::SheetObject;
use crate::webidl::{Cx, world_of};
use spook_dom::NodeId;
use spook_js::{JsResult, ObjectId, PropertyKey, Value};

pub fn adopted(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    cx.cached("adoptedStyleSheets", |cx| {
        let array: Value = cx.vm.new_array(Vec::new()).into();
        cx.set_cached("adoptedTarget", array);
        let handler = cx.vm.new_object();
        trap(cx, handler, "defineProperty", root, define);
        trap(cx, handler, "deleteProperty", root, delete);
        trap(cx, handler, "preventExtensions", root, |_, _| Ok(Value::FALSE));
        let proxy = cx.vm.builtin("Proxy")?;
        cx.vm.construct_object(proxy, &[array, handler.into()])
    })
}

/// Assigning puts other sheets into the same array.
pub fn set_adopted(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let sheets = cx.vm.values_of(cx.arg(0))?;
    for sheet in &sheets {
        check(cx, root, *sheet)?;
    }
    adopted(cx)?;
    let array = cx.cached("adoptedTarget", |_| Ok(Value::Null))?;
    let Value::Object(array) = array else { return Ok(Value::Undefined) };
    set_length(cx, array, 0)?;
    for (index, sheet) in sheets.into_iter().enumerate() {
        cx.vm.set(array, PropertyKey::Index(index as u32), sheet)?;
    }
    sync(cx, root, array)?;
    Ok(Value::Undefined)
}

fn trap(cx: &mut Cx, handler: ObjectId, name: &str, root: NodeId, run: fn(&mut Cx, NodeId) -> JsResult) {
    let function = cx.vm.new_function_from(name, 0, move |vm, call| {
        let Some(world) = world_of(vm) else { return Ok(Value::FALSE) };
        let mut cx = Cx::new(vm, &world);
        cx.call = Some(*call);
        run(&mut cx, root)
    });
    cx.put(handler, name, function.into());
}

fn check(cx: &mut Cx, root: NodeId, value: Value) -> JsResult<()> {
    let Some(state) = cx.state_of::<SheetObject>(value) else {
        return cx.type_error("The value is not a CSSStyleSheet");
    };
    let owner = cx.world.document.borrow().owner(root);
    if state.sheet.constructor != Some(owner) {
        return cx
            .throw("NotAllowedError", "Only style sheets made by scripts of the document can be adopted");
    }
    Ok(())
}

fn length(cx: &mut Cx, array: ObjectId) -> JsResult<u32> {
    let key = cx.vm.key("length");
    let length = cx.vm.get(array, key)?;
    Ok(if let Value::Number(length) = length { length as u32 } else { 0 })
}

fn set_length(cx: &mut Cx, array: ObjectId, length: u32) -> JsResult<()> {
    let key = cx.vm.key("length");
    cx.vm.set(array, key, length.into())?;
    Ok(())
}

/// Tells the engine what is in the array.
fn sync(cx: &mut Cx, root: NodeId, array: ObjectId) -> JsResult<()> {
    let mut sheets = Vec::new();
    for index in 0..length(cx, array)? {
        let value = cx.vm.get(array, PropertyKey::Index(index))?;
        sheets.extend(cx.state_of::<SheetObject>(value).map(|state| state.sheet.clone()));
    }
    cx.view_of(root).adopt_sheets(root, sheets);
    Ok(())
}

/// The property that a trap is for, or `None` for a symbol.
fn property(cx: &mut Cx) -> JsResult<Option<PropertyKey>> {
    let key = cx.arg(1);
    if let Value::Symbol(_) = key {
        return Ok(None);
    }
    let name = cx.text(key)?;
    Ok(Some(cx.vm.key(&name)))
}

/// What happens to properties that the array does not check.
fn reflect(cx: &mut Cx, method: &str) -> JsResult {
    let function = cx.vm.builtin(&format!("Reflect.{method}"))?;
    let arguments = cx.args();
    cx.vm.call(function, Value::Undefined, &arguments)
}

fn define(cx: &mut Cx, root: NodeId) -> JsResult {
    let (Value::Object(array), Value::Object(descriptor)) = (cx.arg(0), cx.arg(2)) else {
        return Ok(Value::FALSE);
    };
    let is_length = |cx: &mut Cx, key| cx.vm.key("length") == key;
    let key = match property(cx)? {
        Some(key) if matches!(key, PropertyKey::Index(_)) || is_length(cx, key) => key,
        _ => return reflect(cx, "defineProperty"),
    };
    let name = cx.vm.key("value");
    if cx.vm.get(descriptor, name)? == Value::Undefined {
        return Ok(Value::FALSE);
    }
    let value = cx.vm.get(descriptor, name)?;
    if let PropertyKey::Index(index) = key {
        if index > length(cx, array)? {
            return Ok(Value::FALSE);
        }
        check(cx, root, value)?;
        cx.vm.set(array, key, value)?;
    } else {
        let wanted = cx.vm.to_number(value)?;
        if wanted.fract() != 0.0 || wanted < 0.0 {
            let kind = cx.vm.new_error_named("RangeError", "The length is not valid");
            return Err(spook_js::Error::Exception(kind.into()));
        }
        if wanted > f64::from(length(cx, array)?) {
            return Ok(Value::FALSE);
        }
        set_length(cx, array, wanted as u32)?;
    }
    sync(cx, root, array)?;
    Ok(Value::TRUE)
}

fn delete(cx: &mut Cx, root: NodeId) -> JsResult {
    let Value::Object(array) = cx.arg(0) else { return Ok(Value::FALSE) };
    let Some(PropertyKey::Index(index)) = property(cx)? else { return reflect(cx, "deleteProperty") };
    let count = length(cx, array)?;
    if index + 1 != count {
        return Ok((index >= count).into());
    }
    set_length(cx, array, index)?;
    sync(cx, root, array)?;
    Ok(Value::TRUE)
}
