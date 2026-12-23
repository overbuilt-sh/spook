//! <https://webassembly.github.io/spec/js-api/#instances>

use super::global::GlobalState;
use super::memory::MemoryState;
use super::module::ModuleState;
use super::suspend::SuspendingState;
use super::table::TableState;
use super::value::{func_of, to_wasm};
use super::{
    HostKind, Kept, Machine, argument, call, count, exception, global, memory, state_of, table, throw,
};
use crate::fetch::body::settle;
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, Flags, JsResult, ObjectId, Tracer, Value};
use spook_wasm::{Extern, ExternType, GlobalType, Import, InstanceId, LinkError, PAGE, Reached, ValType};
use std::rc::Rc;

pub struct InstanceState {
    exports: ObjectId,
}

impl State for InstanceState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.object(self.exports);
    }
}

/// The import object in an argument, which may be missing.
pub fn import_object(cx: &mut Cx, index: usize) -> JsResult<Option<ObjectId>> {
    match cx.arg(index) {
        Value::Undefined => Ok(None),
        Value::Object(object) => Ok(Some(object)),
        _ => cx.type_error("The imports are not an object"),
    }
}

/// Finds what a module imports. The machine holds it until the end of its
/// scope. <https://webassembly.github.io/spec/js-api/#read-the-imports>
pub fn read_imports(cx: &mut Cx, state: &ModuleState, object: Option<ObjectId>) -> JsResult<Vec<Extern>> {
    let imports = state.module.imports();
    if imports.is_empty() {
        return Ok(Vec::new());
    }
    let Some(object) = object else { return cx.type_error("The module needs an import object") };
    let machine = cx.world.wasm.clone();
    let types = machine.store.borrow_mut().import_types(&state.module);
    let mut found = Vec::with_capacity(imports.len());
    for (import, ty) in imports.iter().zip(types) {
        let external = if let Some(external) = own_import(cx, state, &import.module, &import.name) {
            external
        } else {
            let key = cx.vm.key(&import.module);
            let Value::Object(module) = cx.vm.get(object, key)? else {
                return cx.type_error(&format!("The import {:?} is not an object", import.module));
            };
            let key = cx.vm.key(&import.name);
            let value = cx.vm.get(module, key)?;
            read_import(cx, import, value, ty, &found)?
        };
        machine.hold(external.into());
        found.push(external);
    }
    Ok(found)
}

/// A value as what a module wants to import, after the imports before it.
/// <https://webassembly.github.io/esm-integration/js-api/#read-an-import-value>
pub fn read_import(
    cx: &mut Cx,
    import: &Import,
    value: Value,
    ty: ExternType,
    before: &[Extern],
) -> JsResult<Extern> {
    let index = before.iter().filter(|external| matches!(external, Extern::Func(_))).count();
    to_extern(cx, value, ty, index as u32).map_err(|error| match error {
        Failure::Kind(message) => {
            let text = format!("The import {:?} {:?} {message}", import.module, import.name);
            super::error(cx.vm, "LinkError", &text)
        }
        Failure::Error(error) => error,
    })
}

/// An import that comes from the engine itself because of the options.
pub fn own_import(cx: &mut Cx, state: &ModuleState, module: &str, name: &str) -> Option<Extern> {
    let machine = cx.world.wasm.clone();
    if let Some(builtin) = state.builtin(module, name) {
        let ty = builtin.ty(machine.store.borrow_mut().types_mut());
        let id = machine.add_function(cx.vm, HostKind::Builtin(builtin), ty.clone(), 0);
        return Some(Extern::Func(machine.store.borrow_mut().new_host_function(ty, id)));
    }
    if state.options.strings.as_deref() == Some(module) {
        let text = cx.vm.new_string(name);
        let bits = super::value::any_bits(cx.vm, &machine, text);
        let ty = GlobalType { value: ValType::Ref(spook_wasm::RefType::EXTERN.non_null()), mutable: false };
        return Some(Extern::Global(machine.store.borrow_mut().new_global(ty, [bits, 0])));
    }
    None
}

