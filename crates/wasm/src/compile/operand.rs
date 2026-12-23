//! The operand stack at compile time, and code that moves values.

use super::*;
use crate::code::Catch;
use crate::types::FuncType;

/// Where an operand's value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// In its own slot.
    Home,
    Local(u16),
    Constant(u64),
}

#[derive(Clone, Copy, Debug)]
pub struct Operand {
    pub ty: ValType,
    pub place: Place,
    /// Its own slot, which follows from its position on the stack.
    pub home: u16,
}

impl Operand {
    /// The type once it is known not to be null.
    pub fn non_null(&self) -> ValType {
        let heap = self.ty.as_ref().map_or(Heap::Bottom, |ty| ty.heap);
        ValType::Ref(RefType { nullable: false, heap })
    }
}

/// Operands that may stay in locals at a time, which limits how many to look
/// at when a local changes.
const MOST_IN_LOCALS: usize = 32;

/// Some types: usually those of a function type, or a single one.
#[derive(Clone, Copy, Debug)]
pub enum Types<'a> {
    One(ValType),
    Many(&'a [ValType]),
}

impl<'a> From<&'a [ValType]> for Types<'a> {
    fn from(types: &'a [ValType]) -> Self {
        Self::Many(types)
    }
}

impl Types<'_> {
    pub fn as_slice(&self) -> &[ValType] {
        match self {
            Self::One(ty) => std::slice::from_ref(ty),
            Self::Many(types) => types,
        }
    }
}

impl<'a> Compiler<'a> {
    // Code. None is added where nothing can get.

    pub fn emit(&mut self, code: Code, a: u16, b: u16, c: u16) {
        self.emit_op(Op::new(code, a, b, c));
    }

    pub fn emit_op(&mut self, op: Op) {
        if !self.is_dead {
            self.code.push(op);
            self.last = None;
        }
    }

    /// Adds an operation whose result in `a` could as well go elsewhere.
    pub fn emit_value(&mut self, op: Op) {
        if !self.is_dead {
            self.last = Some(self.code.len());
            self.code.push(op);
        }
    }

    /// Adds a word to the last operation.
    pub fn extra(&mut self, op: Op) {
        if !self.is_dead {
            self.code.push(op);
        }
    }

    pub fn emit_constant(&mut self, slot: u16, value: u64) {
        if value >> 32 == 0 {
            self.emit_value(Op::wide(Code::Const, slot, value as u32));
        } else {
            self.emit_value(Op::wide(Code::Const64, slot, value as u32));
            self.extra(Op::extra(value >> 32));
        }
    }

    fn emit_copy(&mut self, to: u16, from: u16, ty: ValType) {
        self.emit(if ty == ValType::V128 { Code::Copy128 } else { Code::Copy }, to, from, 0);
    }

    // The stack.

    fn push_at(&mut self, ty: ValType, place: Place) -> u16 {
        let home = self.slot as u16;
        self.operands.push(Operand { ty, place, home });
        self.slot += ty.slots();
        self.slots = self.slots.max(self.slot);
        home
    }

    /// Adds an operand that goes in its own slot, which this returns.
    pub fn push(&mut self, ty: ValType) -> u16 {
        self.push_at(ty, Place::Home)
    }

    pub fn push_all(&mut self, types: &[ValType]) {
        for ty in types {
            self.push(*ty);
        }
    }

    pub fn push_constant(&mut self, ty: ValType, value: u64) {
        self.push_at(ty, Place::Constant(value));
    }

    pub fn push_local(&mut self, ty: ValType, slot: u16) {
        if self.in_locals.len() >= MOST_IN_LOCALS {
            self.leave_locals();
        }
        self.in_locals.push(self.operands.len() as u32);
        self.push_at(ty, Place::Local(slot));
    }

    /// Puts back what was the topmost operand, as another type.
    pub fn push_again(&mut self, operand: Operand, ty: ValType) {
        match operand.place {
            Place::Local(slot) => self.push_local(ty, slot),
            place => {
                self.push_at(ty, place);
            }
        }
    }

    pub fn pop(&mut self) -> Result<Operand> {
        let control = self.controls.last();
        let (height, is_unreachable) = control.map_or((0, false), |c| (c.height, c.is_unreachable));
        if self.operands.len() > height
            && let Some(operand) = self.operands.pop()
        {
            self.slot -= operand.ty.slots();
            if self.in_locals.last().is_some_and(|index| *index as usize == self.operands.len()) {
                self.in_locals.pop();
            }
            return Ok(operand);
        }
        if is_unreachable {
            return Ok(Operand { ty: ValType::Bottom, place: Place::Home, home: self.slot as u16 });
        }
        self.fail("type mismatch: expected a value, but nothing is on the stack")
    }

    pub fn check(&self, ty: ValType, expected: ValType) -> Result<()> {
        if ty == expected || self.module.types.matches(ty, expected) {
            return Ok(());
        }
        self.fail(format!("type mismatch: expected {expected}, found {ty}"))
    }

    pub fn pop_expect(&mut self, expected: ValType) -> Result<Operand> {
        let operand = self.pop()?;
        self.check(operand.ty, expected)?;
        Ok(operand)
    }

    /// Removes an operand and returns the slot to read it from.
    pub fn pop_slot(&mut self, expected: ValType) -> Result<u16> {
        let operand = self.pop_expect(expected)?;
        Ok(self.read(operand))
    }

