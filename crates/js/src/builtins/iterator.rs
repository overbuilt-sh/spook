//! `Iterator`, its helpers, and the iterators of arrays and strings.

use super::*;
use crate::heap::{HelperKind, IterationKind, IteratorHelper};
use crate::string::StringBuilder;
use crate::vm::{Error, IteratorRecord};

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let iterator = vm.constructor("Iterator", 0, construct, prototype);
    vm.heap.put(iterator, vm.names.prototype, prototype.into(), Flags::NONE);
    vm.methods(
        iterator,
        &[
            ("concat", 0, concat),
            ("from", 1, from),
            ("zip", 1, |vm, call| zip(vm, call, false)),
            ("zipKeyed", 1, |vm, call| zip(vm, call, true)),
        ],
    );
    vm.methods(
        prototype,
        &[
            ("chunks", 1, |vm, call| grouped(vm, call, HelperKind::Chunks)),
            ("drop", 1, |vm, call| limited(vm, call, HelperKind::Drop)),
            ("every", 1, |vm, call| {
                let found = search(vm, call, false)?;
                Ok(found.is_none().into())
            }),
            ("filter", 1, |vm, call| mapped(vm, call, HelperKind::Filter)),
            ("find", 1, |vm, call| Ok(search(vm, call, true)?.unwrap_or_default())),
            ("flatMap", 1, |vm, call| mapped(vm, call, HelperKind::FlatMap)),
            ("forEach", 1, |vm, call| {
                let (record, function) = with_function(vm, call)?;
                let mut counter = 0.0;
                vm.iterate(record, |vm, value| {
                    vm.call(function, Value::Undefined, &[value, Value::Number(counter)])?;
                    counter += 1.0;
                    Ok(())
                })?;
                Ok(Value::Undefined)
            }),
            ("includes", 1, includes),
            ("join", 1, join),
            ("map", 1, |vm, call| mapped(vm, call, HelperKind::Map)),
            ("reduce", 1, reduce),
            ("some", 1, |vm, call| {
                let found = search(vm, call, true)?;
                Ok(found.is_some().into())
            }),
            ("take", 1, |vm, call| limited(vm, call, HelperKind::Take)),
            ("toArray", 0, |vm, call| {
                let object = this_iterator(vm, call)?;
                let record = direct(vm, object)?;
                let mut values = Vec::new();
                while let Some(value) = vm.iterator_step(record)? {
                    vm.tick()?;
                    values.push(value);
                }
                Ok(vm.new_array(values).into())
            }),
            ("windows", 1, |vm, call| grouped(vm, call, HelperKind::Windows)),
        ],
    );
    let names = vm.names;
    vm.method(prototype, names.sym_iterator, 0, return_this);
    vm.method(prototype, names.sym_dispose, 0, |vm, call| {
        let name = vm.names.return_;
        let method = vm.get_method(call.this(), name)?;
        if !method.is_undefined() {
            vm.call(method, call.this(), &[])?;
        }
        Ok(Value::Undefined)
    });
    let intrinsics = vm.intrinsics_mut();
    intrinsics.iterator = iterator;
    intrinsics.iterator_prototype = prototype;
    // These two are accessors so that assigning to them works on inheriting objects.
    weird_accessor(vm, prototype, names.sym_to_string_tag, "[Symbol.toStringTag]", |vm, _| {
        Ok(vm.new_string("Iterator"))
    });
    weird_accessor(vm, prototype, names.constructor, "constructor", |vm, _| {
        Ok(vm.intrinsics().iterator.into())
    });

    let helper = vm.heap.new_object(Some(prototype), Kind::Ordinary);
    vm.methods(helper, &[("next", 0, helper_next), ("return", 0, helper_return)]);
    vm.tag(helper, "Iterator Helper");
    vm.intrinsics_mut().iterator_helper_prototype = helper;

    let wrapped = vm.heap.new_object(Some(prototype), Kind::Ordinary);
    vm.methods(
        wrapped,
        &[
            ("next", 0, |vm, call| {
                let record = this_wrapped(vm, call.this())?;
                vm.call(record.next, record.iterator, &[])
            }),
            ("return", 0, |vm, call| {
                let record = this_wrapped(vm, call.this())?;
                let name = vm.names.return_;
                let method = vm.get_method(record.iterator, name)?;
                if method.is_undefined() {
                    return Ok(vm.iterator_object(Value::Undefined, true));
                }
                vm.call(method, record.iterator, &[])
            }),
        ],
    );
    vm.intrinsics_mut().wrapped_iterator_prototype = wrapped;

    let array_iterator = vm.heap.new_object(Some(prototype), Kind::Ordinary);
    let next = vm.method(array_iterator, "next", 0, array_iterator_next);
    vm.tag(array_iterator, "Array Iterator");
    let string_iterator = vm.heap.new_object(Some(prototype), Kind::Ordinary);
    vm.method(string_iterator, "next", 0, string_iterator_next);
    vm.tag(string_iterator, "String Iterator");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.array_iterator_prototype = array_iterator;
    intrinsics.array_iterator_next = next;
    intrinsics.string_iterator_prototype = string_iterator;
}