/// Why a value cannot be imported.
enum Failure {
    /// It is not of the right kind, for these words after its name.
    Kind(&'static str),
    Error(Error),
}

/// A value of a script as something a module can import. Whether its type
/// matches is found out later. `index` is how many functions came before.
fn to_extern(cx: &mut Cx, value: Value, ty: ExternType, index: u32) -> Result<Extern, Failure> {
    let machine = cx.world.wasm.clone();
    Ok(match ty {
        ExternType::Func(ty) => {
            if let Some(state) = state_of::<SuspendingState>(cx.vm, value) {
                let kind = HostKind::Suspending(state.function);
                return Ok(Extern::Func(machine.import_script(cx.vm, kind, ty, index)));
            }
            if !cx.vm.is_function(value) {
                return Err(Failure::Kind("is not a function"));
            }
            match func_of(cx.vm, value) {
                Some(func) => Extern::Func(func),
                None => Extern::Func(machine.import_script(cx.vm, HostKind::Script(value), ty, index)),
            }
        }
        ExternType::Global(ty) => match state_of::<GlobalState>(cx.vm, value) {
            Some(state) => Extern::Global(state.global),
            None => Extern::Global(primitive_global(cx, &machine, value, ty)?),
        },
        ExternType::Memory(_) => match state_of::<MemoryState>(cx.vm, value) {
            Some(state) => Extern::Memory(state.memory),
            None => return Err(Failure::Kind("is not a WebAssembly.Memory")),
        },
        ExternType::Table(_) => match state_of::<TableState>(cx.vm, value) {
            Some(state) => Extern::Table(state.table),
            None => return Err(Failure::Kind("is not a WebAssembly.Table")),
        },
        ExternType::Tag(_) => match state_of::<exception::TagState>(cx.vm, value) {
            Some(state) => Extern::Tag(state.tag),
            None => return Err(Failure::Kind("is not a WebAssembly.Tag")),
        },
    })
}

fn primitive_global(
    cx: &mut Cx,
    machine: &Rc<Machine>,
    value: Value,
    ty: GlobalType,
) -> Result<spook_wasm::Global, Failure> {
    let is_right = match ty.value {
        ValType::I32 | ValType::F32 | ValType::F64 => matches!(value, Value::Number(_)),
        ValType::I64 => matches!(value, Value::BigInt(_)),
        ty => !super::value::is_hidden(ty),
    };
    if !is_right {
        return Err(Failure::Kind("is not a WebAssembly.Global or a value of the right type"));
    }
    let bits = match to_wasm(cx.vm, machine, value, ty.value) {
        Ok(bits) => bits,
        Err(Error::Exception(_)) => return Err(Failure::Kind("is not of the right type")),
        Err(error) => return Err(Failure::Error(error)),
    };
    // Only a real global can be mutable, which linking finds out.
    let ty = GlobalType { mutable: false, ..ty };
    Ok(machine.store.borrow_mut().new_global(ty, [bits, 0]))
}

/// Makes an instance and runs its start function. The machine holds it until
/// the end of its scope.
/// <https://webassembly.github.io/spec/js-api/#instantiate-the-core-of-a-webassembly-module>
pub fn instantiate(cx: &mut Cx, state: &ModuleState, imports: &[Extern]) -> JsResult<InstanceId> {
    let instance = link(cx, state, imports)?;
    start(cx, instance)?;
    Ok(instance)
}

/// The same without running anything.
pub fn link(cx: &mut Cx, state: &ModuleState, imports: &[Extern]) -> JsResult<InstanceId> {
    let machine = cx.world.wasm.clone();
    let make = || machine.store.borrow_mut().instantiate(&state.module, imports);
    let before = machine.store.borrow().size();
    let result = match make() {
        Err(LinkError::OutOfMemory) => {
            cx.vm.collect_garbage();
            make()
        }
        result => result,
    };
    let instance = match result {
        Ok(instance) => instance,
        Err(LinkError::Import(index, message)) => {
            let import = &state.module.imports()[index];
            let text = format!("The import {:?} {:?} does not fit: {message}", import.module, import.name);
            return throw(cx.vm, "LinkError", &text);
        }
        Err(LinkError::OutOfMemory) => return cx.vm.throw_range("There is not enough memory"),
        Err(LinkError::Trap(trap)) => return throw(cx.vm, "RuntimeError", &trap.to_string()),
    };
    machine.hold(Reached::Instance(instance));
    let made = machine.store.borrow().size().saturating_sub(before);
    count(cx.vm, 256 + state.module.exports().len() * 64 + made.next_multiple_of(PAGE as usize));
    Ok(instance)
}

pub fn start(cx: &mut Cx, instance: InstanceId) -> JsResult<()> {
    let machine = cx.world.wasm.clone();
    let start = machine.store.borrow().start_function(instance);
    start.map_or(Ok(()), |func| call::run(cx.vm, &machine, func, &[]))
}

/// The object for something that an instance exports.
pub fn export(cx: &mut Cx, external: Extern) -> JsResult {
    match external {
        Extern::Func(func) => {
            let machine = cx.world.wasm.clone();
            Ok(call::function(cx.vm, &machine, func))
        }
        Extern::Table(table) => table::object(cx, table),
        Extern::Memory(memory) => memory::object(cx, memory),
        Extern::Global(global) => global::object(cx, global),
        Extern::Tag(tag) => exception::tag_object(cx, tag),
    }
}

/// <https://webassembly.github.io/spec/js-api/#create-an-exports-object>
pub fn instance_state(cx: &mut Cx, state: &ModuleState, instance: InstanceId) -> JsResult<InstanceState> {
    let machine = cx.world.wasm.clone();
    let exports = cx.vm.new_object_with_prototype(None);
    let externals = machine.store.borrow().exports(instance);
    for (description, external) in state.module.exports().iter().zip(externals) {
        let value = export(cx, external)?;
        let key = cx.vm.key(&description.name);
        cx.vm.define_value(exports, key, value, Flags::ENUMERABLE);
    }
    cx.vm.prevent_extensions(exports)?;
    Ok(InstanceState { exports })
}

pub const INSTANCE: Interface = interface("Instance")
    .in_namespace("WebAssembly")
    .constructor(1, |cx| {
        let state: Rc<ModuleState> = argument(cx, 0, "Module")?;
        let object = import_object(cx, 1)?;
        cx.world.wasm.clone().scope(|| {
            let imports = read_imports(cx, &state, object)?;
            let instance = instantiate(cx, &state, &imports)?;
            let state = instance_state(cx, &state, instance)?;
            cx.construct(state)
        })
    })
    .members(&[Get("exports", |cx| Ok(cx.state::<InstanceState>()?.exports.into()))]);

/// Makes an instance in a task of its own and settles a promise with it, or
/// with both the module and the instance.
/// <https://webassembly.github.io/spec/js-api/#asynchronously-instantiate-a-webassembly-module>
pub fn instantiate_later(
    cx: &mut Cx,
    module: Value,
    object: Option<ObjectId>,
    promise: Value,
    with_module: bool,
) {
    let Some(state) = state_of::<ModuleState>(cx.vm, module) else { return };
    let machine = cx.world.wasm.clone();
    let imports = machine.scope(|| {
        let imports = read_imports(cx, &state, object)?;
        let things = imports.iter().map(|external| (*external).into()).collect();
        let kept = Kept { machine: machine.clone(), things };
        Ok((imports, cx.vm.new_host_object(None, 0, Some(Rc::new(kept)), None)))
    });
    let (imports, kept) = match imports {
        Ok(imports) => imports,
        Err(error) => return settle(cx, promise, Err(error)),
    };
    cx.queue(vec![promise, module, kept.into()], move |cx, values| {
        let result = cx.world.wasm.clone().scope(|| {
            let instance = instantiate(cx, &state, &imports)?;
            let state = instance_state(cx, &state, instance)?;
            let instance = cx.create("Instance", state)?;
            if !with_module {
                return Ok(instance);
            }
            let result = cx.vm.new_object();
            cx.put(result, "module", values[1]);
            cx.put(result, "instance", instance);
            Ok(result.into())
        });
        settle(cx, values[0], result);
    });
}
