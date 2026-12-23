//! Decoding and validating modules, section by section:
//! <https://webassembly.github.io/spec/core/binary/modules.html>

use std::collections::HashSet;
use std::sync::Arc;

use crate::compile::{self, Compiled};
use crate::limits;
use crate::module::{Constant, Data, Elements, Export, Import, Kind, Mode, Module};
use crate::reader::{Reader, Result};
use crate::types::{
    Composite, ExternType, Field, FuncType, GlobalType, Limits, MemoryType, RefType, Storage, SubType,
    TableType, TypeId, ValType,
};

/// Code of at least this size is compiled on several threads.
const PARALLEL_BYTES: usize = 1 << 18;
const MOST_THREADS: usize = 4;

/// The order of sections, by their number.
const ORDER: [u8; 14] = [0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 12, 13, 11, 6];

pub fn module(bytes: Arc<[u8]>) -> Result<Module> {
    let mut reader = Reader::new(&bytes, 0);
    if bytes.len() > limits::MODULE_BYTES {
        return reader.fail("the module is larger than 1 GiB");
    }
    if reader.array().ok() != Some(*b"\0asm") {
        return Reader::new(&bytes, 0).fail("magic header not detected");
    }
    if reader.array().ok() != Some([1, 0, 0, 0]) {
        return Reader::new(&bytes, 4).fail("unknown binary version");
    }
    let mut module = Module::default();
    let mut last = 0;
    let mut bodies = None;
    while !reader.is_at_end() {
        let id = reader.byte()?;
        let length = reader.u32()? as usize;
        let mut section = reader.part(length)?;
        if id == 0 {
            let name = section.name()?.to_owned();
            let start = section.offset();
            module.customs.push((name, start..start + section.remaining()));
            continue;
        }
        let Some(order) = ORDER.get(usize::from(id)) else {
            return section.fail(format!("malformed section id {id}"));
        };
        if *order <= last {
            return section.fail("unexpected content after last section");
        }
        last = *order;
        match id {
            1 => module.read_types(&mut section)?,
            2 => module.read_imports(&mut section)?,
            3 => module.read_functions(&mut section)?,
            4 => module.read_tables(&mut section)?,
            5 => module.read_memories(&mut section)?,
            6 => module.read_globals(&mut section)?,
            7 => module.read_exports(&mut section)?,
            8 => module.read_start(&mut section)?,
            9 => module.read_elements(&mut section)?,
            10 => bodies = Some(module.read_code(&mut section)?),
            11 => module.read_data(&mut section)?,
            12 => module.data_count = Some(section.u32()?),
            _ => module.read_tags(&mut section)?,
        }
        if !section.is_at_end() {
            return section.fail("section size mismatch");
        }
        module.exceptions.has_new |= section.has_exn;
    }
    let bodies = bodies.unwrap_or_default();
    if bodies.len() != module.functions.len() - module.imported.functions {
        return reader.fail("function and code section have inconsistent lengths");
    }
    if module.data_count.is_some_and(|count| count as usize != module.data.len()) {
        return reader.fail("data count and data section have inconsistent lengths");
    }
    module.compile(&bodies)?;
    if module.exceptions.has_old && module.exceptions.has_new {
        return reader.fail("module uses a mix of legacy and new exception handling");
    }
    module.bytes = Arc::clone(&bytes);
    Ok(module)
}

impl Module {
    fn type_id(&self, reader: &Reader, index: u32) -> Result<TypeId> {
        match self.type_ids.get(index as usize) {
            Some(id) => Ok(*id),
            None => reader.fail(format!("unknown type {index}")),
        }
    }

