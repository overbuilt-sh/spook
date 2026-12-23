//! Validates functions and compiles them to the internal code, in one pass:
//! <https://webassembly.github.io/spec/core/appendix/algorithm.html>
//!
//! The compiler keeps the types of the operand stack, as any validator does,
//! and with each operand the place where its value is: its own slot, a local
//! that has not changed since, or nowhere yet for constants. So `local.get`
//! and constants rarely turn into code.

mod aggregate;
mod control;
mod memory;
mod numeric;
mod operand;
mod vector;

use std::collections::HashSet;

use crate::code::{Body, Code, Op, Region};
use crate::limits;
use crate::module::{Constant, Module};
use crate::reader::{CompileError, Reader, Result};
use crate::types::{Heap, RefType, TypeId, ValType};
use control::{Control, Frame};
use operand::Operand;

pub use aggregate::decode_heap;

#[derive(Debug)]
pub struct Compiled {
    pub code: Vec<Op>,
    pub regions: Vec<Region>,
    pub body: Body,
    pub exceptions: Exceptions,
}

/// Which forms of exception handling something uses. A module cannot have both.
#[derive(Clone, Copy, Debug, Default)]
pub struct Exceptions {
    pub has_old: bool,
    pub has_new: bool,
}

impl std::ops::BitOrAssign for Exceptions {
    fn bitor_assign(&mut self, other: Self) {
        self.has_old |= other.has_old;
        self.has_new |= other.has_new;
    }
}

/// Neighbouring locals of the same type.
#[derive(Clone, Copy, Debug)]
struct Locals {
    first: u32,
    ty: ValType,
    slot: u32,
}

struct Compiler<'a> {
    module: &'a Module,
    reader: Reader<'a>,
    results: &'a [ValType],
    /// Only what constant expressions may have is valid.
    is_constant: bool,
    /// Short branches did not reach their targets, so do without them.
    has_far_branches: bool,

    /// The slots of the parameters.
    params: u32,
    locals: Vec<Locals>,
    local_count: u32,
    /// Locals without a default that have a value here, in the order they got it.
    set: HashSet<u32>,
    set_order: Vec<u32>,

    operands: Vec<Operand>,
    /// Operands that are still in a local, from the bottom up.
    in_locals: Vec<u32>,
    controls: Vec<Control<'a>>,
    /// The slot of the next operand, and the most slots in use so far.
    slot: u32,
    slots: u32,

    code: Vec<Op>,
    regions: Vec<Region>,
    /// Nothing can get here, so there is no code for it.
    is_dead: bool,
    /// The operation that made the last operand, if it could write it elsewhere.
    last: Option<usize>,
    too_far: bool,
    exceptions: Exceptions,
}

pub fn function(module: &Module, ty: TypeId, body: Reader) -> Result<Compiled> {
    match compile(module, ty, body.clone(), false)? {
        Some(compiled) => Ok(compiled),
        None => match compile(module, ty, body.clone(), true)? {
            Some(compiled) => Ok(compiled),
            None => body.fail("function is too large"),
        },
    }
}

fn compile(module: &Module, ty: TypeId, body: Reader, has_far_branches: bool) -> Result<Option<Compiled>> {
    let Some(ty) = module.types.func(ty) else { return body.fail("not a function type") };
    let mut compiler = Compiler::new(module, body, &ty.params, &ty.results);
    compiler.has_far_branches = has_far_branches;
    compiler.read_locals()?;
    let compiled = compiler.run()?;
    Ok(compiled)
}

/// Reads a constant expression that makes a value of a type.
pub fn constant(module: &mut Module, reader: &mut Reader, ty: ValType) -> Result<Constant> {
    if let Some(value) = simple_constant(module, reader, ty) {
        return Ok(value);
    }
    let results = [ty];
    let mut compiler = Compiler::new(module, reader.clone(), &[], &results);
    compiler.is_constant = true;
    compiler.enter_function();
    while !compiler.controls.is_empty() {
        compiler.instruction()?;
    }
    let end = compiler.reader.offset();
    let compiled = compiler.finish()?;
    // What the expression refers to may be used by code as well.
    let functions = compiled.code.iter().filter(|op| op.code == Code::RefFunc).map(|op| op.number());
    for index in functions.collect::<Vec<_>>() {
        module.referenced[index as usize] = true;
    }
    reader.take(end - reader.offset())?;
    Ok(Constant::Body(module.add_code(compiled)))
}

