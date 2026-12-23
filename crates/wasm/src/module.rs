//! Modules: <https://webassembly.github.io/spec/core/syntax/modules.html>

use std::ops::Range;
use std::sync::Arc;

use crate::code::{Body, Op, Region};
use crate::compile::Exceptions;
use crate::decode;
use crate::reader::CompileError;
use crate::types::{ExternType, GlobalType, MemoryType, RefType, TableType, TypeId, TypeTable};

/// A module that is valid and ready to run. It does not belong to a store, or
/// a thread.
#[derive(Debug, Default)]
pub struct Module {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) types: TypeTable,
    /// The definition behind each type index.
    pub(crate) type_ids: Vec<TypeId>,
    pub(crate) imports: Vec<Import>,
    pub(crate) exports: Vec<Export>,
    // These have what is imported first.
    pub(crate) functions: Vec<TypeId>,
    pub(crate) tables: Vec<TableType>,
    pub(crate) memories: Vec<MemoryType>,
    pub(crate) globals: Vec<GlobalType>,
    pub(crate) tags: Vec<TypeId>,
    pub(crate) imported: Imported,
    /// What defined tables are full of.
    pub(crate) table_values: Vec<Constant>,
    pub(crate) global_values: Vec<Constant>,
    pub(crate) start: Option<u32>,
    pub(crate) elements: Vec<Elements>,
    pub(crate) data_count: Option<u32>,
    pub(crate) data: Vec<Data>,
    pub(crate) customs: Vec<(String, Range<usize>)>,
    /// Functions that something outside of code refers to.
    pub(crate) referenced: Vec<bool>,
    /// The code of all functions, one after the other.
    pub(crate) code: Vec<Op>,
    pub(crate) bodies: Vec<Body>,
    /// Sorted by where they start, outer ones first.
    pub(crate) regions: Vec<Region>,
    pub(crate) exceptions: Exceptions,
}

/// How many of each kind are imported.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Imported {
    pub functions: usize,
    pub tables: usize,
    pub memories: usize,
    pub globals: usize,
    pub tags: usize,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub module: String,
    pub name: String,
    /// Its types are those of [`Module::types`].
    pub ty: ExternType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

#[derive(Clone, Debug)]
pub struct Export {
    pub name: String,
    pub kind: Kind,
    pub(crate) index: u32,
}

/// The value of a constant expression.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Constant {
    Value([u64; 2]),
    Func(u32),
    Global(u32),
    /// Anything longer runs as a function.
    Body(u32),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    Passive,
    Active { index: u32, offset: Constant },
    Declared,
}

#[derive(Debug)]
pub(crate) struct Elements {
    pub ty: RefType,
    pub mode: Mode,
    pub items: Vec<Constant>,
}

#[derive(Debug)]
pub(crate) struct Data {
    pub mode: Mode,
    pub range: Range<usize>,
}

impl Module {
    /// Decodes, validates and compiles a module.
    pub fn new(bytes: &[u8]) -> Result<Self, CompileError> {
        decode::module(bytes.into())
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    pub fn types(&self) -> &TypeTable {
        &self.types
    }

    pub fn imports(&self) -> &[Import] {
        &self.imports
    }

    pub fn exports(&self) -> &[Export] {
        &self.exports
    }

    pub fn export_type(&self, export: &Export) -> ExternType {
        let index = export.index as usize;
        match export.kind {
            Kind::Func => ExternType::Func(self.functions[index]),
            Kind::Table => ExternType::Table(self.tables[index]),
            Kind::Memory => ExternType::Memory(self.memories[index]),
            Kind::Global => ExternType::Global(self.globals[index]),
            Kind::Tag => ExternType::Tag(self.tags[index]),
        }
    }

    /// The contents of all custom sections with a name.
    pub fn custom_sections(&self, name: &str) -> impl Iterator<Item = &[u8]> {
        let sections = self.customs.iter().filter(move |(n, _)| n == name);
        sections.map(|(_, range)| &self.bytes[range.clone()])
    }

    /// Roughly how much memory the module takes.
    pub fn size(&self) -> usize {
        self.bytes.len() + self.code.len() * size_of::<Op>()
    }
}

impl ExternType {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Func(_) => Kind::Func,
            Self::Table(_) => Kind::Table,
            Self::Memory(_) => Kind::Memory,
            Self::Global(_) => Kind::Global,
            Self::Tag(_) => Kind::Tag,
        }
    }
}

impl Kind {
    /// As scripts see it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Func => "function",
            Self::Table => "table",
            Self::Memory => "memory",
            Self::Global => "global",
            Self::Tag => "tag",
        }
    }
}