    fn read_types(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::TYPES, "types")? {
            let start = self.type_ids.len() as u32;
            let mut count = 1;
            if reader.peek() == Some(0x4e) {
                reader.byte()?;
                count = reader.count(limits::GROUP_TYPES, "types in a group")? as u32;
            }
            if start as usize + count as usize > limits::TYPES {
                return reader.fail("too many types");
            }
            let mut group = Vec::with_capacity(count as usize);
            for index in start..start + count {
                let ids = &self.type_ids;
                // Those of the same group do not have their final number yet.
                let lookup = |i: u32| match ids.get(i as usize) {
                    Some(id) => Some(*id),
                    None => (i < start + count).then_some(TypeId(i)),
                };
                let ty = sub_type(reader, &lookup)?;
                if ty.supertype.is_some_and(|parent| parent.0 >= index) {
                    return reader.fail("unknown type: a supertype has to come first");
                }
                group.push(ty);
            }
            let offset = reader.offset();
            let first = self.types.add_group(group, start);
            self.type_ids.extend((0..count).map(|i| TypeId(first.0 + i)));
            let failed = |message: &str| Reader::new(&[], offset).fail(message);
            for id in (first.0..first.0 + count).map(TypeId) {
                let ty = &self.types[id];
                let Some(parent) = ty.supertype else { continue };
                let parent = &self.types[parent];
                if parent.is_final || !self.types.may_extend(&ty.composite, &parent.composite) {
                    return failed("sub type does not match its super type");
                }
                if self.types.depth(id) > limits::SUBTYPE_DEPTH {
                    return failed("subtyping hierarchy is too deep");
                }
            }
        }
        Ok(())
    }

    fn lookup(&self) -> impl Fn(u32) -> Option<TypeId> + '_ {
        |index| self.type_ids.get(index as usize).copied()
    }

    fn read_imports(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::IMPORTS, "imports")? {
            let (module, name) = (reader.name()?.to_owned(), reader.name()?.to_owned());
            let ty = match reader.byte()? {
                0 => {
                    let id = self.function_type(reader)?;
                    self.functions.push(id);
                    self.imported.functions += 1;
                    ExternType::Func(id)
                }
                1 => {
                    let ty = self.table_type(reader)?;
                    self.tables.push(ty);
                    self.imported.tables += 1;
                    ExternType::Table(ty)
                }
                2 => {
                    let ty = memory_type(reader)?;
                    self.memories.push(ty);
                    self.imported.memories += 1;
                    ExternType::Memory(ty)
                }
                3 => {
                    let ty = self.global_type(reader)?;
                    self.globals.push(ty);
                    self.imported.globals += 1;
                    ExternType::Global(ty)
                }
                4 => {
                    let id = self.tag_type(reader)?;
                    self.tags.push(id);
                    self.imported.tags += 1;
                    ExternType::Tag(id)
                }
                _ => return reader.fail("malformed import kind"),
            };
            self.imports.push(Import { module, name, ty });
        }
        if self.memories.len() > limits::MEMORIES || self.tables.len() > limits::TABLES {
            return reader.fail("too many imported memories or tables");
        }
        self.referenced = vec![false; self.functions.len()];
        Ok(())
    }

    fn function_type(&self, reader: &mut Reader) -> Result<TypeId> {
        let index = reader.u32()?;
        let id = self.type_id(reader, index)?;
        if self.types.func(id).is_none() {
            return reader.fail(format!("type mismatch: type {index} is not a function type"));
        }
        Ok(id)
    }

    fn table_type(&self, reader: &mut Reader) -> Result<TableType> {
        let element = reader.reference(&self.lookup())?;
        let (limits, flags) = read_limits(reader, 0b101)?;
        let is_64 = flags & 4 != 0;
        if !is_64 && (limits.min > u64::from(u32::MAX) || limits.max.is_some_and(|m| m > u64::from(u32::MAX)))
        {
            return reader.fail("table size must be at most 2^32-1");
        }
        Ok(TableType { limits, is_64, element })
    }

    fn global_type(&self, reader: &mut Reader) -> Result<GlobalType> {
        let value = reader.value(&self.lookup())?;
        Ok(GlobalType { value, mutable: mutability(reader)? })
    }

    fn tag_type(&self, reader: &mut Reader) -> Result<TypeId> {
        if reader.byte()? != 0 {
            return reader.fail("malformed tag attribute");
        }
        let id = self.function_type(reader)?;
        if self.types.func(id).is_some_and(|ty| !ty.results.is_empty()) {
            return reader.fail("non-empty tag result type");
        }
        Ok(id)
    }

    fn read_functions(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::FUNCTIONS, "functions")? {
            let id = self.function_type(reader)?;
            self.functions.push(id);
        }
        self.referenced.resize(self.functions.len(), false);
        Ok(())
    }

    fn read_tables(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::TABLES - self.tables.len(), "tables")? {
            let has_value = reader.peek() == Some(0x40);
            if has_value && reader.array()? != [0x40, 0] {
                return reader.fail("malformed table");
            }
            let ty = self.table_type(reader)?;
            let value = if has_value {
                compile::constant(self, reader, ValType::Ref(ty.element))?
            } else if ty.element.nullable {
                Constant::Value([0; 2])
            } else {
                return reader.fail("type mismatch: the table needs an initial value");
            };
            self.table_values.push(value);
            self.tables.push(ty);
        }
        Ok(())
    }

    fn read_memories(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::MEMORIES - self.memories.len(), "memories")? {
            self.memories.push(memory_type(reader)?);
        }
        Ok(())
    }

    fn read_tags(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::TAGS, "tags")? {
            let id = self.tag_type(reader)?;
            self.tags.push(id);
        }
        Ok(())
    }

    fn read_globals(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::GLOBALS, "globals")? {
            let ty = self.global_type(reader)?;
            let value = compile::constant(self, reader, ty.value)?;
            self.global_values.push(value);
            self.globals.push(ty);
        }
        Ok(())
    }

    fn read_exports(&mut self, reader: &mut Reader) -> Result<()> {
        let mut names = HashSet::new();
        for _ in 0..reader.count(limits::EXPORTS, "exports")? {
            let name = reader.name()?;
            if !names.insert(name) {
                return reader.fail(format!("duplicate export name '{name}'"));
            }
            let kind = reader.byte()?;
            let index = reader.u32()?;
            let (kind, count, what) = match kind {
                0 => (Kind::Func, self.functions.len(), "function"),
                1 => (Kind::Table, self.tables.len(), "table"),
                2 => (Kind::Memory, self.memories.len(), "memory"),
                3 => (Kind::Global, self.globals.len(), "global"),
                4 => (Kind::Tag, self.tags.len(), "tag"),
                _ => return reader.fail("malformed export kind"),
            };
            if index as usize >= count {
                return reader.fail(format!("unknown {what} {index}"));
            }
            if kind == Kind::Func {
                self.referenced[index as usize] = true;
            }
            self.exports.push(Export { name: name.to_owned(), kind, index });
        }
        Ok(())
    }

    fn read_start(&mut self, reader: &mut Reader) -> Result<()> {
        let index = reader.u32()?;
        let Some(id) = self.functions.get(index as usize) else {
            return reader.fail(format!("unknown function {index}"));
        };
        if self.types.func(*id) != Some(&FuncType::default()) {
            return reader.fail("start function must not have parameters or results");
        }
        self.start = Some(index);
        Ok(())
    }

    fn read_elements(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::ELEMENT_SEGMENTS, "element segments")? {
            let flags = reader.u32()?;
            if flags > 7 {
                return reader.fail("malformed elements segment kind");
            }
            let (is_active, has_index, has_expressions) = (flags & 1 == 0, flags & 2 != 0, flags & 4 != 0);
            let mut mode = if has_index { Mode::Declared } else { Mode::Passive };
            let mut table = None;
            if is_active {
                let index = if has_index { reader.u32()? } else { 0 };
                let Some(ty) = self.tables.get(index as usize).copied() else {
                    return reader.fail(format!("unknown table {index}"));
                };
                let address = if ty.is_64 { ValType::I64 } else { ValType::I32 };
                mode = Mode::Active { index, offset: compile::constant(self, reader, address)? };
                table = Some(ty);
            }
            let ty = match (flags & 3 != 0, has_expressions) {
                (false, true) => RefType::FUNC,
                (true, true) => reader.reference(&self.lookup())?,
                (false, false) => RefType::FUNC.non_null(),
                (true, false) => {
                    if reader.byte()? != 0 {
                        return reader.fail("malformed element kind");
                    }
                    RefType::FUNC.non_null()
                }
            };
            if table.is_some_and(|table| !self.types.ref_matches(ty, table.element)) {
                return reader.fail("type mismatch: elements do not fit the table");
            }
            let count = reader.count(limits::TABLE_SIZE as usize, "elements")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(if has_expressions {
                    compile::constant(self, reader, ValType::Ref(ty))?
                } else {
                    let index = reader.u32()?;
                    match self.referenced.get_mut(index as usize) {
                        Some(referenced) => *referenced = true,
                        None => return reader.fail(format!("unknown function {index}")),
                    }
                    Constant::Func(index)
                });
            }
            self.elements.push(Elements { ty, mode, items });
        }
        Ok(())
    }

    fn read_code<'a>(&mut self, reader: &mut Reader<'a>) -> Result<Vec<Reader<'a>>> {
        let count = reader.count(limits::FUNCTIONS, "functions")?;
        let mut bodies = Vec::with_capacity(count);
        for _ in 0..count {
            let length = reader.u32()? as usize;
            if length > limits::FUNCTION_BYTES {
                return reader.fail("function body is too large");
            }
            bodies.push(reader.part(length)?);
        }
        Ok(bodies)
    }

    fn read_data(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(limits::DATA_SEGMENTS, "data segments")? {
            let flags = reader.u32()?;
            let mode = match flags {
                0 | 2 => {
                    let index = if flags == 2 { reader.u32()? } else { 0 };
                    let Some(ty) = self.memories.get(index as usize) else {
                        return reader.fail(format!("unknown memory {index}"));
                    };
                    let address = if ty.is_64 { ValType::I64 } else { ValType::I32 };
                    Mode::Active { index, offset: compile::constant(self, reader, address)? }
                }
                1 => Mode::Passive,
                _ => return reader.fail("malformed data segment kind"),
            };
            let length = reader.u32()? as usize;
            let start = reader.offset();
            reader.take(length)?;
            self.data.push(Data { mode, range: start..start + length });
        }
        Ok(())
    }

    fn compile(&mut self, bodies: &[Reader]) -> Result<()> {
        let types = self.functions[self.imported.functions..].to_vec();
        let work: Vec<_> = types.into_iter().zip(bodies.iter().cloned()).collect();
        let total: usize = bodies.iter().map(Reader::remaining).sum();
        let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS);
        let module = &*self;
        let compiled: Vec<Compiled> = if total < PARALLEL_BYTES || threads == 1 {
            work.into_iter().map(|(ty, body)| compile::function(module, ty, body)).collect::<Result<_>>()?
        } else {
            in_parallel(module, &work, total / threads + 1)?
        };
        let first = self.bodies.len();
        self.bodies.reserve(compiled.len());
        self.code.reserve(compiled.iter().map(|c| c.code.len()).sum());
        for compiled in compiled {
            self.add_code(compiled);
        }
        // Constants came first, but calls count from the first function.
        self.bodies.rotate_left(first);
        let functions = (self.bodies.len() - first) as u32;
        let shift = |value: &mut Constant| {
            if let Constant::Body(index) = value {
                *index += functions;
            }
        };
        self.table_values.iter_mut().chain(&mut self.global_values).for_each(shift);
        self.elements.iter_mut().flat_map(|e| &mut e.items).for_each(shift);
        let modes =
            self.elements.iter_mut().map(|e| &mut e.mode).chain(self.data.iter_mut().map(|d| &mut d.mode));
        for mode in modes {
            if let Mode::Active { offset, .. } = mode {
                shift(offset);
            }
        }
        self.code.shrink_to_fit();
        Ok(())
    }

    /// Adds the code of a function to the others. Returns the index of its body.
    pub(crate) fn add_code(&mut self, mut compiled: Compiled) -> u32 {
        let (base, regions) = (self.code.len() as u32, self.regions.len() as u32);
        self.exceptions |= compiled.exceptions;
        compiled.body.entry = base;
        self.code.extend_from_slice(&compiled.code);
        self.regions.extend(compiled.regions.into_iter().map(|mut region| {
            region.start += base;
            region.end += base;
            region.outer = region.outer.map(|r| r + regions);
            region.next = region.next.map(|r| r + regions);
            region.catches.iter_mut().for_each(|c| c.target += base);
            region
        }));
        self.bodies.push(compiled.body);
        self.bodies.len() as u32 - 1
    }
}

