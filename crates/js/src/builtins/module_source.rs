//! [Source phase imports](https://tc39.es/proposal-source-phase-imports/)

use super::*;

impl Vm {
    /// `%AbstractModuleSource%` and its prototype, which scripts only find
    /// through the classes that inherit from them.
    pub fn abstract_module_source(&mut self) -> [ObjectId; 2] {
        let known = self.intrinsics().abstract_module_source;
        if known != ObjectId::DANGLING {
            return [known, self.intrinsics().abstract_module_source_prototype];
        }
        let prototype = self.new_prototype();
        let constructor = self.hidden_constructor(
            "AbstractModuleSource",
            0,
            |vm, _| vm.throw_type("AbstractModuleSource cannot be constructed"),
            prototype,
        );
        let tag = self.names.sym_to_string_tag;
        self.getter(prototype, tag, |vm, call| {
            let name = call.this().as_object().and_then(|object| match &vm.heap[object].kind {
                Kind::Host(host) => host.data.as_ref()?.module_source_name(),
                _ => None,
            });
            Ok(name.map_or(Value::Undefined, |name| vm.new_string(name)))
        });
        let intrinsics = self.intrinsics_mut();
        intrinsics.abstract_module_source = constructor;
        intrinsics.abstract_module_source_prototype = prototype;
        [constructor, prototype]
    }
}