/// Handles the expressions that nearly all modules only have.
fn simple_constant(module: &mut Module, reader: &mut Reader, ty: ValType) -> Option<Constant> {
    let mut ahead = reader.clone();
    let (found, value) = match ahead.byte().ok()? {
        0x41 => (ValType::I32, Constant::Value([u64::from(ahead.i32().ok()? as u32), 0])),
        0x42 => (ValType::I64, Constant::Value([ahead.i64().ok()? as u64, 0])),
        0x43 => (ValType::F32, Constant::Value([u64::from(u32::from_le_bytes(ahead.array().ok()?)), 0])),
        0x44 => (ValType::F64, Constant::Value([u64::from_le_bytes(ahead.array().ok()?), 0])),
        0xd0 => {
            let heap = ahead.heap(&|index| module.type_ids.get(index as usize).copied()).ok()?;
            (ValType::Ref(RefType { nullable: true, heap }), Constant::Value([0; 2]))
        }
        0xd2 => {
            let index = ahead.u32().ok()?;
            let id = *module.functions.get(index as usize)?;
            (ValType::Ref(RefType { nullable: false, heap: Heap::Type(id) }), Constant::Func(index))
        }
        0x23 => {
            let index = ahead.u32().ok()?;
            let global = module.globals.get(index as usize).filter(|g| !g.mutable)?;
            (global.value, Constant::Global(index))
        }
        _ => return None,
    };
    if ahead.byte().ok()? != 0x0b || !module.types.matches(found, ty) {
        return None;
    }
    if let Constant::Func(index) = value {
        module.referenced[index as usize] = true;
    }
    *reader = ahead;
    Some(value)
}

impl<'a> Compiler<'a> {
    fn new(module: &'a Module, reader: Reader<'a>, params: &[ValType], results: &'a [ValType]) -> Self {
        let mut compiler = Self {
            module,
            reader,
            results,
            is_constant: false,
            has_far_branches: false,
            params: 0,
            locals: Vec::new(),
            local_count: 0,
            set: HashSet::new(),
            set_order: Vec::new(),
            operands: Vec::new(),
            in_locals: Vec::new(),
            controls: Vec::new(),
            slot: 0,
            slots: 0,
            code: Vec::new(),
            regions: Vec::new(),
            is_dead: false,
            last: None,
            too_far: false,
            exceptions: Exceptions::default(),
        };
        for (index, ty) in params.iter().enumerate() {
            compiler.add_locals(1, *ty);
            if !ty.has_default() {
                compiler.set.insert(index as u32);
            }
        }
        compiler.params = compiler.slot;
        compiler
    }

    fn add_locals(&mut self, count: u32, ty: ValType) {
        if self.locals.last().is_none_or(|last| last.ty != ty) {
            self.locals.push(Locals { first: self.local_count, ty, slot: self.slot });
        }
        self.local_count += count;
        self.slot += count * ty.slots();
    }

    fn read_locals(&mut self) -> Result<()> {
        for _ in 0..self.reader.count(limits::FUNCTION_BYTES, "groups of locals")? {
            let count = self.reader.u32()?;
            let ty = self.reader.value(&|index| self.module.type_ids.get(index as usize).copied())?;
            if u64::from(self.local_count) + u64::from(count) > limits::LOCALS as u64 {
                return self.reader.fail("too many locals");
            }
            if count > 0 {
                self.add_locals(count, ty);
            }
        }
        Ok(())
    }

    /// `None` if a branch is too far away.
    fn run(mut self) -> Result<Option<Compiled>> {
        self.enter_function();
        while !self.controls.is_empty() {
            self.instruction()?;
        }
        if !self.reader.is_at_end() {
            return self.reader.fail("operators remaining after end of function");
        }
        if self.too_far {
            return Ok(None);
        }
        self.finish().map(Some)
    }

    fn enter_function(&mut self) {
        self.slots = self.slot;
        self.controls.push(Control::new(
            Frame::Function,
            (&[][..]).into(),
            self.results.into(),
            0,
            self.slot,
        ));
    }