    pub fn pop_ref(&mut self) -> Result<Operand> {
        let operand = self.pop()?;
        if !operand.ty.is_ref() {
            return self.fail(format!("type mismatch: expected a reference, found {}", operand.ty));
        }
        Ok(operand)
    }

    /// Checks the operands on top without removing them. Afterwards they are
    /// there, even if unreachable code made them up. With `cast`, they get
    /// exactly these types.
    pub fn check_top(&mut self, types: &[ValType], cast: bool) -> Result<()> {
        let height = self.controls.last().map_or(0, |c| c.height);
        let available = self.operands.len() - height;
        if available < types.len() {
            if !self.controls.last().is_some_and(|c| c.is_unreachable) {
                let count = types.len();
                return self.fail(format!("type mismatch: expected {count} values, found {available}"));
            }
            // This code never runs, so that slots are not what they were does not matter.
            let rest = self.operands.split_off(height);
            self.in_locals.clear();
            self.slot = self.controls.last().map_or(0, |c| c.slot);
            self.push_all(&vec![ValType::Bottom; types.len() - available]);
            for operand in rest {
                self.push(operand.ty);
            }
        }
        let first = self.operands.len() - types.len();
        for (index, ty) in types.iter().enumerate() {
            self.check(self.operands[first + index].ty, *ty)?;
        }
        if cast {
            // From the bottom up, as made up operands may become wider.
            self.slot = self.operands.get(first).map_or(self.slot, |operand| u32::from(operand.home));
            for (operand, ty) in self.operands[first..].iter_mut().zip(types) {
                (operand.ty, operand.home) = (*ty, self.slot as u16);
                self.slot += ty.slots();
            }
            self.slots = self.slots.max(self.slot);
        }
        Ok(())
    }

    // Getting operands where they are needed.

    /// The slot to read an operand from, which gets constants into theirs.
    pub fn read(&mut self, operand: Operand) -> u16 {
        match operand.place {
            Place::Home => operand.home,
            Place::Local(slot) => slot,
            Place::Constant(value) => {
                self.emit_constant(operand.home, value);
                self.last = None;
                operand.home
            }
        }
    }

    /// Moves a value that is about to leave the stack.
    pub fn store_operand(&mut self, operand: Operand, slot: u16) {
        match operand.place {
            Place::Home if operand.home == slot => {}
            Place::Home => match self.last {
                Some(last) if self.code[last].a == operand.home => self.code[last].a = slot,
                _ => self.emit_copy(slot, operand.home, operand.ty),
            },
            Place::Local(from) if from == slot => {}
            Place::Local(from) => self.emit_copy(slot, from, operand.ty),
            Place::Constant(value) => self.emit_constant(slot, value),
        }
    }

    /// Changes a local, after saving its old value for operands that need it.
    pub fn store_local(&mut self, value: Operand, slot: u16) {
        let mut needs_copy = false;
        for position in (0..self.in_locals.len()).rev() {
            let index = self.in_locals[position] as usize;
            if self.operands[index].place == Place::Local(slot) {
                self.settle(index);
                self.in_locals.remove(position);
                needs_copy = true;
            }
        }
        if needs_copy {
            self.last = None;
        }
        self.store_operand(value, slot);
    }

    /// Gets an operand into its own slot.
    pub fn settle(&mut self, index: usize) {
        let operand = self.operands[index];
        match operand.place {
            Place::Home => return,
            Place::Local(from) => self.emit_copy(operand.home, from, operand.ty),
            Place::Constant(value) => {
                self.emit_constant(operand.home, value);
                self.last = None;
            }
        }
        self.operands[index].place = Place::Home;
    }

    /// Gets the topmost operands into their own slots, which are next to each
    /// other. Returns the first.
    pub fn settle_top(&mut self, count: usize) -> u16 {
        let first = self.operands.len() - count;
        for index in first..self.operands.len() {
            self.settle(index);
        }
        while self.in_locals.last().is_some_and(|index| *index as usize >= first) {
            self.in_locals.pop();
        }
        self.operands.get(first).map_or(self.slot as u16, |operand| operand.home)
    }

    /// Copies all operands out of locals. Has to happen wherever ways through
    /// the code part or meet, so that operands are in the same place on each.
    pub fn leave_locals(&mut self) {
        for index in std::mem::take(&mut self.in_locals) {
            self.settle(index as usize);
        }
    }

    /// Removes operands that are in slots next to each other, as calls need
    /// them. Returns the first slot.
    pub fn pop_window(&mut self, types: &[ValType]) -> Result<u16> {
        self.check_top(types, true)?;
        let window = self.settle_top(types.len());
        self.truncate(self.operands.len() - types.len());
        Ok(window)
    }

    /// Removes operands down to a height.
    pub fn truncate(&mut self, height: usize) {
        if let Some(operand) = self.operands.get(height) {
            self.slot = u32::from(operand.home);
        }
        self.operands.truncate(height);
        while self.in_locals.last().is_some_and(|index| *index as usize >= height) {
            self.in_locals.pop();
        }
    }

    pub fn function_type(&self, id: TypeId) -> Result<&'a FuncType> {
        match self.module.types.func(id) {
            Some(ty) => Ok(ty),
            None => self.fail("type mismatch: not a function type"),
        }
    }

    pub fn set_catch_target(&mut self, region: usize, index: usize, target: usize) {
        let catches: &mut Vec<Catch> = &mut self.regions[region].catches;
        catches[index].target = target as u32;
    }
}