fn weird_accessor(vm: &mut Vm, prototype: ObjectId, key: Atom, name: &str, get: Native) {
    let get_name = vm.new_string(&format!("get {name}"));
    let get = vm.new_native(NativeFunction::Pointer(get), get_name, 0, false, Vec::new());
    let set_name = vm.new_string(&format!("set {name}"));
    let set: Native = |vm, call| {
        let key = vm.to_property_key(call.capture(vm, 0))?;
        let home = vm.intrinsics().iterator_prototype;
        vm.set_unless_home(call.this(), home, key, call.arg(vm, 0))?;
        Ok(Value::Undefined)
    };
    let key_value = vm.heap.key_value(key.into());
    let set = vm.new_native(NativeFunction::Pointer(set), set_name, 1, false, vec![key_value]);
    vm.put_accessor(prototype, key, get.into(), set.into(), Flags::CONFIGURABLE);
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    if !call.is_construct() || call.new_target() == Value::Object(call.callee) {
        return vm.throw_type("Iterator cannot be constructed directly");
    }
    Ok(vm.create_from(call.new_target(), |i| i.iterator_prototype, Kind::Ordinary)?.into())
}

fn this_iterator(vm: &mut Vm, call: &Call) -> JsResult<ObjectId> {
    match call.this() {
        Value::Object(object) => Ok(object),
        this => vm.wrong_receiver("Iterator.prototype method", this),
    }
}

/// `GetIteratorDirect`
fn direct(vm: &mut Vm, object: ObjectId) -> JsResult<IteratorRecord> {
    let next = vm.get(object, vm.names.next)?;
    Ok(IteratorRecord { iterator: object.into(), next })
}

/// `GetIteratorFlattenable`
fn flattenable(vm: &mut Vm, value: Value, allows_strings: bool) -> JsResult<IteratorRecord> {
    if !value.is_object() && !(allows_strings && matches!(value, Value::String(_))) {
        let what = vm.describe(value);
        return vm.throw_type(&format!("{what} is not an object"));
    }
    let method = vm.get_method(value, vm.names.sym_iterator)?;
    let iterator = if method.is_undefined() { value } else { vm.call(method, value, &[])? };
    let Value::Object(iterator) = iterator else {
        return vm.throw_type("Result of the Symbol.iterator method is not an object");
    };
    direct(vm, iterator)
}

/// The receiver as an iterator, and the callback argument.
fn with_function(vm: &mut Vm, call: &Call) -> JsResult<(IteratorRecord, Value)> {
    let object = this_iterator(vm, call)?;
    let function = call.arg(vm, 0);
    if let Err(error) = vm.require_callable(function) {
        return vm.close_after_error(object.into(), error);
    }
    Ok((direct(vm, object)?, function))
}

fn search(vm: &mut Vm, call: &Call, wanted: bool) -> JsResult<Option<Value>> {
    let (record, function) = with_function(vm, call)?;
    let mut counter = 0.0;
    while let Some(value) = vm.iterator_step(record)? {
        vm.tick()?;
        let result = match vm.call(function, Value::Undefined, &[value, Value::Number(counter)]) {
            Ok(result) => result,
            Err(error) => return vm.close_after_error(record.iterator, error),
        };
        if vm.to_boolean(result) == wanted {
            vm.iterator_close(record.iterator)?;
            return Ok(Some(value));
        }
        counter += 1.0;
    }
    Ok(None)
}

fn reduce(vm: &mut Vm, call: &Call) -> JsResult {
    let (record, function) = with_function(vm, call)?;
    let mut counter = 0.0;
    let mut result = if call.len() > 1 {
        call.arg(vm, 1)
    } else {
        counter = 1.0;
        match vm.iterator_step(record)? {
            Some(value) => value,
            None => return vm.throw_type("Reduce of empty iterator with no initial value"),
        }
    };
    vm.iterate(record, |vm, value| {
        result = vm.call(function, Value::Undefined, &[result, value, Value::Number(counter)])?;
        counter += 1.0;
        Ok(())
    })?;
    Ok(result)
}

// Helpers.

fn new_helper(vm: &mut Vm, helper: IteratorHelper) -> Value {
    let prototype = vm.intrinsics().iterator_helper_prototype;
    vm.heap.new_object(Some(prototype), Kind::IteratorHelper(Box::new(helper))).into()
}

fn blank_helper(kind: HelperKind) -> IteratorHelper {
    IteratorHelper {
        kind,
        iterator: Value::Undefined,
        next: Value::Undefined,
        function: Value::Undefined,
        counter: 0.0,
        inner: None,
        rest: Vec::new(),
        mode: 0,
        started: false,
        running: false,
        done: false,
    }
}

fn mapped(vm: &mut Vm, call: &Call, kind: HelperKind) -> JsResult {
    let (record, function) = with_function(vm, call)?;
    let helper =
        IteratorHelper { iterator: record.iterator, next: record.next, function, ..blank_helper(kind) };
    Ok(new_helper(vm, helper))
}

