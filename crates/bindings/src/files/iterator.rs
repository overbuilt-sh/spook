//! `for await (const [name, handle] of directory)`:
//! <https://fs.spec.whatwg.org/#api-filesystemdirectoryhandle-asynciterable>

use super::{Handle, Locator, object, work};
use crate::streams::{is_pending, new_result, promise_of, react, resolved};
use crate::webidl::{Cx, define, world_of};
use spook_js::{Error, Flags, HostData, JsResult, ObjectId, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Entries,
    Keys,
    Values,
}

struct Iterator {
    directory: Rc<Handle>,
    wanted: Wanted,
    /// The name that came last. The next is the one after it, so that it does
    /// not matter what is added or removed meanwhile.
    last: RefCell<Option<String>>,
    /// The promise of the last call, for the next one to wait for.
    ongoing: Cell<Value>,
    finished: Cell<bool>,
}

impl HostData for Iterator {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.ongoing.get());
    }
}

pub fn entries(cx: &mut Cx) -> JsResult {
    create(cx, Wanted::Entries)
}

pub fn keys(cx: &mut Cx) -> JsResult {
    create(cx, Wanted::Keys)
}

pub fn values(cx: &mut Cx) -> JsResult {
    create(cx, Wanted::Values)
}

fn create(cx: &mut Cx, wanted: Wanted) -> JsResult {
    super::this(cx, true)?;
    let iterator = Iterator {
        directory: cx.state::<Handle>()?,
        wanted,
        last: RefCell::default(),
        ongoing: Cell::new(Value::Undefined),
        finished: Cell::new(false),
    };
    let prototype = prototype(cx);
    Ok(cx.vm.new_host_object(None, 0, Some(Rc::new(iterator)), Some(prototype)).into())
}

fn prototype(cx: &mut Cx) -> ObjectId {
    let key = cx.world.interface_id("FileSystemDirectoryHandle");
    if let Some(prototype) = cx.window().iterators.borrow().get(&key) {
        return *prototype;
    }
    let base = cx.vm.async_iterator_prototype();
    let prototype = cx.vm.new_object_with_prototype(Some(base));
    define(cx.vm, prototype, "next", 0, |vm, call| next(vm, call.this()));
    let tag = cx.vm.new_string("FileSystemDirectoryHandle AsyncIterator");
    let tag_key = cx.vm.symbol_to_string_tag();
    cx.vm.define_value(prototype, tag_key, tag, Flags::CONFIGURABLE);
    cx.window().iterators.borrow_mut().insert(key, prototype);
    prototype
}

/// Goes on now, or after the call before.
fn next(vm: &mut Vm, this: Value) -> JsResult {
    let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
    let cx = &mut Cx::new(vm, &world);
    let Some(iterator) = cx.vm.host_object_data::<Iterator>(this) else {
        let error = cx.type_error("Illegal invocation");
        return Ok(promise_of(cx, error));
    };
    let before = iterator.ongoing.get();
    let promise = if is_pending(cx, before) {
        react(cx, before, &[this], |cx, values, _| Ok(step(cx, values[0])))
    } else {
        step(cx, this)
    };
    iterator.ongoing.set(promise);
    Ok(promise)
}

fn step(cx: &mut Cx, this: Value) -> Value {
    let Some(iterator) = cx.vm.host_object_data::<Iterator>(this) else { return Value::Undefined };
    if iterator.finished.get() {
        let result = new_result(cx, Value::Undefined, true);
        return resolved(cx, result);
    }
    let directory = iterator.directory.0.borrow().clone();
    let (key, path, last) = (directory.key.clone(), directory.path.clone(), iterator.last.borrow().clone());
    let result = work(
        cx,
        &key,
        move |tree, _| tree.next(&path, last.as_deref()),
        move |cx, found| {
            let Some((name, is_directory)) = found else {
                iterator.finished.set(true);
                return Ok(new_result(cx, Value::Undefined, true));
            };
            *iterator.last.borrow_mut() = Some(name.clone());
            let mut child = Locator { is_directory, ..directory };
            child.path.push(name.clone());
            let name = cx.vm.new_string(&name);
            let value = match iterator.wanted {
                Wanted::Keys => name,
                Wanted::Values => object(cx, child)?,
                Wanted::Entries => {
                    let handle = object(cx, child)?;
                    cx.vm.new_array(vec![name, handle]).into()
                }
            };
            Ok(new_result(cx, value, false))
        },
    );
    let promise = promise_of(cx, result);
    react(cx, promise, &[this], |cx, values, result| {
        if result.is_err()
            && let Some(iterator) = cx.vm.host_object_data::<Iterator>(values[0])
        {
            iterator.finished.set(true);
        }
        result.map_err(Error::Exception)
    })
}
