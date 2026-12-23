//! Modules of the host's, such as those made of WebAssembly, and what
//! `import source` gets from them:
//! <https://tc39.es/proposal-source-phase-imports/>

use super::module::{Binding, Request, Resolution, Status};
use super::*;
use crate::heap::Atom;
use crate::host::{HostImport, HostModule};
use crate::syntax::ast::Phase;

impl Vm {
    pub(super) fn fill_host_module(&mut self, id: ModuleId, host: Rc<dyn HostModule>) {
        let mut requests: Vec<Request> = Vec::new();
        let mut imports = Vec::new();
        for (specifier, name) in host.imports() {
            let index = requests.iter().position(|request| request.specifier == specifier);
            let index = index.unwrap_or_else(|| {
                requests.push(Request { specifier, kind: None, phase: Phase::Evaluation, module: None });
                requests.len() - 1
            });
            imports.push((index, self.heap.intern(&JsString::from(name.as_str()))));
        }
        let exports: Vec<(Atom, u32)> = (host.exports().iter().zip(0..))
            .map(|(name, slot)| (self.heap.intern(&JsString::from(name.as_str())), slot))
            .collect();
        let environment = self.heap.new_environment(None, vec![Value::Empty; exports.len()]);
        let module = &mut self.modules[id];
        module.requests = requests;
        module.host_imports = imports;
        module.local_exports = exports;
        module.environment = Some(environment);
        module.host = Some(host);
        module.status = Status::Unlinked;
    }

    pub(super) fn evaluate_host_module(&mut self, id: ModuleId, host: Rc<dyn HostModule>) -> JsResult<()> {
        let mut imports = Vec::new();
        for (request, name) in self.modules[id].host_imports.clone() {
            let target = self.requested(id, request);
            imports.push(match self.resolve_export(target, name, &mut Vec::new())? {
                Resolution::Found(module, Binding::Variable(slot)) => self.host_import(module, slot),
                Resolution::Found(module, binding) => HostImport::Value(self.module_value(module, binding)?),
                Resolution::Missing | Resolution::Ambiguous => HostImport::Uninitialized,
            });
        }
        let realm = self.modules[id].realm;
        self.in_realm(realm, |vm| host.evaluate(vm, id, imports))
    }

    fn host_import(&mut self, module: ModuleId, slot: u32) -> HostImport {
        let module = &self.modules[module];
        if let Some(host) = &module.host {
            return HostImport::Module(Rc::clone(host), slot as usize);
        }
        let environment = module.environment.map(|environment| &self.heap.environments[environment]);
        match environment.and_then(|environment| environment.slots.get(slot as usize)) {
            None | Some(Value::Empty) => HostImport::Uninitialized,
            Some(value) => {
                let value = *value;
                HostImport::Value(self.keep(value))
            }
        }
    }

    /// Gives an export of a host's module a value, unless the module is gone.
    pub fn set_module_export(&mut self, id: ModuleId, export: usize, value: Value) {
        let environment = self.modules[id].environment;
        let slots = environment.map(|environment| &mut self.heap.environments[environment].slots);
        if let Some(slot) = slots.and_then(|slots| slots.get_mut(export)) {
            *slot = value;
        }
    }

    /// Whether the realm of a module is still there.
    pub fn is_module_alive(&self, id: ModuleId) -> bool {
        self.modules[id].environment.is_some()
    }

    /// The host's module that a namespace object belongs to.
    pub fn host_module_of(&self, namespace: Value) -> Option<Rc<dyn HostModule>> {
        let Kind::Namespace(namespace) = &self.heap[namespace.as_object()?].kind else { return None };
        self.modules[ModuleId(namespace.module)].host.clone()
    }
}
