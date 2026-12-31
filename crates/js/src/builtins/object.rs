use super::*;
use crate::vm::{Descriptor, PreferredType, Slot};

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.intrinsics().object_prototype;
    let object = vm.constructor("Object", 1, construct, prototype);
    vm.methods(
        object,
        &[
            ("assign", 2, assign),
            ("create", 2, create),
            ("defineProperties", 2, define_properties),
            ("defineProperty", 3, define_property),
            ("entries", 1, |vm, call| enumerate(vm, call, true, true)),
            ("freeze", 1, |vm, call| set_integrity(vm, call, true)),
            ("fromEntries", 1, from_entries),
            ("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
            ("getOwnPropertyDescriptors", 1, get_own_property_descriptors),
            ("getOwnPropertyNames", 1, |vm, call| own_keys(vm, call, false)),
            ("getOwnPropertySymbols", 1, |vm, call| own_keys(vm, call, true)),
            ("getPrototypeOf", 1, get_prototype_of),
            ("groupBy", 2, group_by),
            ("hasOwn", 2, |vm, call| {
                let object = vm.to_object(call.arg(vm, 0))?;
                let key = vm.to_property_key(call.arg(vm, 1))?;
                Ok(vm.get_own_property(object, key)?.is_some().into())
            }),
            ("is", 2, |vm, call| {
                let (a, b) = (call.arg(vm, 0), call.arg(vm, 1));
                Ok(vm.same_value(a, b).into())
            }),
            ("isExtensible", 1, |vm, call| match call.arg(vm, 0) {
                Value::Object(object) => Ok(vm.is_extensible(object)?.into()),
                _ => Ok(Value::FALSE),
            }),
            ("isFrozen", 1, |vm, call| test_integrity(vm, call, true)),
            ("isSealed", 1, |vm, call| test_integrity(vm, call, false)),
            ("keys", 1, |vm, call| enumerate(vm, call, true, false)),
            ("preventExtensions", 1, prevent_extensions),
            ("seal", 1, |vm, call| set_integrity(vm, call, false)),
            ("setPrototypeOf", 2, set_prototype_of),
            ("values", 1, |vm, call| enumerate(vm, call, false, true)),
        ],
    );
    vm.methods(
        prototype,
        &[
            ("hasOwnProperty", 1, |vm, call| {
                let key = vm.to_property_key(call.arg(vm, 0))?;
                let object = vm.to_object(call.this())?;
                Ok(vm.get_own_property(object, key)?.is_some().into())
            }),
            ("isPrototypeOf", 1, is_prototype_of),
            ("propertyIsEnumerable", 1, |vm, call| {
                let key = vm.to_property_key(call.arg(vm, 0))?;
                let object = vm.to_object(call.this())?;
                Ok(vm.get_own_property(object, key)?.is_some_and(|p| p.flags.enumerable()).into())
            }),
            ("toLocaleString", 0, |vm, call| {
                let name = vm.names.to_string;
                vm.invoke(call.this(), name, &[])
            }),
            ("valueOf", 0, |vm, call| Ok(vm.to_object(call.this())?.into())),
            ("__defineGetter__", 2, |vm, call| define_accessor(vm, call, true)),
            ("__defineSetter__", 2, |vm, call| define_accessor(vm, call, false)),
            ("__lookupGetter__", 1, |vm, call| lookup_accessor(vm, call, true)),
            ("__lookupSetter__", 1, |vm, call| lookup_accessor(vm, call, false)),
        ],
    );
    let to_string = vm.method(prototype, "toString", 0, to_string);
    vm.getter(prototype, "__proto__", |vm, call| {
        let object = vm.to_object(call.this())?;
        Ok(vm.get_prototype_of(object)?.into())
    });
    vm.setter(prototype, "__proto__", set_proto);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.object = object;
    intrinsics.object_to_string = to_string;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    if call.is_construct() && call.new_target() != Value::Object(call.callee) {
        return Ok(vm.create_from(call.new_target(), |i| i.object_prototype, Kind::Ordinary)?.into());
    }
    let value = call.arg(vm, 0);
    if value.is_nullish() {
        return Ok(vm.new_object().into());
    }
    Ok(vm.to_object(value)?.into())
}