fn in_parallel(module: &Module, work: &[(TypeId, Reader)], share: usize) -> Result<Vec<Compiled>> {
    let mut parts = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (index, (_, body)) in work.iter().enumerate() {
        size += body.remaining();
        if size >= share {
            parts.push(&work[start..=index]);
            (start, size) = (index + 1, 0);
        }
    }
    parts.push(&work[start..]);
    let compile = |part: &[(TypeId, Reader)]| -> Result<Vec<Compiled>> {
        part.iter().map(|(ty, body)| compile::function(module, *ty, body.clone())).collect()
    };
    let results: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = parts.iter().map(|part| scope.spawn(|| compile(part))).collect();
        threads.into_iter().map(std::thread::ScopedJoinHandle::join).collect()
    });
    let mut compiled = Vec::with_capacity(work.len());
    for (result, part) in results.into_iter().zip(parts) {
        // A thread that panicked gets another chance to do so here.
        compiled.extend(result.unwrap_or_else(|_| compile(part))?);
    }
    Ok(compiled)
}

fn mutability(reader: &mut Reader) -> Result<bool> {
    match reader.byte()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => reader.fail("malformed mutability"),
    }
}

/// Limits and their flags, of which only some are allowed.
fn read_limits(reader: &mut Reader, allowed: u8) -> Result<(Limits, u8)> {
    let flags = reader.byte()?;
    if flags & !allowed != 0 {
        return reader.fail("malformed limits flags");
    }
    let min = reader.u64()?;
    let max = if flags & 1 != 0 { Some(reader.u64()?) } else { None };
    if max.is_some_and(|max| max < min) {
        return reader.fail("size minimum must not be greater than maximum");
    }
    Ok((Limits { min, max }, flags))
}