    fn finish(mut self) -> Result<Compiled> {
        // Results have to fit as well.
        let slots = self.slots.max(crate::types::slots(self.results) as u32);
        if slots >= limits::FRAME_SLOTS {
            return self.reader.fail("function needs too many locals and operands");
        }
        self.code.shrink_to_fit();
        let locals = self
            .locals
            .last()
            .map_or(0, |last| last.slot + (self.local_count - last.first) * last.ty.slots());
        let body = Body { entry: 0, slots, params: self.params, locals };
        self.exceptions.has_new |= self.reader.has_exn;
        Ok(Compiled { code: self.code, regions: self.regions, body, exceptions: self.exceptions })
    }

    fn local(&self, index: u32) -> Result<(ValType, u16)> {
        if index >= self.local_count {
            return self.reader.fail(format!("unknown local {index}"));
        }
        let group = self.locals.partition_point(|group| group.first <= index) - 1;
        let group = self.locals[group];
        Ok((group.ty, (group.slot + (index - group.first) * group.ty.slots()) as u16))
    }

    fn fail<T>(&self, message: impl Into<String>) -> Result<T, CompileError> {
        self.reader.fail(message)
    }

    fn type_id(&mut self) -> Result<TypeId> {
        let index = self.reader.u32()?;
        match self.module.type_ids.get(index as usize) {
            Some(id) => Ok(*id),
            None => self.fail(format!("unknown type {index}")),
        }
    }

    fn heap(&mut self) -> Result<Heap> {
        let ids = &self.module.type_ids;
        self.reader.heap(&|index| ids.get(index as usize).copied())
    }

    /// Reads one instruction, checks it and adds code for it.
    fn instruction(&mut self) -> Result<()> {
        let opcode = self.reader.byte()?;
        if self.is_constant && !self.may_be_constant(opcode) {
            return self.fail("constant expression required");
        }
        match opcode {
            0x00 => {
                self.emit(Code::Unreachable, 0, 0, 0);
                self.set_unreachable();
            }
            0x01 => {}
            0x02..=0x19 | 0x1f | 0xd5 | 0xd6 => self.control(opcode)?,
            0x1a => {
                self.pop()?;
            }
            0x1b => self.select(None)?,
            0x1c => {
                if self.reader.u32()? != 1 {
                    return self.fail("invalid result arity");
                }
                let ids = &self.module.type_ids;
                let ty = self.reader.value(&|index| ids.get(index as usize).copied())?;
                self.select(Some(ty))?;
            }
            0x20..=0x22 => self.local_access(opcode)?,
            0x23 | 0x24 => self.global_access(opcode)?,
            0x25 | 0x26 => self.table_access(opcode)?,
            0x28..=0x3e => self.memory_access(opcode)?,
            0x3f | 0x40 => self.memory_size(opcode)?,
            0x41 => {
                let value = self.reader.i32()?;
                self.push_constant(ValType::I32, u64::from(value as u32));
            }
            0x42 => {
                let value = self.reader.i64()?;
                self.push_constant(ValType::I64, value as u64);
            }
            0x43 => {
                let bits = u32::from_le_bytes(self.reader.array()?);
                self.push_constant(ValType::F32, u64::from(bits));
            }
            0x44 => {
                let bits = u64::from_le_bytes(self.reader.array()?);
                self.push_constant(ValType::F64, bits);
            }
            0x45..=0xc4 => self.numeric(u32::from(opcode))?,
            0xd0..=0xd4 => self.reference(opcode)?,
            0xfb => self.aggregate()?,
            0xfc => {
                let opcode = self.reader.u32()?;
                match opcode {
                    0..=7 => self.numeric(0xfc00 | opcode)?,
                    8..=11 => self.bulk_memory(opcode)?,
                    12..=17 => self.bulk_table(opcode)?,
                    19..=22 => self.wide_arithmetic(opcode)?,
                    _ => return self.fail(format!("illegal opcode 0xfc {opcode:x}")),
                }
            }
            0xfd => self.vector()?,
            0xfe => self.atomic()?,
            _ => return self.fail(format!("illegal opcode 0x{opcode:x}")),
        }
        if self.slot >= limits::FRAME_SLOTS {
            return self.fail("function needs too many locals and operands");
        }
        Ok(())
    }

