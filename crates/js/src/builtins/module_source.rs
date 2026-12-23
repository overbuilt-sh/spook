//! [Source phase imports](https://tc39.es/proposal-source-phase-imports/)

use super::*;

impl Vm {
    /// `%AbstractModuleSource%`, which scripts only find through the classes that inherit from it.
    pub fn abstract_module_source(&mut self) -> ObjectId {
        let known = self.intrinsics().abstract_module_source;
        if known != ObjectId::DANGLING {
            return known;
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
            if let Value::Object(object) = call.this
                && let Kind::ModuleSource(name) = vm.heap[object].kind
            {
                return Ok(vm.new_string(name));
            }
            Ok(Value::Undefined)
        });
        self.intrinsics_mut().abstract_module_source = constructor;
        constructor
    }

    /// An object for the source of a module. The prototype has to inherit from
    /// that of `abstract_module_source`.
    pub fn new_module_source(&mut self, class: &'static str, prototype: ObjectId) -> ObjectId {
        self.heap.new_object(Some(prototype), Kind::ModuleSource(class))
    }
}
