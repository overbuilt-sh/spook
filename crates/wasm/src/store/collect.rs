//! Finds out what is still in use. The host shares in this: its objects keep
//! ours alive and ours keep its, so both are marked in one go.

use super::{Contents, Extern, Func, FunctionKind, Global, InstanceId, Memory, Ref, Store, Table, Tag};
use crate::exec::{Frame, Suspension};
use crate::types::{Composite, Storage, ValType};

/// Something in use. The host adds what it keeps along with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reached {
    Instance(InstanceId),
    Func(Func),
    /// A function of the host.
    Host(u64),
    Table(Table),
    Memory(Memory),
    Global(Global),
    Tag(Tag),
    /// A structure or an array.
    Object(u32),
    Exception(u32),
    /// A value of the host.
    Extern(u32),
}

impl From<Extern> for Reached {
    fn from(external: Extern) -> Self {
        match external {
            Extern::Func(func) => Self::Func(func),
            Extern::Table(table) => Self::Table(table),
            Extern::Memory(memory) => Self::Memory(memory),
            Extern::Global(global) => Self::Global(global),
            Extern::Tag(tag) => Self::Tag(tag),
        }
    }
}

impl Reached {
    /// What a slot refers to, if it looks like a reference.
    pub fn from_bits(bits: u64) -> Option<Self> {
        Some(match Ref::from_bits(bits)? {
            Ref::Func(index) => Self::Func(Func(index)),
            Ref::Object(index) => Self::Object(index),
            Ref::Extern(index) => Self::Extern(index),
            Ref::Exception(index) => Self::Exception(index),
            Ref::I31(_) => return None,
        })
    }
}

type Visit<'a> = &'a mut dyn FnMut(Reached);

/// Bits of a slot that may be a reference, or just look like one.
fn reference(bits: u64, work: &mut Vec<Reached>) {
    work.extend(Reached::from_bits(bits));
}

fn running<'a>(frames: impl Iterator<Item = &'a Frame>, slots: &[u64]) -> Vec<Reached> {
    let instances = frames.map(|frame| frame.instance).filter(|instance| *instance != u32::MAX);
    let mut work: Vec<_> = instances.map(|instance| Reached::Instance(InstanceId(instance))).collect();
    slots.iter().for_each(|bits| reference(*bits, &mut work));
    work
}

impl Store {
    /// Marks something and all it refers to. Calls `visit` with each thing not
    /// marked before, except that what belongs to the host may come again.
    pub fn mark(&mut self, start: Reached, visit: Visit) {
        self.trace(vec![start], visit);
    }

    /// Marks a value.
    pub fn mark_value(&mut self, bits: u64, visit: Visit) {
        let mut work = Vec::new();
        reference(bits, &mut work);
        self.trace(work, visit);
    }

    /// Marks what running code uses.
    pub fn mark_stack(&mut self, visit: Visit) {
        let frames = self.frames.iter().chain(self.activations.iter().map(|a| &a.caller));
        let slots = &self.stack[..self.top.min(self.stack.len())];
        let work = running(frames.chain([&self.current]), slots);
        self.trace(work, visit);
    }

    /// Marks what code will use that was set aside.
    pub fn mark_suspension(&mut self, suspension: &Suspension, visit: Visit) {
        let work = running(suspension.frames.iter().chain([&suspension.current]), &suspension.slots);
        self.marked += suspension.size();
        self.trace(work, visit);
    }

    fn trace(&mut self, mut work: Vec<Reached>, visit: Visit) {
        let mark = self.mark;
        while let Some(reached) = work.pop() {
            let is_new = match reached {
                Reached::Instance(id) => self.instances.mark(id.0, mark),
                Reached::Func(id) => self.functions.mark(id.0, mark),
                Reached::Table(id) => self.tables.mark(id.0, mark),
                Reached::Memory(id) => self.memories.mark(id.0, mark),
                Reached::Global(id) => self.globals.mark(id.0, mark),
                Reached::Tag(id) => self.tags.mark(id.0, mark),
                Reached::Object(index) => self.objects.mark(index, mark),
                Reached::Exception(index) => self.exceptions.mark(index, mark),
                Reached::Host(_) | Reached::Extern(_) => true,
            };
            if !is_new {
                continue;
            }
            visit(reached);
            match reached {
                Reached::Instance(id) => {
                    let instance = &self.instances[id.0];
                    work.extend(instance.functions.iter().map(|i| Reached::Func(Func(*i))));
                    work.extend(instance.tables.iter().map(|i| Reached::Table(Table(*i))));
                    work.extend(instance.memories.iter().map(|i| Reached::Memory(Memory(*i))));
                    work.extend(instance.globals.iter().map(|i| Reached::Global(Global(*i))));
                    work.extend(instance.tags.iter().map(|i| Reached::Tag(Tag(*i))));
                    instance.elements.borrow().iter().flatten().for_each(|bits| reference(*bits, &mut work));
                }
                Reached::Func(id) => work.push(match self.functions[id.0].kind {
                    FunctionKind::Defined { instance, .. } => Reached::Instance(InstanceId(instance)),
                    FunctionKind::Host(id) => Reached::Host(id),
                }),
                Reached::Table(id) => {
                    self.tables[id.0].items.iter().for_each(|bits| reference(*bits, &mut work));
                }
                Reached::Global(id) => {
                    let global = &self.globals[id.0];
                    if matches!(global.ty.value, ValType::Ref(_)) {
                        reference(global.value[0], &mut work);
                    }
                }
                Reached::Object(index) => {
                    self.marked += self.objects[index].contents.size();
                    self.trace_object(index, &mut work);
                }
                Reached::Exception(index) => {
                    let exception = &self.exceptions[index];
                    work.push(Reached::Tag(Tag(exception.tag)));
                    exception.values.iter().for_each(|bits| reference(*bits, &mut work));
                }
                _ => {}
            }
        }
    }