fn assign(vm: &mut Vm, call: &Call) -> JsResult {
    let target = vm.to_object(call.arg(vm, 0))?;
    for index in 1..call.len() {
        let source = call.arg(vm, index);
        if source.is_nullish() {
            continue;
        }
        let source = vm.to_object(source)?;
        if let Some(names) = vm.plain_names(source) {
            let shape = vm.heap[source].shape;
            for (name, slot) in names {
                vm.tick()?;
                let data = &vm.heap[source];
                let value = if data.shape == shape && !data.slots[slot].is_empty() {
                    data.slots[slot].get()
                } else if vm.get_own_property(source, name.into())?.is_some_and(|p| p.flags.enumerable()) {
                    // A setter of the target changed the source.
                    vm.get(source, name)?
                } else {
                    continue;
                };
                vm.set_known(target, name, value)?;
            }
            continue;
        }
        for key in vm.own_keys(source)? {
            vm.tick()?;
            if vm.get_own_property(source, key)?.is_some_and(|p| p.flags.enumerable()) {
                let value = vm.get(source, key)?;
                vm.set(target, key, value)?;
            }
        }
    }
    Ok(target.into())
}

fn create(vm: &mut Vm, call: &Call) -> JsResult {
    let prototype = match call.arg(vm, 0) {
        Value::Object(prototype) => Some(prototype),
        Value::Null => None,
        _ => return vm.throw_type("Object prototype may only be an Object or null"),
    };
    let object = vm.heap.new_object(prototype, Kind::Ordinary);
    let properties = call.arg(vm, 1);
    if !properties.is_undefined() {
        define_all(vm, object, properties)?;
    }
    Ok(object.into())
}

fn define_all(vm: &mut Vm, object: ObjectId, properties: Value) -> JsResult<()> {
    let properties = vm.to_object(properties)?;
    let mut descriptors = Vec::new();
    for key in vm.own_keys(properties)? {
        if vm.get_own_property(properties, key)?.is_some_and(|p| p.flags.enumerable()) {
            let value = vm.get(properties, key)?;
            descriptors.push((key, vm.to_descriptor(value)?));
        }
    }
    for (key, descriptor) in descriptors {
        vm.define_or_throw(object, key, descriptor)?;
    }
    Ok(())
}

fn define_properties(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(object) = call.arg(vm, 0) else {
        return vm.throw_type("Object.defineProperties called on non-object");
    };
    define_all(vm, object, call.arg(vm, 1))?;
    Ok(object.into())
}

fn define_property(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(object) = call.arg(vm, 0) else {
        return vm.throw_type("Object.defineProperty called on non-object");
    };
    let key = vm.to_property_key(call.arg(vm, 1))?;
    let descriptor = vm.to_descriptor(call.arg(vm, 2))?;
    vm.define_or_throw(object, key, descriptor)?;
    Ok(object.into())
}

/// `EnumerableOwnProperties` as an array.
fn enumerate(vm: &mut Vm, call: &Call, with_keys: bool, with_values: bool) -> JsResult {
    let object = vm.to_object(call.arg(vm, 0))?;
    let mut list = Vec::new();
    if let Some(names) = vm.plain_names(object) {
        list.reserve(names.len());
        for (name, slot) in names {
            vm.tick()?;
            let value = vm.heap[object].slots[slot].get();
            list.push(match (with_keys, with_values) {
                (true, false) => vm.heap.key_value(name.into()),
                (false, _) => value,
                (true, true) => {
                    let name = vm.heap.key_value(name.into());
                    vm.new_array(vec![name, value]).into()
                }
            });
        }
        return Ok(vm.new_array(list).into());
    }
    for key in vm.own_keys(object)? {
        vm.tick()?;
        if vm.heap.is_symbol(key) || !vm.get_own_property(object, key)?.is_some_and(|p| p.flags.enumerable())
        {
            continue;
        }
        let name = vm.heap.key_value(key);
        let item = match (with_keys, with_values) {
            (true, false) => name,
            (false, _) => vm.get(object, key)?,
            (true, true) => {
                let value = vm.get(object, key)?;
                vm.new_array(vec![name, value]).into()
            }
        };
        list.push(item);
    }
    Ok(vm.new_array(list).into())
}

fn set_integrity(vm: &mut Vm, call: &Call, frozen: bool) -> JsResult {
    let value = call.arg(vm, 0);
    if let Value::Object(object) = value
        && !vm.set_integrity(object, frozen)?
    {
        return vm.throw_type(if frozen { "Cannot freeze" } else { "Cannot seal" });
    }
    Ok(value)
}

