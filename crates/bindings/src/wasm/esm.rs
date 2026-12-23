//! WebAssembly in graphs of ECMAScript modules:
//! <https://webassembly.github.io/esm-integration/js-api/#esm-integration>

use super::instance::{export, instance_state, instantiate, own_import, read_import};
use super::module::{ModuleState, Options};
use super::value::{is_hidden, to_script};
use super::{Machine, throw};
use crate::webidl::{Cx, world_of};
use spook_js::{HostData, HostImport, HostModule, JsResult, ModuleId, ModuleSource, Tracer, Value, Vm};
use spook_wasm::{Extern, Global, InstanceId, Reached, ValType};
use std::any::Any;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// The module name for strings that a module imports.
const STRINGS: &str = "wasm:js/string-constants";

#[derive(Debug)]
struct WasmModule {
    state: ModuleState,
    /// The `WebAssembly.Module` and `WebAssembly.Instance` for scripts, or
    /// undefined before anything wants them.
    source: Cell<Value>,
    object: Cell<Value>,
    instance: OnceCell<(Rc<Machine>, InstanceId)>,
}

/// A variable of a module's namespace that shows a global.
#[derive(Clone, Copy)]
pub struct LiveExport {
    module: ModuleId,
    export: usize,
    global: Global,
    ty: ValType,
}

/// What the runtime gets for a module that arrived.
/// <https://webassembly.github.io/esm-integration/js-api/#parse-a-webassembly-module>
pub fn parse(bytes: &[u8], address: String) -> ModuleSource {
    let builtins = ["js-string", "js/string"].map(str::to_owned).to_vec();
    let state = match ModuleState::new(bytes, Options { builtins, strings: Some(STRINGS.to_owned()) }) {
        Ok(state) => state,
        Err(message) => return ModuleSource::Invalid("CompileError", message),
    };
    let is_reserved = |name: &str| name.starts_with("wasm:") || name.starts_with("wasm-js:");
    let mut imports = state.external_imports();
    let reserved = imports
        .find(|(module, name)| module.starts_with("wasm-js:") || is_reserved(name))
        .map(|(_, name)| name)
        .or_else(|| state.module.exports().iter().map(|export| &*export.name).find(|name| is_reserved(name)));
    if let Some(name) = reserved {
        return ModuleSource::Invalid("LinkError", format!("The name {name:?} is reserved"));
    }
    drop(imports);
    let module =
        WasmModule { state, source: Cell::default(), object: Cell::default(), instance: OnceCell::new() };
    ModuleSource::Host(Rc::new(module), address)
}

impl HostData for WasmModule {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.source.get());
        tracer.value(self.object.get());
        if let Some((machine, instance)) = self.instance.get() {
            machine.trace(Reached::Instance(*instance), tracer);
        }
    }
}

impl HostModule for WasmModule {
    fn imports(&self) -> Vec<(String, String)> {
        self.state.external_imports().map(|(module, name)| (module.to_owned(), name.to_owned())).collect()
    }

    fn exports(&self) -> Vec<String> {
        self.state.module.exports().iter().map(|export| export.name.to_string()).collect()
    }

    fn source(&self, vm: &mut Vm) -> JsResult {
        if self.source.get().is_undefined()
            && let Some(world) = world_of(vm)
        {
            self.source.set(Cx::new(vm, &world).create("Module", self.state.clone())?);
        }
        Ok(vm.keep(self.source.get()))
    }

    /// <https://webassembly.github.io/esm-integration/js-api/#module-execution>
    fn evaluate(self: Rc<Self>, vm: &mut Vm, id: ModuleId, given: Vec<HostImport>) -> JsResult<()> {
        let Some(world) = world_of(vm) else { return Ok(()) };
        let cx = &mut Cx::new(vm, &world);
        world.wasm.clone().scope(|| self.run(cx, id, given))
    }
}

impl WasmModule {
    fn run(&self, cx: &mut Cx, id: ModuleId, given: Vec<HostImport>) -> JsResult<()> {
        let machine = cx.world.wasm.clone();
        let imports = self.link(cx, &machine, given)?;
        let instance = instantiate(cx, &self.state, &imports)?;
        let state = instance_state(cx, &self.state, instance)?;
        self.object.set(cx.create("Instance", state)?);
        _ = self.instance.set((machine.clone(), instance));
        let externals = machine.store.borrow().exports(instance).to_vec();
        for (index, external) in externals.into_iter().enumerate() {
            let value = if let Extern::Global(global) = external {
                let ty = machine.store.borrow().global_type(global);
                // Reading the variable of a hidden one is an error, as if it
                // never got a value.
                if is_hidden(ty.value) {
                    continue;
                }
                if ty.mutable {
                    let live = LiveExport { module: id, export: index, global, ty: ty.value };
                    machine.live.borrow_mut().push(live);
                }
                let bits = machine.store.borrow().global_get(global)[0];
                to_script(cx.vm, &machine, bits, ty.value)
            } else {
                export(cx, external)?
            };
            cx.vm.set_module_export(id, index, value);
        }
        Ok(())
    }

    fn link(&self, cx: &mut Cx, machine: &Rc<Machine>, given: Vec<HostImport>) -> JsResult<Vec<Extern>> {
        let types = machine.store.borrow_mut().import_types(&self.state.module);
        let mut given = given.into_iter();
        let mut found = Vec::new();
        for (import, ty) in self.state.module.imports().iter().zip(types) {
            let external = if let Some(external) = own_import(cx, &self.state, &import.module, &import.name) {
                external
            } else {
                let external = match given.next() {
                    Some(HostImport::Value(value)) => Some(read_import(cx, import, value, ty, &found)?),
                    // Another module of ours, whose globals are shared and not copied.
                    Some(HostImport::Module(module, export)) => {
                        let module: Rc<dyn Any> = module;
                        let module = module.downcast::<Self>().ok();
                        module.and_then(|module| {
                            let (machine, instance) = module.instance.get()?;
                            machine.store.borrow().exports(*instance).get(export).copied()
                        })
                    }
                    Some(HostImport::Uninitialized) | None => None,
                };
                match external {
                    Some(external) => external,
                    None => {
                        let text =
                            format!("The import {:?} {:?} has no value yet", import.module, import.name);
                        return throw(cx.vm, "LinkError", &text);
                    }
                }
            };
            machine.hold(external.into());
            found.push(external);
        }
        Ok(found)
    }
}

/// Shows scripts the current values of globals that modules export.
pub fn refresh_exports(vm: &mut Vm, machine: &Rc<Machine>) {
    machine.live.borrow_mut().retain(|live| vm.is_module_alive(live.module));
    let count = machine.live.borrow().len();
    for index in 0..count {
        let LiveExport { module, export, global, ty } = machine.live.borrow()[index];
        let bits = machine.store.borrow().global_get(global)[0];
        let value = to_script(vm, machine, bits, ty);
        vm.set_module_export(module, export, value);
    }
}

/// `WebAssembly.namespaceInstance(namespace)`
pub fn namespace_instance(cx: &mut Cx) -> JsResult {
    let module: Option<Rc<dyn Any>> = cx.vm.host_module_of(cx.arg(0)).map(|module| module as _);
    let module = module.and_then(|module| module.downcast::<WasmModule>().ok());
    match module.map(|module| module.object.get()) {
        Some(object @ Value::Object(_)) => Ok(object),
        _ => cx.type_error("The argument is not the namespace of a WebAssembly module that ran"),
    }
}
