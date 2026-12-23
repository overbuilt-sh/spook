//! Everything that exists at run time:
//! <https://webassembly.github.io/spec/core/exec/runtime.html>

mod arena;
mod collect;
mod instantiate;
mod reference;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::exec::{Activation, Frame, Trap};
use crate::limits;
use crate::module::Module;
use crate::types::{
    ExternType, FuncType, GlobalType, Limits, MemoryType, RefType, TableType, TypeId, TypeTable, ValType,
};
pub use arena::Arena;
pub use collect::Reached;
pub use instantiate::LinkError;
pub use reference::Ref;

/// The bytes of a memory, which the host may read and write as well.
pub type SharedBytes = Rc<RefCell<Vec<u8>>>;

pub const PAGE: u64 = 1 << 16;
/// How much all memories and tables of a store may take together.
const MOST_BYTES: u64 = 4 << 30;

macro_rules! handles {
    ($($(#[$doc:meta])* $name:ident)*) => {
        $($(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(pub(crate) u32);)*
    };
}
handles! {
    InstanceId
    Func
    Table
    Memory
    Global
    Tag
}

impl Func {
    pub fn to_ref(self) -> Ref {
        Ref::Func(self.0)
    }

    /// The function that a slot refers to.
    pub fn from_ref(bits: u64) -> Option<Self> {
        Ref::func(bits).map(Self)
    }
}

/// Something that modules import and export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extern {
    Func(Func),
    Table(Table),
    Memory(Memory),
    Global(Global),
    Tag(Tag),
}

/// A value as slots of the interpreter's stack. Only vectors use the second.
pub type Value = [u64; 2];

#[derive(Debug)]
pub(crate) struct Function {
    pub ty: TypeId,
    pub kind: FunctionKind,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FunctionKind {
    /// A body in the module of an instance.
    Defined { instance: u32, body: u32 },
    /// A function of the host, under a number that the host knows.
    Host(u64),
}

#[derive(Debug)]
pub(crate) struct TableData {
    pub ty: TableType,
    pub items: Vec<u64>,
}

#[derive(Debug)]
pub(crate) struct MemoryData {
    pub ty: MemoryType,
    pub bytes: SharedBytes,
}

#[derive(Debug)]
pub(crate) struct GlobalData {
    pub ty: GlobalType,
    pub value: Value,
}

/// A structure or an array.
#[derive(Debug)]
pub(crate) struct Object {
    pub ty: TypeId,
    pub contents: Contents,
}

#[derive(Debug)]
pub(crate) enum Contents {
    Struct(Box<[u64]>),
    /// Elements in as many bytes as they take in memory.
    Array {
        bytes: Box<[u8]>,
        size: u8,
    },
}

#[derive(Debug)]
pub(crate) struct Exception {
    pub tag: u32,
    pub values: Box<[u64]>,
}

#[derive(Debug)]
pub(crate) struct Instance {
    pub module: Arc<Module>,
    /// The store's numbers of the module's types.
    pub types: Vec<TypeId>,
    pub functions: Vec<u32>,
    pub tables: Vec<u32>,
    pub memories: Vec<u32>,
    pub globals: Vec<u32>,
    pub tags: Vec<u32>,
    /// The first memory, or an empty one.
    pub memory: SharedBytes,
    /// What is left of the module's segments.
    pub elements: RefCell<Vec<Vec<u64>>>,
    pub dropped_data: Vec<Cell<bool>>,
}

/// Has all instances that may refer to each other, and runs their code.
pub struct Store {
    pub(crate) types: TypeTable,
    pub(crate) instances: Arena<Rc<Instance>>,
    pub(crate) functions: Arena<Function>,
    pub(crate) tables: Arena<TableData>,
    pub(crate) memories: Arena<MemoryData>,
    pub(crate) globals: Arena<GlobalData>,
    pub(crate) tags: Arena<TypeId>,
    pub(crate) objects: Arena<Object>,
    pub(crate) exceptions: Arena<Exception>,

    /// In bytes, by structures and arrays since the last collection.
    pub(crate) allocated: usize,
    pub(crate) collect_at: usize,
    /// Collect at every opportunity, to find what the collector misses.
    stress: bool,
    /// What memories and tables take.
    reserved: u64,
    mark: u32,
    /// What structures and arrays that were marked take.
    marked: usize,
    /// Memories that grew since the host last asked.
    pub(crate) grown: Vec<Memory>,

    /// The slots of all frames.
    pub(crate) stack: Vec<u64>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) activations: Vec<Activation>,
    pub(crate) current: Frame,
    /// The first slot that nothing uses while the host does something.
    pub(crate) top: usize,
    /// Branches and calls until the host gets a chance to stop.
    pub(crate) fuel: u32,
}

/// Structures and arrays that may be allocated before the first collection.
pub(crate) const FIRST_COLLECTION: usize = 16 << 20;

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("instances", &self.instances.len()).finish_non_exhaustive()
    }
}