fn test_integrity(vm: &mut Vm, call: &Call, frozen: bool) -> JsResult {
    match call.arg(vm, 0) {
        Value::Object(object) => Ok(vm.test_integrity(object, frozen)?.into()),
        _ => Ok(Value::TRUE),
    }
}

fn prevent_extensions(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    if let Value::Object(object) = value
        && !vm.prevent_extensions(object)?
    {
        return vm.throw_type("Cannot prevent extensions");
    }
    Ok(value)
}

fn from_entries(vm: &mut Vm, call: &Call) -> JsResult {
    let iterable = call.arg(vm, 0);
    if iterable.is_nullish() {
        let what = vm.describe(iterable);
        return vm.throw_type(&format!("{what} is not iterable"));
    }
    let object = vm.new_object();
    let record = vm.get_iterator(iterable)?;
    vm.iterate(record, |vm, entry| {
        let (key, value) = vm.entry_parts(entry)?;
        let key = vm.to_property_key(key)?;
        vm.create_property_or_throw(object, key, value)
    })?;
    Ok(object.into())
}

impl Vm {
    /// The two items of an entry such as those of a `Map`.
    pub(super) fn entry_parts(&mut self, entry: Value) -> JsResult<(Value, Value)> {
        let Value::Object(entry) = entry else {
            let what = self.describe(entry);
            return self.throw_type(&format!("Iterator value {what} is not an entry object"));
        };
        Ok((self.get(entry, 0)?, self.get(entry, 1)?))
    }

    /// `GroupBy`. Keys are compared with SameValueZero, or are property keys.
    pub(super) fn group(
        &mut self,
        items: Value,
        callback: Value,
        as_properties: bool,
    ) -> JsResult<Vec<(Value, Vec<Value>)>> {
        if items.is_nullish() {
            return self.throw_type("Cannot group undefined or null");
        }
        self.require_callable(callback)?;
        let record = self.get_iterator(items)?;
        let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
        let mut index = crate::hash::FastMap::default();
        let mut count = 0usize;
        self.iterate(record, |vm, value| {
            let key = vm.call(callback, Value::Undefined, &[value, Value::from(count)])?;
            let key = if as_properties {
                let key = vm.to_property_key(key)?;
                vm.heap.key_value(key)
            } else {
                key
            };
            let key = vm.keep(key);
            count += 1;
            let at = *index.entry(vm.map_key(key)).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push(value);
            Ok(())
        })?;
        Ok(groups)
    }
}

fn group_by(vm: &mut Vm, call: &Call) -> JsResult {
    let groups = vm.group(call.arg(vm, 0), call.arg(vm, 1), true)?;
    let object = vm.heap.new_object(None, Kind::Ordinary);
    for (key, values) in groups {
        let key = vm.to_property_key(key)?;
        let values = vm.new_array(values);
        vm.create_property_or_throw(object, key, values.into())?;
    }
    Ok(object.into())
}

fn get_own_property_descriptor(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.arg(vm, 0))?;
    let key = vm.to_property_key(call.arg(vm, 1))?;
    Ok(match vm.describe_property(object, key)? {
        Some(property) => vm.from_descriptor(property.into()),
        None => Value::Undefined,
    })
}

fn get_own_property_descriptors(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.arg(vm, 0))?;
    let result = vm.new_object();
    for key in vm.own_keys(object)? {
        if let Some(property) = vm.describe_property(object, key)? {
            let descriptor = vm.from_descriptor(property.into());
            vm.create_property_or_throw(result, key, descriptor)?;
        }
    }
    Ok(result.into())
}

fn own_keys(vm: &mut Vm, call: &Call, symbols: bool) -> JsResult {
    let object = vm.to_object(call.arg(vm, 0))?;
    let mut keys = vm.own_keys(object)?;
    keys.retain(|key| vm.heap.is_symbol(*key) == symbols);
    let keys = keys.into_iter().map(|key| vm.heap.key_value(key)).collect();
    Ok(vm.new_array(keys).into())
}

fn get_prototype_of(vm: &mut Vm, call: &Call) -> JsResult {
    let object = vm.to_object(call.arg(vm, 0))?;
    Ok(vm.get_prototype_of(object)?.into())
}