fn limited(vm: &mut Vm, call: &Call, kind: HelperKind) -> JsResult {
    let object = this_iterator(vm, call)?;
    let limit = vm.to_number(call.arg(vm, 0)).and_then(|limit| {
        if limit.is_nan() || limit.trunc() < 0.0 || is_too_large(limit) {
            return vm.throw_range("The limit must be a non-negative number");
        }
        Ok(limit.trunc())
    });
    let counter = match limit {
        Ok(limit) => limit,
        Err(error) => return vm.close_after_error(object.into(), error),
    };
    let record = direct(vm, object)?;
    let helper =
        IteratorHelper { iterator: record.iterator, next: record.next, counter, ..blank_helper(kind) };
    Ok(new_helper(vm, helper))
}

/// Windows that never fill up are left out, unless this is their mode.
const ALLOW_PARTIAL: u8 = 1;

/// `chunks` and `windows`
fn grouped(vm: &mut Vm, call: &Call, kind: HelperKind) -> JsResult {
    let object = this_iterator(vm, call)?;
    let (counter, mode) = match group_size(vm, call, kind) {
        Ok(found) => found,
        Err(error) => return vm.close_after_error(object.into(), error),
    };
    let record = direct(vm, object)?;
    let helper =
        IteratorHelper { iterator: record.iterator, next: record.next, counter, mode, ..blank_helper(kind) };
    Ok(new_helper(vm, helper))
}

fn group_size(vm: &mut Vm, call: &Call, kind: HelperKind) -> JsResult<(f64, u8)> {
    let size = match call.arg(vm, 0) {
        Value::Number(size) if size.fract() == 0.0 => size,
        _ => return vm.throw_type("The size must be an integer"),
    };
    if !(1.0..=f64::from(u32::MAX)).contains(&size) {
        return vm.throw_range("The size is out of range");
    }
    let undersized = call.arg(vm, 1);
    if kind == HelperKind::Chunks || undersized.is_undefined() {
        return Ok((size, 0));
    }
    if let Value::String(text) = undersized {
        let text = vm.heap.string(text);
        if text.is("only-full") {
            return Ok((size, 0));
        }
        if text.is("allow-partial") {
            return Ok((size, ALLOW_PARTIAL));
        }
    }
    vm.throw_type("The second argument must be 'only-full' or 'allow-partial'")
}

fn step_group(vm: &mut Vm, id: ObjectId, record: IteratorRecord) -> JsResult<Option<Value>> {
    if record.iterator.is_undefined() {
        return Ok(None);
    }
    loop {
        vm.tick()?;
        let value = vm.iterator_step(record)?;
        let Some(state) = helper(vm, id) else { return Ok(None) };
        let size = state.counter as usize;
        let Some(value) = value else {
            // The iterator is finished, even if there is something left to give.
            state.iterator = Value::Undefined;
            let left = std::mem::take(&mut state.rest);
            let is_shown = match state.kind {
                HelperKind::Chunks => !left.is_empty(),
                _ => state.mode == ALLOW_PARTIAL && !left.is_empty() && left.len() < size,
            };
            return Ok(is_shown.then(|| vm.new_array(left).into()));
        };
        if state.rest.len() == size {
            state.rest.remove(0);
        }
        state.rest.push(value);
        if state.rest.len() == size {
            let is_chunk = state.kind == HelperKind::Chunks;
            let group = if is_chunk { std::mem::take(&mut state.rest) } else { state.rest.clone() };
            return Ok(Some(vm.new_array(group).into()));
        }
    }
}

fn is_too_large(count: f64) -> bool {
    count.is_finite() && count.trunc() > MAX_LENGTH
}

fn includes(vm: &mut Vm, call: &Call) -> JsResult {
    let object = this_iterator(vm, call)?;
    let mut to_skip = match call.arg(vm, 1) {
        Value::Undefined => 0.0,
        Value::Number(n) if n.is_infinite() || n.fract() == 0.0 => n,
        _ => {
            let error: JsResult<Value> = vm.throw_type("The number of elements to skip must be an integer");
            return error.or_else(|e| vm.close_after_error(object.into(), e));
        }
    };
    if to_skip < 0.0 || is_too_large(to_skip) {
        let error: JsResult<Value> = vm.throw_range("The number of elements to skip is out of range");
        return error.or_else(|e| vm.close_after_error(object.into(), e));
    }
    let record = direct(vm, object)?;
    while let Some(value) = vm.iterator_step(record)? {
        vm.tick()?;
        if to_skip > 0.0 {
            to_skip -= 1.0;
        } else if vm.same_value_zero(value, call.arg(vm, 0)) {
            vm.iterator_close(record.iterator)?;
            return Ok(Value::TRUE);
        }
    }
    Ok(Value::FALSE)
}