impl Store {
    pub fn new() -> Self {
        Self {
            types: TypeTable::default(),
            instances: Arena::default(),
            functions: Arena::default(),
            tables: Arena::default(),
            memories: Arena::default(),
            globals: Arena::default(),
            tags: Arena::default(),
            objects: Arena::default(),
            exceptions: Arena::default(),
            allocated: 0,
            collect_at: FIRST_COLLECTION,
            stress: false,
            reserved: 0,
            mark: 1,
            marked: 0,
            grown: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            activations: Vec::new(),
            current: Frame::OUTSIDE,
            top: 0,
            fuel: crate::exec::FUEL,
        }
    }

    /// Whether to collect garbage at every opportunity, which is for tests.
    pub fn set_stress(&mut self, stress: bool) {
        self.stress = stress;
        self.collect_at = if stress { 0 } else { FIRST_COLLECTION };
    }

    pub fn types(&self) -> &TypeTable {
        &self.types
    }

    /// How many bytes everything takes, except for what scripts keep of
    /// memories that are gone.
    pub fn size(&self) -> usize {
        self.allocated + usize::try_from(self.reserved).unwrap_or(usize::MAX)
    }

    pub fn types_mut(&mut self) -> &mut TypeTable {
        &mut self.types
    }

    // Functions.

    /// A function of the host. `id` comes back when it is called.
    pub fn new_host_function(&mut self, ty: FuncType, id: u64) -> Func {
        let ty = self.types.add_function(ty);
        self.new_host_function_of(ty, id)
    }

    /// The same for a type of the store's.
    pub fn new_host_function_of(&mut self, ty: TypeId, id: u64) -> Func {
        Func(self.functions.add(Function { ty, kind: FunctionKind::Host(id) }))
    }

    pub fn func_type(&self, func: Func) -> &FuncType {
        self.types.func(self.functions[func.0].ty).expect("functions have function types")
    }

    /// The number that a function of the host was made with.
    pub fn host_id(&self, func: Func) -> Option<u64> {
        match self.functions[func.0].kind {
            FunctionKind::Host(id) => Some(id),
            FunctionKind::Defined { .. } => None,
        }
    }

    /// The function's index in its module, which scripts see as its name.
    pub fn func_index(&self, func: Func) -> u32 {
        match self.functions[func.0].kind {
            FunctionKind::Defined { instance, body } => {
                body + self.instances[instance].module.imported.functions as u32
            }
            FunctionKind::Host(_) => 0,
        }
    }

    // Memories.

    /// Allocates bytes, or fails before the system does.
    fn reserve(&mut self, bytes: u64) -> bool {
        match self.reserved.checked_add(bytes) {
            Some(total) if total <= MOST_BYTES => {
                self.reserved = total;
                true
            }
            _ => false,
        }
    }

    pub fn new_memory(&mut self, ty: MemoryType) -> Option<Memory> {
        let length = ty.limits.min.checked_mul(PAGE)?;
        let size = usize::try_from(length).ok()?;
        if length > MOST_BYTES || !self.reserve(length) {
            return None;
        }
        if Vec::<u8>::new().try_reserve_exact(size).is_err() {
            self.reserved -= length;
            return None;
        }
        // Zeros that come straight from the system cost nothing until used.
        let bytes = Rc::new(RefCell::new(vec![0; size]));
        Some(Memory(self.memories.add(MemoryData { ty, bytes })))
    }

    pub fn memory_type(&self, memory: Memory) -> MemoryType {
        let data = &self.memories[memory.0];
        let pages = data.bytes.borrow().len() as u64 / PAGE;
        MemoryType { limits: Limits { min: pages, ..data.ty.limits }, ..data.ty }
    }

