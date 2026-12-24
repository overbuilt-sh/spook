//! <https://webassembly.github.io/spec/js-api/#webassembly-namespace>, and
//! what <https://webassembly.github.io/spec/web-api/> adds to it.

use super::exception::tag_object;
use super::instance::{import_object, instantiate_later};
use super::module::{ModuleState, Options, compile, options, source};
use super::{esm, function, state_of, suspend};
use crate::fetch::body::settle;
use crate::fetch::headers;
use crate::fetch::response::ResponseState;
use crate::webidl::{Cx, Exposed, Op, accessor, define, enter, promise_for, world_of};
use crate::world::World;
use spook_js::{Flags, JsResult, ObjectId, Value, Vm};

const OPERATIONS: &[(&str, bool, Op)] = &[
    ("validate", false, |cx| {
        let bytes = source(cx, 0)?;
        let options = options(cx, 1)?;
        Ok(ModuleState::new(&bytes, options).is_ok().into())
    }),
    ("compile", true, |cx| {
        let bytes = source(cx, 0)?;
        let options = options(cx, 1)?;
        let promise = cx.vm.new_host_promise();
        compile_later(cx, bytes, options, promise.into(), None);
        Ok(promise.into())
    }),
    ("instantiate", true, |cx| {
        let (first, promise) = (cx.arg(0), cx.vm.new_host_promise());
        if state_of::<ModuleState>(cx.vm, first).is_some() {
            let object = import_object(cx, 1)?;
            instantiate_later(cx, first, object, promise.into(), false);
            return Ok(promise.into());
        }
        let bytes = source(cx, 0)?;
        let object = import_object(cx, 1)?;
        let options = options(cx, 2)?;
        compile_later(cx, bytes, options, promise.into(), Some(object));
        Ok(promise.into())
    }),
    ("promising", false, suspend::promising),
    ("namespaceInstance", false, esm::namespace_instance),
    ("compileStreaming", true, |cx| {
        let options = options(cx, 1)?;
        compile_response(cx, options, None)
    }),
    ("instantiateStreaming", true, |cx| {
        let object = import_object(cx, 1)?;
        let options = options(cx, 2)?;
        compile_response(cx, options, Some(object))
    }),
];

/// Compiles in a task of its own. With an import object, or word that there is
/// none, it makes an instance as well.
/// <https://webassembly.github.io/spec/js-api/#asynchronously-compile-a-webassembly-module>
fn compile_later(
    cx: &mut Cx,
    bytes: Vec<u8>,
    options: Options,
    promise: Value,
    imports: Option<Option<ObjectId>>,
) {
    let object = imports.flatten().map_or(Value::Undefined, Value::from);
    cx.queue(vec![promise, object], move |cx, values| {
        let module = compile(cx, &bytes, options).and_then(|state| cx.create("Module", state));
        match module {
            Ok(module) if imports.is_some() => {
                instantiate_later(cx, module, values[1].as_object(), values[0], true);
            }
            result => settle(cx, values[0], result),
        }
    });
}

/// <https://webassembly.github.io/spec/web-api/#compile-a-potential-webassembly-response>
fn compile_response(cx: &mut Cx, options: Options, imports: Option<Option<ObjectId>>) -> JsResult {
    let source = cx.vm.new_host_promise();
    cx.vm.settle_promise(source, Ok(cx.arg(0)));
    let promise = cx.vm.new_host_promise();
    let object = imports.flatten().map_or(Value::Undefined, Value::from);
    let has_imports = imports.is_some();
    cx.vm.react(source, vec![promise.into(), object], move |vm, values, result| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let cx = &mut Cx::new(vm, &world);
        let started = result.map_err(spook_js::Error::Exception).and_then(|response| {
            let state = check_response(cx, response)?;
            let options = options.clone();
            state.body.read(cx, values.to_vec(), move |cx, values, bytes| match bytes {
                Ok(bytes) => {
                    let imports = has_imports.then(|| values[1].as_object());
                    compile_later(cx, bytes, options, values[0], imports);
                }
                Err(reason) => settle(cx, values[0], Err(spook_js::Error::Exception(reason))),
            })
        });
        if let Err(error) = started {
            settle(cx, values[0], Err(error));
        }
        Ok(Value::Undefined)
    });
    Ok(promise.into())
}

/// Whether a value is a response with a module that this page may use.
fn check_response(cx: &mut Cx, response: Value) -> JsResult<std::rc::Rc<ResponseState>> {
    let Some(state) = cx.state_of::<ResponseState>(response) else {
        return cx.type_error("The argument is not a Response");
    };
    let kind = headers::get(&headers::list(cx, state.headers), "content-type").unwrap_or_default();
    if !kind.trim_matches([' ', '\t']).eq_ignore_ascii_case("application/wasm") {
        return cx.type_error(&format!("The response is of type '{kind}', not 'application/wasm'"));
    }
    if !state.is_ok() {
        return cx.type_error("The response is an error");
    }
    state.body.check_usable(cx)?;
    Ok(state)
}

/// Makes `WebAssembly` in the current realm, with the interfaces that belong there.
pub fn install(vm: &mut Vm, world: &World, (prototypes, constructors): &(Vec<ObjectId>, Vec<Value>)) {
    let namespace = vm.new_object();
    let put = |vm: &mut Vm, name: &str, value: Value| {
        let key = vm.key(name);
        vm.define_value(namespace, key, value, Flags::HIDDEN);
    };
    for (id, constructor) in constructors.iter().enumerate() {
        let interface = world.interface(id as u16);
        if interface.exposed == Exposed::Namespace("WebAssembly") {
            if interface.name == "Module"
                && let Value::Object(constructor) = *constructor
            {
                let [class, class_prototype] = vm.abstract_module_source();
                vm.set_prototype(constructor, Some(class));
                vm.set_prototype(prototypes[id], Some(class_prototype));
            }
            put(vm, interface.name, *constructor);
        }
    }
    let function = function::constructor(vm, &world.wasm);
    put(vm, "Function", function.into());
    for (name, constructor) in vm.wasm_errors() {
        put(vm, name, constructor.into());
    }
    for (name, is_async, op) in OPERATIONS {
        define(vm, namespace, name, 1, move |vm, call| {
            let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
            let result = enter(vm, world, call, call.this(), 0, 1, *op);
            if *is_async { promise_for(vm, result) } else { result }
        });
    }
    let flags = Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0);
    let get_tag = |vm: &mut Vm, _: &spook_js::Call| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let tag = world.wasm.script_tag();
        tag_object(&mut Cx::new(vm, &world), tag)
    };
    accessor(vm, namespace, "JSTag", flags, get_tag, None);
    let tag = vm.new_string("WebAssembly");
    let key = vm.symbol_to_string_tag();
    vm.define_value(namespace, key, tag, Flags::CONFIGURABLE);
    let (global, key) = (vm.global(), vm.key("WebAssembly"));
    vm.define_value(global, key, namespace.into(), Flags::HIDDEN);
}