fn join(vm: &mut Vm, call: &Call) -> JsResult {
    let object = this_iterator(vm, call)?;
    let separator = match call.arg(vm, 0) {
        Value::Undefined => JsString::from(","),
        value => match vm.to_js_string(value) {
            Ok(separator) => separator,
            Err(error) => return vm.close_after_error(object.into(), error),
        },
    };
    let record = direct(vm, object)?;
    let mut out = StringBuilder::new();
    let mut is_first = true;
    vm.iterate(record, |vm, value| {
        if !std::mem::take(&mut is_first) {
            out.push(&separator);
        }
        if !value.is_nullish() {
            out.push(&vm.to_js_string(value)?);
        }
        if out.len() > crate::heap::MAX_STRING {
            return vm.throw_range("Invalid string length");
        }
        Ok(())
    })?;
    Ok(vm.new_js_string(out.finish()))
}

/// Takes a step without looking at the value. Returns whether it was the end.
fn is_done_after_step(vm: &mut Vm, record: IteratorRecord) -> JsResult<bool> {
    match vm.call(record.next, record.iterator, &[])? {
        Value::Object(result) => {
            let done = vm.get(result, vm.names.done)?;
            Ok(vm.to_boolean(done))
        }
        _ => vm.throw_type("Iterator result is not an object"),
    }
}

fn from(vm: &mut Vm, call: &Call) -> JsResult {
    let record = flattenable(vm, call.arg(vm, 0), true)?;
    let iterator = vm.intrinsics().iterator.into();
    if vm.ordinary_has_instance(iterator, record.iterator)? {
        return Ok(record.iterator);
    }
    let prototype = vm.intrinsics().wrapped_iterator_prototype;
    let kind = Kind::WrappedIterator { iterator: record.iterator.into(), next: record.next.into() };
    Ok(vm.heap.new_object(Some(prototype), kind).into())
}

fn this_wrapped(vm: &mut Vm, this: Value) -> JsResult<IteratorRecord> {
    if let Value::Object(id) = this
        && let Kind::WrappedIterator { iterator, next } = vm.heap[id].kind
    {
        return Ok(IteratorRecord { iterator: iterator.get(), next: next.get() });
    }
    vm.wrong_receiver("next", this)
}

fn concat(vm: &mut Vm, call: &Call) -> JsResult {
    let mut rest = Vec::new();
    for index in 0..call.len() {
        let item = call.arg(vm, index);
        if !item.is_object() {
            let what = vm.describe(item);
            return vm.throw_type(&format!("{what} is not an object"));
        }
        let method = vm.get_method(item, vm.names.sym_iterator)?;
        if method.is_undefined() {
            let what = vm.describe(item);
            return vm.throw_type(&format!("{what} is not iterable"));
        }
        rest.extend([item, method]);
    }
    // Taken from the end.
    rest.reverse();
    Ok(new_helper(vm, IteratorHelper { rest, ..blank_helper(HelperKind::Concat) }))
}

/// The largest integer that a number can count to.
const MAX_LENGTH: f64 = 9_007_199_254_740_991.0;

const SHORTEST: u8 = 0;
const LONGEST: u8 = 1;
const STRICT: u8 = 2;
/// Added for `zipKeyed`.
const KEYED: u8 = 4;
/// `zip` keeps for each iterator: the object, `next`, the padding and the key.
/// The object is `Empty` once the iterator is finished.
const ZIP_FIELDS: usize = 4;

/// Closes the iterators in `iterators`, last first, because of `error`.
fn close_all<T>(vm: &mut Vm, iterators: &[Value], error: Error) -> JsResult<T> {
    let result: JsResult<()> = close_each(vm, iterators, Err(error));
    match result {
        Err(error) => Err(error),
        Ok(()) => Err(Error::Terminated),
    }
}

/// `IteratorCloseAll`
fn close_each(vm: &mut Vm, iterators: &[Value], mut completion: JsResult<()>) -> JsResult<()> {
    for iterator in iterators.iter().rev().filter(|i| !i.is_empty()) {
        completion = match completion {
            Ok(()) => vm.iterator_close(*iterator),
            Err(error) => vm.close_after_error(*iterator, error),
        };
    }
    completion
}