    pub fn memory_bytes(&self, memory: Memory) -> &SharedBytes {
        &self.memories[memory.0].bytes
    }

    /// Adds pages. Returns how many there were.
    pub fn grow_memory(&mut self, memory: Memory, delta: u64) -> Option<u64> {
        let data = &self.memories[memory.0];
        let bytes = Rc::clone(&data.bytes);
        let mut bytes = bytes.try_borrow_mut().ok()?;
        let most = if data.ty.is_64 { limits::MEMORY_64 } else { limits::MEMORY_32 };
        let most = data.ty.limits.max.map_or(most, |max| max.min(most)).min(MOST_BYTES / PAGE);
        let old = bytes.len() as u64 / PAGE;
        let new = old.checked_add(delta).filter(|new| *new <= most)?;
        if !self.reserve(delta * PAGE) {
            return None;
        }
        if delta > 0 {
            let added = (delta * PAGE) as usize;
            // Growing by half as much again keeps many small steps cheap.
            let extra = (bytes.len() / 2).max(added).min((most * PAGE) as usize - bytes.len());
            if bytes.capacity() - bytes.len() < added
                && bytes.try_reserve_exact(extra).is_err()
                && bytes.try_reserve_exact(added).is_err()
            {
                self.reserved -= delta * PAGE;
                return None;
            }
            bytes.resize((new * PAGE) as usize, 0);
        }
        self.grown.push(memory);
        Some(old)
    }

    #[inline]
    pub fn has_grown(&self) -> bool {
        !self.grown.is_empty()
    }

    /// Memories that grew since the last call, even if by nothing.
    pub fn take_grown(&mut self) -> Vec<Memory> {
        std::mem::take(&mut self.grown)
    }

    // Tables.

    pub fn new_table(&mut self, ty: TableType, value: u64) -> Option<Table> {
        if ty.limits.min > limits::TABLE_SIZE || !self.reserve(ty.limits.min * 8) {
            return None;
        }
        let items = vec![value; ty.limits.min as usize];
        Some(Table(self.tables.add(TableData { ty, items })))
    }

    pub fn table_type(&self, table: Table) -> TableType {
        let data = &self.tables[table.0];
        TableType { limits: Limits { min: data.items.len() as u64, ..data.ty.limits }, ..data.ty }
    }

    pub fn table_get(&self, table: Table, index: u64) -> Option<u64> {
        self.tables[table.0].items.get(usize::try_from(index).ok()?).copied()
    }

    /// Returns whether there is such an element.
    pub fn table_set(&mut self, table: Table, index: u64, value: u64) -> bool {
        let items = &mut self.tables[table.0].items;
        match usize::try_from(index).ok().and_then(|index| items.get_mut(index)) {
            Some(item) => {
                *item = value;
                true
            }
            None => false,
        }
    }

    pub fn grow_table(&mut self, table: Table, delta: u64, value: u64) -> Option<u64> {
        let data = &self.tables[table.0];
        let old = data.items.len() as u64;
        let most = data.ty.limits.max.unwrap_or(u64::MAX).min(limits::TABLE_SIZE);
        let new = old.checked_add(delta).filter(|new| *new <= most)?;
        if !self.reserve(delta * 8) {
            return None;
        }
        self.tables[table.0].items.resize(new as usize, value);
        Some(old)
    }

    // Globals.

    pub fn new_global(&mut self, ty: GlobalType, value: Value) -> Global {
        Global(self.globals.add(GlobalData { ty, value }))
    }

    pub fn global_type(&self, global: Global) -> GlobalType {
        self.globals[global.0].ty
    }

    pub fn global_get(&self, global: Global) -> Value {
        self.globals[global.0].value
    }

    pub fn global_set(&mut self, global: Global, value: Value) {
        self.globals[global.0].value = value;
    }

    // Exceptions.

    pub fn new_tag(&mut self, params: &[ValType]) -> Tag {
        let ty = self.types.add_function(FuncType { params: params.into(), results: [].into() });
        Tag(self.tags.add(ty))
    }

    pub fn tag_params(&self, tag: Tag) -> &[ValType] {
        self.types.func(self.tags[tag.0]).map_or(&[], |ty| &ty.params)
    }