fn set_prototype_of(vm: &mut Vm, call: &Call) -> JsResult {
    let (value, prototype) = (call.arg(vm, 0), call.arg(vm, 1));
    if value.is_nullish() {
        return vm.throw_type("Object.setPrototypeOf called on null or undefined");
    }
    if !prototype.is_object() && prototype != Value::Null {
        return vm.throw_type("Object prototype may only be an Object or null");
    }
    if let Value::Object(object) = value
        && !vm.set_prototype_of(object, prototype.as_object())?
    {
        return vm.throw_type("Cannot set prototype: cyclic, or the object is not extensible");
    }
    Ok(value)
}

fn set_proto(vm: &mut Vm, call: &Call) -> JsResult {
    if call.this().is_nullish() {
        return vm.throw_type("Object.prototype.__proto__ called on null or undefined");
    }
    let prototype = call.arg(vm, 0);
    if let Value::Object(object) = call.this()
        && (prototype.is_object() || prototype == Value::Null)
        && !vm.set_prototype_of(object, prototype.as_object())?
    {
        return vm.throw_type("Cannot set prototype: cyclic, or the object is not extensible");
    }
    Ok(Value::Undefined)
}

fn is_prototype_of(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(mut value) = call.arg(vm, 0) else { return Ok(Value::FALSE) };
    let object = vm.to_object(call.this())?;
    while let Some(prototype) = vm.get_prototype_of(value)? {
        vm.tick()?;
        if prototype == object {
            return Ok(Value::TRUE);
        }
        value = prototype;
    }
    Ok(Value::FALSE)
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    if call.this().is_nullish() {
        let name = if call.this().is_undefined() { "[object Undefined]" } else { "[object Null]" };
        return Ok(vm.new_string(name));
    }
    let object = vm.to_object(call.this())?;
    let builtin = if vm.is_array(object.into())? {
        "Array"
    } else {
        match &vm.heap[object].kind {
            Kind::Arguments(_) => "Arguments",
            Kind::Error(_) => "Error",
            Kind::Boolean(_) => "Boolean",
            Kind::Number(_) => "Number",
            Kind::String(_) => "String",
            Kind::Date(_) => "Date",
            Kind::RegExp(_) => "RegExp",
            _ if vm.is_callable(object.into()) => "Function",
            _ => "Object",
        }
    };
    let tag = vm.get(object, vm.names.sym_to_string_tag)?;
    let tag = match tag {
        Value::String(tag) => vm.heap.string(tag),
        _ => JsString::from(builtin),
    };
    let mut out = crate::string::StringBuilder::new();
    out.push_str("[object ");
    out.push(&tag);
    out.push_str("]");
    Ok(vm.new_js_string(out.finish()))
}

fn define_accessor(vm: &mut Vm, call: &Call, getter: bool) -> JsResult {
    let object = vm.to_object(call.this())?;
    let function = call.arg(vm, 1);
    vm.require_callable(function)?;
    let descriptor = Descriptor { enumerable: Some(true), configurable: Some(true), ..Descriptor::default() };
    let descriptor = if getter {
        Descriptor { get: Some(function), ..descriptor }
    } else {
        Descriptor { set: Some(function), ..descriptor }
    };
    let key = vm.to_property_key(call.arg(vm, 0))?;
    vm.define_or_throw(object, key, descriptor)?;
    Ok(Value::Undefined)
}

fn lookup_accessor(vm: &mut Vm, call: &Call, getter: bool) -> JsResult {
    let mut object = vm.to_object(call.this())?;
    let key = vm.to_property_key(call.arg(vm, 0))?;
    loop {
        vm.tick()?;
        if let Some(property) = vm.get_own_property(object, key)? {
            return Ok(match property.slot {
                Slot::Accessor { get, set } => {
                    if getter {
                        get
                    } else {
                        set
                    }
                }
                Slot::Data(_) => Value::Undefined,
            });
        }
        match vm.get_prototype_of(object)? {
            Some(prototype) => object = prototype,
            None => return Ok(Value::Undefined),
        }
    }
}

/// The hint argument of a `[Symbol.toPrimitive]` method.
pub(super) fn hint(vm: &mut Vm, value: Value) -> JsResult<PreferredType> {
    if let Value::String(hint) = value {
        let hint = vm.heap.string(hint);
        for (name, preferred) in [
            ("default", PreferredType::Default),
            ("number", PreferredType::Number),
            ("string", PreferredType::String),
        ] {
            if hint.is(name) {
                return Ok(preferred);
            }
        }
    }
    vm.throw_type("Invalid hint")
}