fn zip(vm: &mut Vm, call: &Call, keyed: bool) -> JsResult {
    let iterables = call.arg(vm, 0);
    if !iterables.is_object() {
        return vm.throw_type("Iterator.zip needs an object");
    }
    let options = call.arg(vm, 1);
    if !options.is_object() && !options.is_undefined() {
        return vm.throw_type("The options must be an object");
    }
    let mut mode = SHORTEST;
    let mut padding = Value::Undefined;
    if let Value::Object(options) = options {
        let value = vm.get(options, vm.names.mode)?;
        let name = match value {
            Value::String(s) => vm.heap.string(s).to_string(),
            Value::Undefined => "shortest".to_owned(),
            _ => String::new(),
        };
        mode = match name.as_str() {
            "shortest" => SHORTEST,
            "longest" => LONGEST,
            "strict" => STRICT,
            _ => return vm.throw_type("The mode must be 'shortest', 'longest' or 'strict'"),
        };
        if mode == LONGEST {
            padding = vm.get(options, vm.names.padding)?;
            if !padding.is_object() && !padding.is_undefined() {
                return vm.throw_type("The padding must be an object");
            }
        }
    }
    let mut records: Vec<IteratorRecord> = Vec::new();
    let mut keys: Vec<PropertyKey> = Vec::new();
    let open = |records: &[IteratorRecord]| records.iter().map(|r| r.iterator).collect::<Vec<_>>();
    if keyed && let Value::Object(object) = iterables {
        for key in vm.own_keys(object)? {
            let value = vm.get_own_property(object, key).and_then(|property| {
                if property.is_some_and(|p| p.flags.enumerable()) {
                    vm.get(object, key)
                } else {
                    Ok(Value::Undefined)
                }
            });
            let record = match value {
                Ok(Value::Undefined) => continue,
                Ok(value) => flattenable(vm, value, false),
                Err(error) => Err(error),
            };
            match record {
                Ok(record) => records.push(record),
                Err(error) => return close_all(vm, &open(&records), error),
            }
            keys.push(key);
        }
    } else {
        let input = vm.get_iterator(iterables)?;
        loop {
            let value = match vm.iterator_step(input) {
                Ok(Some(value)) => value,
                Ok(None) => break,
                Err(error) => return close_all(vm, &open(&records), error),
            };
            match flattenable(vm, value, false) {
                Ok(record) => records.push(record),
                Err(error) => {
                    let mut all = vec![input.iterator];
                    all.extend(open(&records));
                    return close_all(vm, &all, error);
                }
            }
        }
    }
    let paddings = match zip_padding(vm, padding, records.len(), keyed.then_some(&keys)) {
        Ok(paddings) => paddings,
        Err(error) => return close_all(vm, &open(&records), error),
    };
    let mut rest = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let key = keys.get(index).map_or(Value::Undefined, |k| vm.heap.key_value(*k));
        rest.extend([record.iterator, record.next, paddings[index], key]);
    }
    let mode = mode | if keyed { KEYED } else { 0 };
    Ok(new_helper(vm, IteratorHelper { rest, mode, ..blank_helper(HelperKind::Zip) }))
}

/// The value that stands in for each iterator once it is finished.
fn zip_padding(
    vm: &mut Vm,
    padding: Value,
    count: usize,
    keys: Option<&Vec<PropertyKey>>,
) -> JsResult<Vec<Value>> {
    let mut values = Vec::new();
    if let (Value::Object(object), Some(keys)) = (padding, keys) {
        for key in keys {
            values.push(vm.get(object, *key)?);
        }
    } else if padding.is_object() {
        let record = vm.get_iterator(padding)?;
        let mut finished = false;
        while values.len() < count && !finished {
            match vm.iterator_step(record)? {
                Some(value) => values.push(value),
                None => finished = true,
            }
        }
        if !finished {
            vm.iterator_close(record.iterator)?;
        }
    }
    values.resize(count, Value::Undefined);
    Ok(values)
}

fn helper(vm: &mut Vm, id: ObjectId) -> Option<&mut IteratorHelper> {
    match &mut vm.heap[id].kind {
        Kind::IteratorHelper(helper) => Some(helper),
        _ => None,
    }
}

/// Marks the receiver as running. `None` if it is finished.
fn enter_helper(vm: &mut Vm, call: &Call) -> JsResult<(ObjectId, bool)> {
    if let Value::Object(id) = call.this()
        && let Some(helper) = helper(vm, id)
    {
        if helper.running {
            return vm.throw_type("Generator is already running");
        }
        let done = helper.done;
        helper.running = !done;
        return Ok((id, done));
    }
    vm.wrong_receiver("%IteratorHelperPrototype%.next", call.this())
}

fn helper_next(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, done) = enter_helper(vm, call)?;
    if done {
        return Ok(vm.iterator_object(Value::Undefined, true));
    }
    let result = step_helper(vm, id);
    if let Some(helper) = helper(vm, id) {
        helper.running = false;
        helper.started = true;
        helper.done = !matches!(result, Ok(Some(_)));
    }
    let result = result?;
    Ok(vm.iterator_object(result.unwrap_or_default(), result.is_none()))
}

fn helper_return(vm: &mut Vm, call: &Call) -> JsResult {
    let (id, done) = enter_helper(vm, call)?;
    if !done && let Some(helper) = helper(vm, id) {
        helper.done = true;
        // Before the first step there is nothing that could be running.
        helper.running = helper.started;
        let mut open = vec![helper.iterator];
        open.extend(helper.inner.map(|(iterator, _)| iterator));
        if helper.kind == HelperKind::Zip {
            open = helper.rest.chunks(ZIP_FIELDS).map(|f| f[0]).collect();
        }
        open.retain(|v| v.is_object());
        let result = close_each(vm, &open, Ok(()));
        if let Some(helper) = self::helper(vm, id) {
            helper.running = false;
        }
        result?;
    }
    Ok(vm.iterator_object(Value::Undefined, true))
}

