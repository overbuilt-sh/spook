//! Instantiation:
//! <https://webassembly.github.io/spec/core/exec/modules.html#instantiation>

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use super::{
    Extern, Func, Function, FunctionKind, Global, Instance, InstanceId, Memory, Ref, Store, Table, Tag, Value,
};
use crate::exec::Trap;
use crate::module::{Constant, Mode, Module};
use crate::types::{ExternType, Renumber};

/// Why a module cannot be instantiated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The import with this index is not of the expected type.
    Import(usize, String),
    /// There is not enough memory for the module's memories and tables.
    OutOfMemory,
    Trap(Trap),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Import(_, message) => f.write_str(message),
            Self::OutOfMemory => f.write_str("not enough memory for the module"),
            Self::Trap(trap) => trap.fmt(f),
        }
    }
}

impl std::error::Error for LinkError {}

impl From<Trap> for LinkError {
    fn from(trap: Trap) -> Self {
        Self::Trap(trap)
    }
}

impl Store {
    /// Whether something may be imported as a type of a module.
    fn check_import(&self, external: Extern, expected: &ExternType) -> Result<(), String> {
        let ty = self.extern_type(external);
        if self.types.extern_matches(&ty, expected) {
            return Ok(());
        }
        if ty.kind() != expected.kind() {
            return Err(format!("expected a {}, not a {}", expected.kind().name(), ty.kind().name()));
        }
        Err(format!("the {} is not of the type that the module imports", ty.kind().name()))
    }

    /// The types of what a module imports, as types of the store.
    pub fn import_types(&mut self, module: &Module) -> Vec<ExternType> {
        let types = self.types.import(&module.types);
        module.imports.iter().map(|import| Renumber(&types).external(&import.ty)).collect()
    }

    /// Makes an instance, without running its start function. Imports are in
    /// the order of the module's.
    pub fn instantiate(&mut self, module: &Arc<Module>, imports: &[Extern]) -> Result<InstanceId, LinkError> {
        let types = self.types.import(&module.types);
        let renumber = Renumber(&types);
        let (mut functions, mut tables, mut memories) = (Vec::new(), Vec::new(), Vec::new());
        let (mut globals, mut tags) = (Vec::new(), Vec::new());
        for (index, import) in module.imports.iter().enumerate() {
            let Some(external) = imports.get(index) else {
                return Err(LinkError::Import(index, "missing import".to_owned()));
            };
            self.check_import(*external, &renumber.external(&import.ty))
                .map_err(|message| LinkError::Import(index, message))?;
            match external {
                Extern::Func(Func(index)) => functions.push(*index),
                Extern::Table(Table(index)) => tables.push(*index),
                Extern::Memory(Memory(index)) => memories.push(*index),
                Extern::Global(Global(index)) => globals.push(*index),
                Extern::Tag(Tag(index)) => tags.push(*index),
            }
        }
        for ty in &module.memories[module.imported.memories..] {
            memories.push(self.new_memory(*ty).ok_or(LinkError::OutOfMemory)?.0);
        }
        for ty in &module.tables[module.imported.tables..] {
            tables.push(self.new_table(renumber.table(*ty), 0).ok_or(LinkError::OutOfMemory)?.0);
        }
        for ty in &module.globals[module.imported.globals..] {
            globals.push(self.new_global(renumber.global(*ty), [0; 2]).0);
        }
        for ty in &module.tags[module.imported.tags..] {
            tags.push(self.tags.add(renumber.id(*ty)));
        }
        // Functions refer to the instance, which refers to them.
        let id = self.instances.add(Rc::new(Instance {
            module: Arc::clone(module),
            types: Vec::new(),
            functions: Vec::new(),
            tables: Vec::new(),
            memories: Vec::new(),
            globals: Vec::new(),
            tags: Vec::new(),
            memory: Rc::default(),
            elements: RefCell::default(),
            dropped_data: Vec::new(),
        }));
        for (body, ty) in module.functions[module.imported.functions..].iter().enumerate() {
            let kind = FunctionKind::Defined { instance: id, body: body as u32 };
            functions.push(self.functions.add(Function { ty: renumber.id(*ty), kind }));
        }
        let memory =
            memories.first().map_or_else(Rc::default, |index| Rc::clone(&self.memories[*index].bytes));
        self.instances[id] = Rc::new(Instance {
            module: Arc::clone(module),
            types,
            functions,
            tables,
            memories,
            globals,
            tags,
            memory,
            elements: RefCell::default(),
            dropped_data: module.data.iter().map(|_| Cell::new(false)).collect(),
        });
        self.initialize(id, module)?;
        Ok(InstanceId(id))
    }

    fn initialize(&mut self, id: u32, module: &Module) -> Result<(), LinkError> {
        let instance = Rc::clone(&self.instances[id]);
        let defined = &instance.globals[module.imported.globals..];
        for (global, value) in defined.iter().zip(&module.global_values) {
            self.globals[*global].value = self.evaluate(id, *value)?;
        }
        let defined = &instance.tables[module.imported.tables..];
        for (table, value) in defined.iter().zip(&module.table_values) {
            if !matches!(value, Constant::Value([0, _])) {
                let value = self.evaluate(id, *value)?[0];
                self.tables[*table].items.fill(value);
            }
        }
        let mut segments = Vec::with_capacity(module.elements.len());
        for elements in &module.elements {
            let mut items = Vec::with_capacity(elements.items.len());
            for item in &elements.items {
                items.push(self.evaluate(id, *item)?[0]);
            }
            segments.push(items);
        }
        *instance.elements.borrow_mut() = segments;
        for (segment, elements) in module.elements.iter().enumerate() {
            if let Mode::Active { index, offset } = elements.mode {
                let offset = self.evaluate(id, offset)?[0];
                self.table_init(&instance, index, segment as u32, offset, 0, elements.items.len() as u64)?;
            }
            if !matches!(elements.mode, Mode::Passive) {
                instance.elements.borrow_mut()[segment] = Vec::new();
            }
        }
        for (segment, data) in module.data.iter().enumerate() {
            if let Mode::Active { index, offset } = data.mode {
                let offset = self.evaluate(id, offset)?[0];
                self.memory_init(&instance, index, segment as u32, offset, 0, data.range.len() as u64)?;
                instance.dropped_data[segment].set(true);
            }
        }
        Ok(())
    }

    /// The function to run after instantiation.
    pub fn start_function(&self, instance: InstanceId) -> Option<Func> {
        let instance = &self.instances[instance.0];
        instance.module.start.map(|index| Func(instance.functions[index as usize]))
    }

    fn evaluate(&mut self, instance: u32, constant: Constant) -> Result<Value, Trap> {
        match constant {
            Constant::Value(value) => Ok(value),
            Constant::Global(index) => {
                let global = self.instances[instance].globals[index as usize];
                Ok(self.globals[global].value)
            }
            Constant::Func(index) => {
                Ok([Ref::Func(self.instances[instance].functions[index as usize]).to_bits(), 0])
            }
            Constant::Body(body) => self.run_constant(instance, body),
        }
    }
}