    fn may_be_constant(&self, opcode: u8) -> bool {
        match opcode {
            0x0b | 0x23 | 0x41..=0x44 | 0x6a..=0x6c | 0x7c..=0x7e | 0xd0 | 0xd2 => true,
            0xfb => matches!(self.reader.peek(), Some(0 | 1 | 6 | 7 | 8 | 26 | 27 | 28)),
            0xfd => self.reader.peek() == Some(12),
            _ => false,
        }
    }

    fn local_access(&mut self, opcode: u8) -> Result<()> {
        let index = self.reader.u32()?;
        let (ty, slot) = self.local(index)?;
        if opcode == 0x20 {
            if !ty.has_default() && !self.set.contains(&index) {
                return self.fail(format!("uninitialized local {index}"));
            }
            self.push_local(ty, slot);
            return Ok(());
        }
        let value = self.pop_expect(ty)?;
        self.store_local(value, slot);
        if !ty.has_default() && self.set.insert(index) {
            self.set_order.push(index);
        }
        if opcode == 0x22 {
            self.push_local(ty, slot);
        }
        Ok(())
    }

    fn global_access(&mut self, opcode: u8) -> Result<()> {
        let index = self.reader.u32()?;
        let Some(global) = self.module.globals.get(index as usize) else {
            return self.fail(format!("unknown global {index}"));
        };
        let is_wide = global.value == ValType::V128;
        if opcode == 0x23 {
            if self.is_constant && global.mutable {
                return self.fail("constant expression required");
            }
            let code = if is_wide { Code::GlobalGet128 } else { Code::GlobalGet };
            let dst = self.push(global.value);
            self.emit_value(Op::wide(code, dst, index));
            return Ok(());
        }
        if !global.mutable {
            return self.fail("global is immutable");
        }
        let value = self.pop_expect(global.value)?;
        let value = self.read(value);
        self.emit_op(Op::wide(if is_wide { Code::GlobalSet128 } else { Code::GlobalSet }, value, index));
        Ok(())
    }

    fn select(&mut self, ty: Option<ValType>) -> Result<()> {
        let condition = self.pop_expect(ValType::I32)?;
        let (second, first, ty) = match ty {
            Some(ty) => (self.pop_expect(ty)?, self.pop_expect(ty)?, ty),
            None => {
                let second = self.pop()?;
                let first = self.pop()?;
                let ty = if first.ty == ValType::Bottom { second.ty } else { first.ty };
                if matches!(ty, ValType::Ref(_)) {
                    return self.fail("type mismatch: select without a type is for numbers");
                }
                if ty != second.ty && second.ty != ValType::Bottom {
                    return self.fail("type mismatch: operands of select differ");
                }
                (second, first, ty)
            }
        };
        let (first, second, condition) = (self.read(first), self.read(second), self.read(condition));
        let dst = self.push(ty);
        let code = if ty == ValType::V128 { Code::Select128 } else { Code::Select };
        self.emit_value(Op::new(code, dst, first, second));
        self.extra(Op::new(Code::Extra, condition, 0, 0));
        Ok(())
    }

    fn reference(&mut self, opcode: u8) -> Result<()> {
        match opcode {
            0xd0 => {
                let heap = self.heap()?;
                self.push_constant(ValType::Ref(RefType { nullable: true, heap }), 0);
            }
            0xd1 => {
                let value = self.pop_ref()?;
                self.is_zero(value, true);
            }
            0xd2 => {
                let index = self.reader.u32()?;
                let Some(id) = self.module.functions.get(index as usize) else {
                    return self.fail(format!("unknown function {index}"));
                };
                if !self.is_constant && !self.module.referenced[index as usize] {
                    return self.fail("undeclared function reference");
                }
                let dst = self.push(ValType::Ref(RefType { nullable: false, heap: Heap::Type(*id) }));
                self.emit_value(Op::wide(Code::RefFunc, dst, index));
            }
            0xd3 => {
                let eq = ValType::Ref(RefType { nullable: true, heap: Heap::Eq });
                let (b, a) = (self.pop_expect(eq)?, self.pop_expect(eq)?);
                self.compare_equal(a, b);
            }
            _ => {
                let value = self.pop_ref()?;
                let slot = self.read(value);
                self.emit(Code::NonNull, slot, 0, 0);
                self.push_again(value, value.non_null());
            }
        }
        Ok(())
    }
}