    /// Makes an exception with the slots of its values.
    pub fn new_exception(&mut self, tag: Tag, values: &[u64]) -> Ref {
        self.allocated += values.len() * 8 + 64;
        Ref::Exception(self.exceptions.add(Exception { tag: tag.0, values: values.into() }))
    }

    pub fn exception(&self, exception: u32) -> Option<(Tag, &[u64])> {
        self.exceptions.get(exception).map(|e| (Tag(e.tag), &*e.values))
    }

    // Exports.

    pub fn module(&self, instance: InstanceId) -> &Arc<Module> {
        &self.instances[instance.0].module
    }

    /// What an instance exports, in the order of the module's exports.
    pub fn exports(&self, instance: InstanceId) -> Vec<Extern> {
        use crate::module::Kind;
        let instance = &self.instances[instance.0];
        let external = |export: &crate::module::Export| {
            let index = export.index as usize;
            match export.kind {
                Kind::Func => Extern::Func(Func(instance.functions[index])),
                Kind::Table => Extern::Table(Table(instance.tables[index])),
                Kind::Memory => Extern::Memory(Memory(instance.memories[index])),
                Kind::Global => Extern::Global(Global(instance.globals[index])),
                Kind::Tag => Extern::Tag(Tag(instance.tags[index])),
            }
        };
        instance.module.exports.iter().map(external).collect()
    }

    /// The current type, with the size that something has now.
    pub fn extern_type(&self, external: Extern) -> ExternType {
        match external {
            Extern::Func(func) => ExternType::Func(self.functions[func.0].ty),
            Extern::Table(table) => ExternType::Table(self.table_type(table)),
            Extern::Memory(memory) => ExternType::Memory(self.memory_type(memory)),
            Extern::Global(global) => ExternType::Global(self.global_type(global)),
            Extern::Tag(tag) => ExternType::Tag(self.tags[tag.0]),
        }
    }

    // Arrays of 16-bit numbers, which are strings to the host.

    fn units(&self, array: u64) -> Option<&[u8]> {
        match &self.objects.get(Ref::object(array)?)?.contents {
            Contents::Array { bytes, size: 2 } => Some(bytes),
            _ => None,
        }
    }

    /// Reads a part of an array, or `None` if it does not have that.
    pub fn read_units(&self, array: u64, start: u32, end: u32) -> Option<Vec<u16>> {
        let part = self.units(array)?.get(start as usize * 2..end as usize * 2)?;
        Some(part.as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit)).collect())
    }

    /// Writes into an array. Returns whether there was enough space.
    pub fn write_units(&mut self, array: u64, start: u32, units: impl ExactSizeIterator<Item = u16>) -> bool {
        let Some(object) = Ref::object(array).and_then(|index| self.objects.get_mut(index)) else {
            return false;
        };
        let Contents::Array { bytes, size: 2 } = &mut object.contents else { return false };
        let start = start as usize * 2;
        let Some(part) = bytes.get_mut(start..start + units.len() * 2) else { return false };
        for (place, unit) in part.as_chunks_mut::<2>().0.iter_mut().zip(units) {
            *place = unit.to_le_bytes();
        }
        true
    }

    // References.

    /// Whether a reference that is not null matches a heap type.
    pub fn ref_is(&self, value: u64, expected: RefType) -> bool {
        match Ref::from_bits(value) {
            None => expected.nullable,
            Some(value) => value.is(expected.heap, &self.types, &self.functions, &self.objects),
        }
    }

    /// Allocates a structure or an array.
    pub(crate) fn new_object(&mut self, ty: TypeId, contents: Contents) -> u64 {
        self.allocated += contents.size();
        Ref::Object(self.objects.add(Object { ty, contents })).to_bits()
    }
}

impl Contents {
    pub fn size(&self) -> usize {
        64 + match self {
            Self::Struct(fields) => fields.len() * 8,
            Self::Array { bytes, .. } => bytes.len(),
        }
    }

    /// Zeros for an array, unless it would be too large.
    pub fn new_array(size: usize, count: u32) -> Result<Vec<u8>, Trap> {
        /// The size other engines stop at.
        const MOST: usize = 1 << 30;
        let length = size * count as usize;
        if length > MOST || Vec::<u8>::new().try_reserve_exact(length).is_err() {
            return Err(Trap::ArrayTooLarge);
        }
        Ok(vec![0; length])
    }
}