fn step_helper(vm: &mut Vm, id: ObjectId) -> JsResult<Option<Value>> {
    let Some(state) = helper(vm, id) else { return Ok(None) };
    let kind = state.kind;
    let record = IteratorRecord { iterator: state.iterator, next: state.next };
    let function = state.function;
    match kind {
        HelperKind::Map => {
            let Some(value) = vm.iterator_step(record)? else { return Ok(None) };
            let counter = count(vm, id);
            match vm.call(function, Value::Undefined, &[value, counter]) {
                Ok(result) => Ok(Some(result)),
                Err(error) => vm.close_after_error(record.iterator, error),
            }
        }
        HelperKind::Filter => loop {
            vm.tick()?;
            let Some(value) = vm.iterator_step(record)? else { return Ok(None) };
            let counter = count(vm, id);
            match vm.call(function, Value::Undefined, &[value, counter]) {
                Ok(result) if vm.to_boolean(result) => return Ok(Some(value)),
                Ok(_) => {}
                Err(error) => return vm.close_after_error(record.iterator, error),
            }
        },
        HelperKind::Take => {
            let left = helper(vm, id).map_or(0.0, |h| h.counter);
            if left == 0.0 {
                vm.iterator_close(record.iterator)?;
                return Ok(None);
            }
            if let Some(helper) = helper(vm, id) {
                helper.counter -= 1.0;
            }
            vm.iterator_step(record)
        }
        HelperKind::Drop => {
            while let Some(helper) = helper(vm, id)
                && helper.counter > 0.0
            {
                helper.counter -= 1.0;
                vm.tick()?;
                if is_done_after_step(vm, record)? {
                    return Ok(None);
                }
            }
            vm.iterator_step(record)
        }
        HelperKind::FlatMap => step_flat_map(vm, id, record, function),
        HelperKind::Concat => loop {
            vm.tick()?;
            let Some(state) = helper(vm, id) else { return Ok(None) };
            if let Some((iterator, next)) = state.inner {
                if let Some(value) = vm.iterator_step(IteratorRecord { iterator, next })? {
                    return Ok(Some(value));
                }
                if let Some(state) = helper(vm, id) {
                    state.inner = None;
                }
                continue;
            }
            let (Some(item), Some(method)) = (state.rest.pop(), state.rest.pop()) else { return Ok(None) };
            vm.keep(item);
            vm.keep(method);
            let record = vm.iterator_from_method(item, method)?;
            if let Some(state) = helper(vm, id) {
                state.inner = Some((record.iterator, record.next));
            }
        },
        HelperKind::Zip => step_zip(vm, id),
        HelperKind::Chunks | HelperKind::Windows => step_group(vm, id, record),
    }
}

/// The number of calls so far.
fn count(vm: &mut Vm, id: ObjectId) -> Value {
    let Some(helper) = helper(vm, id) else { return Value::Undefined };
    helper.counter += 1.0;
    Value::Number(helper.counter - 1.0)
}

fn step_flat_map(
    vm: &mut Vm,
    id: ObjectId,
    record: IteratorRecord,
    function: Value,
) -> JsResult<Option<Value>> {
    loop {
        vm.tick()?;
        let inner = helper(vm, id).and_then(|h| h.inner);
        if let Some((iterator, next)) = inner {
            match vm.iterator_step(IteratorRecord { iterator, next }) {
                Ok(Some(value)) => return Ok(Some(value)),
                Ok(None) => {}
                Err(error) => return vm.close_after_error(record.iterator, error),
            }
            if let Some(helper) = helper(vm, id) {
                helper.inner = None;
            }
        }
        let Some(value) = vm.iterator_step(record)? else { return Ok(None) };
        let counter = count(vm, id);
        let inner = vm
            .call(function, Value::Undefined, &[value, counter])
            .and_then(|result| flattenable(vm, result, false));
        match inner {
            Ok(inner) => {
                if let Some(helper) = helper(vm, id) {
                    helper.inner = Some((inner.iterator, inner.next));
                }
            }
            Err(error) => return vm.close_after_error(record.iterator, error),
        }
    }
}

