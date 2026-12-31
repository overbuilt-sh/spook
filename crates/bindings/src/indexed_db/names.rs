//! Lists of names: <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-domstringlist-interface>

use crate::webidl::Member::{ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_databases::Name;
use spook_js::{Flags, HostClass, JsResult, JsString, ObjectId, PropertyKey, Value, Vm};
use std::rc::Rc;

struct Names(Vec<Name>);

impl State for Names {}

pub fn text(cx: &mut Cx, name: &[u16]) -> Value {
    cx.vm.new_js_string(JsString::from_units(name))
}

pub fn units(cx: &mut Cx, value: Value) -> JsResult<Name> {
    Ok(cx.vm.to_js_string(value)?.to_units())
}

/// A string, or a list of them if `value` is one.
pub fn one_or_many(cx: &mut Cx, value: Value) -> JsResult<Result<Name, Vec<Name>>> {
    if value.is_object() && cx.vm.iterator_method(value)?.is_object() {
        let values = cx.vm.values_of(value)?;
        return Ok(Err(values.into_iter().map(|value| units(cx, value)).collect::<JsResult<_>>()?));
    }
    units(cx, value).map(Ok)
}

/// A sorted list of names: <https://w3c.github.io/IndexedDB/#sorted-name-list>
pub fn list(cx: &mut Cx, mut names: Vec<Name>) -> JsResult {
    names.sort_unstable();
    in_order(cx, names)
}

/// A list of names that stay as they are.
pub fn in_order(cx: &mut Cx, names: Vec<Name>) -> JsResult {
    cx.create("DOMStringList", Names(names))
}

pub const DOM_STRING_LIST: Interface =
    interface("DOMStringList").everywhere().class(|| Rc::new(Indexed)).members(&[
        Get("length", |cx| Ok(cx.state::<Names>()?.0.len().into())),
        Method("item", 1, |cx| {
            let (index, names) = (cx.ulong(0)? as usize, cx.state::<Names>()?);
            Ok(names.0.get(index).map_or(Value::Null, |name| text(cx, name)))
        }),
        Method("contains", 1, |cx| {
            let (name, names) = (units(cx, cx.arg(0))?, cx.state::<Names>()?);
            Ok(names.0.contains(&name).into())
        }),
        ArrayLike,
    ]);

struct Indexed;

fn names_of(vm: &mut Vm, object: ObjectId) -> Option<Rc<Names>> {
    let world = world_of(vm)?;
    Cx::new(vm, &world).state_of::<Names>(object.into())
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let name = names_of(vm, object).and_then(|names| names.0.get(index as usize).cloned());
        let value = name.map(|name| vm.new_js_string(JsString::from_units(&name)));
        Ok(value.map(|value| (value, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = names_of(vm, object).map_or(0, |names| names.0.len());
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}