fn memory_type(reader: &mut Reader) -> Result<MemoryType> {
    let (limits, flags) = read_limits(reader, 0b111)?;
    let (is_shared, is_64) = (flags & 2 != 0, flags & 4 != 0);
    if is_shared && limits.max.is_none() {
        return reader.fail("shared memory must have maximum");
    }
    let most = if is_64 { limits::MEMORY_64 } else { limits::MEMORY_32 };
    if limits.max.unwrap_or(limits.min) > most {
        return reader.fail(format!("memory size must be at most {most} pages"));
    }
    Ok(MemoryType { limits, is_64, is_shared })
}

type Lookup<'a> = &'a dyn Fn(u32) -> Option<TypeId>;

fn sub_type(reader: &mut Reader, types: Lookup) -> Result<SubType> {
    let mut is_final = true;
    let mut supertype = None;
    if let Some(form @ (0x4f | 0x50)) = reader.peek() {
        reader.byte()?;
        is_final = form == 0x4f;
        let count = reader.u32()?;
        if count > 1 {
            return reader.fail("sub type has more than one super type");
        }
        if count == 1 {
            let index = reader.u32()?;
            supertype = types(index);
            if supertype.is_none() {
                return reader.fail(format!("unknown type {index}"));
            }
        }
    }
    let composite = match reader.byte()? {
        0x5e => Composite::Array(field(reader, types)?),
        0x5f => {
            let count = reader.count(limits::FIELDS, "fields")?;
            Composite::Struct((0..count).map(|_| field(reader, types)).collect::<Result<_>>()?)
        }
        0x60 => {
            let mut list = |limit, what| -> Result<Box<[ValType]>> {
                let count = reader.count(limit, what)?;
                (0..count).map(|_| reader.value(types)).collect()
            };
            Composite::Func(FuncType {
                params: list(limits::PARAMS, "parameters")?,
                results: list(limits::RESULTS, "results")?,
            })
        }
        _ => return reader.fail("malformed type definition"),
    };
    Ok(SubType { is_final, supertype, composite })
}

fn field(reader: &mut Reader, types: Lookup) -> Result<Field> {
    let storage = match reader.peek() {
        Some(0x78) => Storage::I8,
        Some(0x77) => Storage::I16,
        _ => Storage::Value(reader.value(types)?),
    };
    if storage.is_packed() {
        reader.byte()?;
    }
    Ok(Field { storage, mutable: mutability(reader)? })
}