fn step_zip(vm: &mut Vm, id: ObjectId) -> JsResult<Option<Value>> {
    let Some(state) = helper(vm, id) else { return Ok(None) };
    let mode = state.mode & !KEYED;
    let keyed = state.mode & KEYED != 0;
    let mut fields: Vec<[Value; ZIP_FIELDS]> =
        state.rest.chunks(ZIP_FIELDS).map(|f| [f[0], f[1], f[2], f[3]]).collect();
    let open = |fields: &[[Value; ZIP_FIELDS]]| fields.iter().map(|f| f[0]).collect::<Vec<_>>();
    if fields.is_empty() {
        return Ok(None);
    }
    let mut values = Vec::new();
    for index in 0..fields.len() {
        let [iterator, next, padding, _] = fields[index];
        if iterator.is_empty() {
            values.push(padding);
            continue;
        }
        match vm.iterator_step(IteratorRecord { iterator, next }) {
            Ok(Some(value)) => {
                values.push(value);
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                fields[index][0] = Value::Empty;
                return close_all(vm, &open(&fields), error);
            }
        }
        fields[index][0] = Value::Empty;
        match mode {
            SHORTEST => {
                close_each(vm, &open(&fields), Ok(()))?;
                return Ok(None);
            }
            LONGEST => {
                if let Some(state) = helper(vm, id) {
                    state.rest[index * ZIP_FIELDS] = Value::Empty;
                }
                if fields.iter().all(|f| f[0].is_empty()) {
                    return Ok(None);
                }
                values.push(padding);
            }
            _ => {
                let mut mismatch = index != 0;
                for other in 1..fields.len() {
                    if mismatch {
                        break;
                    }
                    let [iterator, next, ..] = fields[other];
                    // Only whether it is done matters, so its value is not read.
                    match is_done_after_step(vm, IteratorRecord { iterator, next }) {
                        Ok(true) => fields[other][0] = Value::Empty,
                        Ok(false) => mismatch = true,
                        Err(error) => {
                            fields[other][0] = Value::Empty;
                            return close_all(vm, &open(&fields), error);
                        }
                    }
                }
                if !mismatch {
                    return Ok(None);
                }
                let error: JsResult<()> = vm.throw_type("The iterators do not have the same length");
                close_each(vm, &open(&fields), error)?;
                return Ok(None);
            }
        }
    }
    if !keyed {
        return Ok(Some(vm.new_array(values).into()));
    }
    let object = vm.heap.new_object(None, Kind::Ordinary);
    for (value, [.., key]) in values.into_iter().zip(fields) {
        let key = vm.to_property_key(key)?;
        vm.heap.put(object, key, value, Flags::ALL);
    }
    Ok(Some(object.into()))
}

// Arrays and strings.

fn array_iterator_next(vm: &mut Vm, call: &Call) -> JsResult {
    let state = match call.this() {
        Value::Object(id) => match &vm.heap[id].kind {
            Kind::ArrayIterator(state) => Some((id, **state)),
            _ => None,
        },
        _ => None,
    };
    let Some((id, state)) = state else {
        return vm.wrong_receiver("%ArrayIteratorPrototype%.next", call.this());
    };
    let Some(target) = state.target else { return Ok(vm.iterator_object(Value::Undefined, true)) };
    let length = if let Kind::TypedArray(_) = vm.heap[target].kind {
        match vm.typed_array_length(target) {
            Some(length) => length as f64,
            None => return vm.throw_type("The typed array is detached or out of bounds"),
        }
    } else {
        vm.length_of(target)?
    };
    let index = state.index;
    let done = index as f64 >= length;
    if let Kind::ArrayIterator(state) = &mut vm.heap[id].kind {
        state.index = index + 1;
        if done {
            state.target = None;
        }
    }
    if done {
        return Ok(vm.iterator_object(Value::Undefined, true));
    }
    let position = state.index as f64;
    let item = match state.kind {
        IterationKind::Keys => Value::Number(position),
        IterationKind::Values => vm.get_position(target, position)?,
        IterationKind::Entries => {
            let value = vm.get_position(target, position)?;
            vm.new_array(vec![Value::Number(position), value]).into()
        }
    };
    Ok(vm.iterator_object(item, false))
}

fn string_iterator_next(vm: &mut Vm, call: &Call) -> JsResult {
    if let Value::Object(id) = call.this()
        && let Kind::StringIterator { string, position } = vm.heap[id].kind
    {
        let text = vm.heap.string(string);
        let Some((_, size)) = text.code_point_at(position) else {
            return Ok(vm.iterator_object(Value::Undefined, true));
        };
        if let Kind::StringIterator { position, .. } = &mut vm.heap[id].kind {
            *position += size;
        }
        let part = vm.new_js_string(text.slice(position, position + size));
        return Ok(vm.iterator_object(part, false));
    }
    vm.wrong_receiver("%StringIteratorPrototype%.next", call.this())
}

// `Array.fromAsync`, which is much easier to write in JavaScript.

const FROM_ASYNC: &str =
    "(async function (C, items, map, thisArg, call, open, create, define, finish, close, like) {
    const start = open(items, map);
    let k = 0;
    let target;
    if (start !== undefined) {
        target = create(C);
        const it = start();
        const iterator = it.iterator, next = it.next;
        while (true) {
            const step = await call(next, iterator);
            const item = finish(step);
            if (item === undefined) { finish(target, k); return target; }
            let value = item.value;
            try {
                if (map !== undefined) value = await call(map, thisArg, value, k);
                define(target, k, value);
            } catch (error) {
                try { await close(iterator); } catch {}
                throw error;
            }
            k++;
        }
    }
    const source = like(items);
    target = create(C, source.value);
    while (k < source.value) {
        let value = await source.iterator[k];
        if (map !== undefined) value = await call(map, thisArg, value, k);
        define(target, k, value);
        k++;
    }
    finish(target, k);
    return target;
})";