    fn trace_object(&self, index: u32, work: &mut Vec<Reached>) {
        let object = &self.objects[index];
        let is_reference = |storage| matches!(storage, Storage::Value(ValType::Ref(_)));
        match (&object.contents, &self.types[object.ty].composite) {
            (Contents::Struct(slots), Composite::Struct(fields)) => {
                let mut slot = 0;
                for field in fields {
                    if is_reference(field.storage) {
                        reference(slots[slot], work);
                    }
                    slot += field.storage.unpacked().slots() as usize;
                }
            }
            (Contents::Array { bytes, .. }, Composite::Array(field)) if is_reference(field.storage) => {
                for bits in bytes.as_chunks::<8>().0 {
                    reference(u64::from_le_bytes(*bits), work);
                }
            }
            _ => {}
        }
    }

    /// How much the structures and arrays take that were marked since this was
    /// last asked.
    pub fn take_marked_bytes(&mut self) -> usize {
        std::mem::take(&mut self.marked)
    }

    /// Whether something was marked since the last [`Self::sweep`].
    pub fn is_marked(&self, reached: Reached) -> bool {
        let mark = self.mark;
        match reached {
            Reached::Instance(id) => self.instances.is_marked(id.0, mark),
            Reached::Func(id) => self.functions.is_marked(id.0, mark),
            Reached::Table(id) => self.tables.is_marked(id.0, mark),
            Reached::Memory(id) => self.memories.is_marked(id.0, mark),
            Reached::Global(id) => self.globals.is_marked(id.0, mark),
            Reached::Tag(id) => self.tags.is_marked(id.0, mark),
            Reached::Object(index) => self.objects.is_marked(index, mark),
            Reached::Exception(index) => self.exceptions.is_marked(index, mark),
            Reached::Host(_) | Reached::Extern(_) => true,
        }
    }

    /// Frees everything that was not marked since the last time.
    pub fn sweep(&mut self) {
        let mark = self.mark;
        self.mark = mark.wrapping_add(1).max(1);
        self.marked = 0;
        let mut garbage = 0;
        self.objects.sweep(mark, |object| garbage += object.contents.size());
        self.exceptions.sweep(mark, |exception| garbage += exception.values.len() * 8 + 64);
        self.allocated = self.allocated.saturating_sub(garbage);
        self.collect_at = if self.stress {
            // What asked for this goes on, the next does not.
            self.allocated + 1
        } else {
            (self.allocated * 2).max(super::FIRST_COLLECTION)
        };
        let mut freed = 0;
        self.tables.sweep(mark, |table| freed += table.items.len() as u64 * 8);
        self.memories.sweep(mark, |memory| freed += memory.bytes.borrow().len() as u64);
        self.reserved = self.reserved.saturating_sub(freed);
        self.instances.sweep(mark, |_| {});
        self.functions.sweep(mark, |_| {});
        self.globals.sweep(mark, |_| {});
        self.tags.sweep(mark, |_| {});
        if self.frames.is_empty() && self.activations.is_empty() {
            self.frames.shrink_to(1024);
        }
    }

    /// Whether so much was allocated that it is time to look for garbage.
    pub fn should_collect(&self) -> bool {
        self.allocated >= self.collect_at
    }

    /// How many instances, functions, structures, arrays and exceptions exist.
    pub fn count(&self) -> usize {
        self.instances.len() + self.functions.len() + self.objects.len() + self.exceptions.len()
    }
}
