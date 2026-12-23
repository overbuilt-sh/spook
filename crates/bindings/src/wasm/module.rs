//! <https://webassembly.github.io/spec/js-api/#modules>

use super::strings::Builtin;
use super::{argument, count, throw};
use crate::html::policy;
use crate::html::structured_clone::new_buffer;
use crate::webidl::Member::Static;
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_wasm::{ExternType, GlobalType, Module, ValType};
use std::rc::Rc;
use std::sync::Arc;

/// `WebAssemblyCompileOptions`
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The sets of functions that need no import object.
    pub builtins: Vec<String>,
    /// The module name whose imports are strings with their own names.
    pub strings: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ModuleState {
    pub module: Arc<Module>,
    pub options: Arc<Options>,
}

impl State for ModuleState {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.module.size());
    }

    fn module_source_name(&self) -> Option<&'static str> {
        Some("WebAssembly.Module")
    }
}

/// The options in an argument.
pub fn options(cx: &mut Cx, index: usize) -> JsResult<Options> {
    let dict = cx.dict(index)?;
    let builtins = match cx.member(dict, "builtins")? {
        None => Vec::new(),
        Some(list) if list.is_object() => {
            let names = cx.vm.values_of(list)?;
            names.into_iter().map(|name| cx.text(name)).collect::<JsResult<_>>()?
        }
        Some(_) => return cx.type_error("The builtins are not a list"),
    };
    let strings = cx.member(dict, "importedStringConstants")?.filter(|name| *name != Value::Null);
    let strings = strings.map(|name| cx.text(name)).transpose()?;
    Ok(Options { builtins, strings })
}

/// A copy of the bytes in an argument.
pub fn source(cx: &mut Cx, index: usize) -> JsResult<Vec<u8>> {
    match cx.vm.buffer_source_bytes(cx.arg(index)) {
        Some(bytes) => Ok(bytes),
        None => cx.type_error("The argument is not an ArrayBuffer or a view on one"),
    }
}

impl ModuleState {
    pub fn new(bytes: &[u8], options: Options) -> Result<Self, String> {
        let module = Module::new(bytes).map_err(|error| error.to_string())?;
        let state = Self { module: Arc::new(module), options: Arc::new(options) };
        state.check_options()?;
        Ok(state)
    }

    /// The function that an import refers to because of the options.
    pub fn builtin(&self, module: &str, name: &str) -> Option<Builtin> {
        Builtin::find(&self.options.builtins, module, name)
    }

    /// The module and name of what scripts have to provide.
    pub fn external_imports(&self) -> impl Iterator<Item = (&str, &str)> {
        let names = self.module.imports().iter().map(|import| (&*import.module, &*import.name));
        names.filter(|(module, name)| !self.is_string(module) && self.builtin(module, name).is_none())
    }

    fn is_string(&self, module: &str) -> bool {
        self.options.strings.as_deref() == Some(module)
    }

    /// <https://webassembly.github.io/spec/js-api/#validate-builtins-and-imported-string-for-a-webassembly-module>
    fn check_options(&self) -> Result<(), String> {
        let sets = &self.options.builtins;
        if (1..sets.len()).any(|index| sets[..index].contains(&sets[index])) {
            return Err("a set of builtins is enabled twice".to_owned());
        }
        let mut types = None;
        for import in self.module.imports() {
            let is_fine = if self.is_string(&import.module) {
                let global = match import.ty {
                    ExternType::Global(GlobalType { value: ValType::Ref(ty), mutable: false }) => Some(ty),
                    _ => None,
                };
                global.is_some_and(|ty| ty.heap == spook_wasm::Heap::Extern)
            } else if let Some(builtin) = self.builtin(&import.module, &import.name) {
                let types = types.get_or_insert_with(|| self.module.types().clone());
                let ty = builtin.ty(types);
                let ty = types.add_function(ty);
                types.extern_matches(&ExternType::Func(ty), &import.ty)
            } else {
                true
            };
            if !is_fine {
                return Err(format!("the import {:?} {:?} is of another type", import.module, import.name));
            }
        }
        Ok(())
    }
}

/// Compiles, or throws a `CompileError`.
pub fn compile(cx: &mut Cx, bytes: &[u8], options: Options) -> JsResult<ModuleState> {
    if !policy::allows_wasm(cx) {
        return throw(cx.vm, "CompileError", "The policy of this page does not allow WebAssembly");
    }
    match ModuleState::new(bytes, options) {
        Ok(state) => {
            count(cx.vm, state.module.size());
            Ok(state)
        }
        Err(message) => throw(cx.vm, "CompileError", &message),
    }
}

pub const MODULE: Interface = interface("Module")
    .in_namespace("WebAssembly")
    .constructor(1, |cx| {
        let bytes = source(cx, 0)?;
        let options = options(cx, 1)?;
        let state = compile(cx, &bytes, options)?;
        cx.construct(state)
    })
    .members(&[
        Static("exports", 1, |cx| {
            let state: Rc<ModuleState> = argument(cx, 0, "Module")?;
            let mut list = Vec::new();
            for export in state.module.exports() {
                list.push(describe(cx, &[("name", &export.name), ("kind", export.kind.name())]));
            }
            Ok(cx.vm.new_array(list).into())
        }),
        Static("imports", 1, |cx| {
            let state: Rc<ModuleState> = argument(cx, 0, "Module")?;
            let mut list = Vec::new();
            for import in state.module.imports() {
                let is_known = state.builtin(&import.module, &import.name).is_some();
                if !is_known && !state.is_string(&import.module) {
                    let kind = import.ty.kind().name();
                    let parts = [("module", &*import.module), ("name", &import.name), ("kind", kind)];
                    list.push(describe(cx, &parts));
                }
            }
            Ok(cx.vm.new_array(list).into())
        }),
        Static("customSections", 2, |cx| {
            let state: Rc<ModuleState> = argument(cx, 0, "Module")?;
            // Names in modules are well-formed, so no other text is one.
            let name = cx.vm.to_js_string(cx.arg(1))?;
            if !name.is_well_formed() {
                return Ok(cx.vm.new_array(Vec::new()).into());
            }
            let name = name.to_string();
            let sections: Vec<Vec<u8>> = state.module.custom_sections(&name).map(<[u8]>::to_vec).collect();
            let mut list = Vec::new();
            for section in sections {
                list.push(new_buffer(cx, section)?);
            }
            Ok(cx.vm.new_array(list).into())
        }),
    ]);

fn describe(cx: &mut Cx, parts: &[(&str, &str)]) -> Value {
    let object = cx.vm.new_object();
    for (name, text) in parts {
        let text = cx.vm.new_string(text);
        cx.put(object, name, text);
    }
    object.into()
}