pub(super) fn array_from_async(vm: &mut Vm, call: &Call) -> JsResult {
    let function = vm.scripted(FROM_ASYNC)?;
    let helpers: [(Native, u32); 7] = [
        (
            |vm, call| {
                let arguments = call.args_from(vm, 2);
                vm.call(call.arg(vm, 0), call.arg(vm, 1), &arguments)
            },
            2,
        ),
        (async_open, 2),
        (async_create, 2),
        (
            |vm, call| {
                let (Value::Object(target), key) = (call.arg(vm, 0), call.arg(vm, 1)) else {
                    return Ok(Value::Undefined);
                };
                let key = vm.to_property_key(key)?;
                vm.create_property_or_throw(target, key, call.arg(vm, 2))?;
                Ok(Value::Undefined)
            },
            3,
        ),
        (async_finish, 2),
        (
            |vm, call| {
                let iterator = call.arg(vm, 0);
                let name = vm.names.return_;
                let method = vm.get_method(iterator, name)?;
                if method.is_undefined() { Ok(method) } else { vm.call(method, iterator, &[]) }
            },
            1,
        ),
        (
            |vm, call| {
                let object = vm.to_object(call.arg(vm, 0))?;
                let length = vm.length_of(object)?;
                Ok(pair(vm, vm.names.iterator, object.into(), vm.names.value, Value::Number(length)))
            },
            1,
        ),
    ];
    let mut arguments = vec![call.this(), call.arg(vm, 0), call.arg(vm, 1), call.arg(vm, 2)];
    for (helper, length) in helpers {
        let helper = vm.new_closure(helper, length, Vec::new());
        arguments.push(helper);
    }
    vm.call(function, Value::Undefined, &arguments)
}

/// Checks the arguments. Returns a function that starts the iteration, or
/// undefined for something that is only like an array.
fn async_open(vm: &mut Vm, call: &Call) -> JsResult {
    let (items, map) = (call.arg(vm, 0), call.arg(vm, 1));
    if !map.is_undefined() {
        vm.require_callable(map)?;
    }
    let mut method = vm.get_method(items, vm.names.sym_async_iterator)?;
    let is_sync = method.is_undefined();
    if is_sync {
        method = vm.get_method(items, vm.names.sym_iterator)?;
        if method.is_undefined() {
            return Ok(method);
        }
    }
    let start: Native = |vm, call| {
        let mut record = vm.iterator_from_method(call.capture(vm, 0), call.capture(vm, 1))?;
        if call.capture(vm, 2) == Value::TRUE {
            let prototype = vm.intrinsics().async_from_sync_iterator_prototype;
            let kind =
                Kind::AsyncFromSyncIterator { iterator: record.iterator.into(), next: record.next.into() };
            let wrapper = vm.heap.new_object(Some(prototype), kind);
            record = direct(vm, wrapper)?;
        }
        Ok(pair(vm, vm.names.iterator, record.iterator, vm.names.next, record.next))
    };
    Ok(vm.new_closure(start, 0, vec![items, method, is_sync.into()]))
}

fn pair(vm: &mut Vm, first: Atom, a: Value, second: Atom, b: Value) -> Value {
    let object = vm.heap.new_object(None, Kind::Ordinary);
    vm.heap.put(object, first, a, Flags::ALL);
    vm.heap.put(object, second, b, Flags::ALL);
    object.into()
}

fn async_create(vm: &mut Vm, call: &Call) -> JsResult {
    let constructor = call.arg(vm, 0);
    let arguments = call.args_from(vm, 1);
    if vm.is_constructor(constructor) {
        return vm.construct(constructor, &arguments, constructor);
    }
    let length = arguments.first().and_then(|l| l.as_number()).unwrap_or(0.0);
    Ok(vm.array_with_length(length, None)?.into())
}

/// With a length, sets that. Otherwise unpacks an iterator result, giving
/// undefined at the end.
fn async_finish(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    if call.len() > 1 {
        let object = vm.to_object(value)?;
        vm.set(object, vm.names.length, call.arg(vm, 1))?;
        return Ok(Value::Undefined);
    }
    let Value::Object(result) = value else { return vm.throw_type("Iterator result is not an object") };
    match vm.iterator_result(result)? {
        Some(value) => Ok(pair(vm, vm.names.value, value, vm.names.done, Value::FALSE)),
        None => Ok(Value::Undefined),
    }
}

impl Vm {
    /// A built-in that is written in JavaScript, compiled when first used.
    pub(super) fn scripted(&mut self, source: &'static str) -> JsResult {
        let realm = self.realm as usize;
        if let Some((_, function)) = self.realms[realm].scripted.iter().find(|(s, _)| *s == source) {
            return Ok(*function);
        }
        let function = self.run_script(source, "native")?;
        self.realms[realm].scripted.push((source, function));
        Ok(function)
    }
}
