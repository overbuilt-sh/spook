//! Blocks, branches, calls and exceptions.

use std::collections::HashMap;

use super::operand::Types;
use super::*;
use crate::code::Catch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Function,
    Block,
    Loop(u32),
    /// Has the branch to the other part.
    If(Option<usize>),
    Else,
    TryTable,
    /// The older form of exception handling, which browsers still support.
    Try,
    Catch,
    CatchAll,
}

/// Something to fill in once it is known where a block ends.
#[derive(Clone, Copy, Debug)]
enum Fixup {
    Branch(usize),
    Catch { region: u32, index: usize },
}

#[derive(Debug)]
pub struct Control<'a> {
    frame: Frame,
    params: Types<'a>,
    results: Types<'a>,
    /// How many operands were there before the block's own.
    pub height: usize,
    /// Where results go.
    pub slot: u32,
    pub is_unreachable: bool,
    /// Nothing got to the start of the block.
    was_dead: bool,
    /// How many locals were set before.
    set: usize,
    fixups: Vec<Fixup>,
    /// What catches exceptions here.
    region: Option<u32>,
    /// The region whose handlers are the parts of an older `try`.
    legacy: Option<u32>,
}

impl<'a> Control<'a> {
    pub fn new(frame: Frame, params: Types<'a>, results: Types<'a>, height: usize, slot: u32) -> Self {
        Self {
            frame,
            params,
            results,
            height,
            slot,
            is_unreachable: false,
            was_dead: false,
            set: 0,
            fixups: Vec::new(),
            region: None,
            legacy: None,
        }
    }

    /// What a branch to the block brings along.
    fn label(&self) -> Types<'a> {
        if matches!(self.frame, Frame::Loop(_)) { self.params } else { self.results }
    }
}

/// What a branch depends on.
#[derive(Clone, Copy, Debug)]
enum Condition {
    Slot(u16),
    /// A comparison that is yet to happen.
    Compare(Op),
}

/// With more values than this, one operation copies all.
const MOST_COPIES: usize = 4;

impl<'a> Compiler<'a> {
    pub fn control(&mut self, opcode: u8) -> Result<()> {
        self.exceptions.has_old |= matches!(opcode, 0x06 | 0x07 | 0x09 | 0x18 | 0x19);
        self.exceptions.has_new |= matches!(opcode, 0x0a | 0x1f);
        match opcode {
            0x02 | 0x03 | 0x06 => self.block(opcode)?,
            0x04 => {
                let (params, results) = self.block_type()?;
                let condition = self.pop_condition()?;
                let index = self.controls.len();
                self.enter(Frame::If(None), params, results)?;
                let branch = self.emit_branch(condition, false);
                self.controls[index].frame = Frame::If(branch);
            }
            0x05 => {
                let Some(Frame::If(branch)) = self.controls.last().map(|c| c.frame) else {
                    return self.fail("else found outside of an if");
                };
                self.finish_part()?;
                let params = self.next_part(Frame::Else);
                if let Some(branch) = branch {
                    self.patch(branch, self.code.len());
                }
                self.push_all(params.as_slice());
            }
            0x07 | 0x19 => self.legacy_catch(opcode == 0x07)?,
            0x08 => {
                let index = self.reader.u32()?;
                let ty = self.tag_type(index)?;
                let window = self.pop_window(&ty.params)?;
                self.emit_op(Op::wide(Code::Throw, window, index));
                self.set_unreachable();
            }
            0x09 => {
                let target = self.label()?;
                let control = &self.controls[target];
                if !matches!(control.frame, Frame::Catch | Frame::CatchAll) {
                    return self.fail("rethrow target is not a catch block");
                }
                self.emit(Code::ThrowRef, control.slot as u16, 0, 0);
                self.set_unreachable();
            }
            0x0a => {
                let exception = self.pop_slot(ValType::Ref(RefType::EXN))?;
                self.emit(Code::ThrowRef, exception, 0, 0);
                self.set_unreachable();
            }
            0x0b => self.end()?,
            0x0c => {
                let target = self.label()?;
                let types = self.controls[target].label();
                self.check_top(types.as_slice(), false)?;
                self.branch(target);
                self.set_unreachable();
            }
            0x0d => {
                let target = self.label()?;
                let condition = self.pop_condition()?;
                let types = self.controls[target].label();
                self.check_top(types.as_slice(), true)?;
                self.branch_if(condition, true, target);
            }
            0x0e => self.branch_table()?,
            0x0f => {
                self.check_top(self.results, false)?;
                self.branch(0);
                self.set_unreachable();
            }
            0x10 | 0x12 => {
                let index = self.reader.u32()?;
                let Some(id) = self.module.functions.get(index as usize) else {
                    return self.fail(format!("unknown function {index}"));
                };
                let ty = self.function_type(*id)?;
                let window = self.pop_window(&ty.params)?;
                if opcode == 0x12 {
                    self.finish_tail_call(Op::wide(Code::ReturnCall, window, index), &ty.results)?;
                    return Ok(());
                }
                let imported = self.module.imported.functions as u32;
                self.emit_op(match index.checked_sub(imported) {
                    Some(index) => Op::wide(Code::Call, window, index),
                    None => Op::wide(Code::CallImport, window, index),
                });
                self.push_all(&ty.results);
            }
            0x11 | 0x13 => {
                let id = self.type_id()?;
                let table = self.reader.u32()?;
                let ty = self.table(table)?;
                if !self.module.types.ref_matches(ty.element, RefType::FUNC) {
                    return self.fail("type mismatch: the table is not one of functions");
                }
                let callee = self.pop_slot(if ty.is_64 { ValType::I64 } else { ValType::I32 })?;
                let ty = self.function_type(id)?;
                let window = self.pop_window(&ty.params)?;
                if opcode == 0x13 {
                    self.finish_tail_call(Op::new(Code::ReturnCallIndirect, window, callee, 0), &ty.results)?;
                } else {
                    self.emit(Code::CallIndirect, window, callee, 0);
                    self.push_all(&ty.results);
                }
                // In unreachable code, there is nothing these belong to.
                if self.code.last().is_some_and(|op| {
                    matches!(op.code, Code::CallIndirect | Code::ReturnCallIndirect) && op.a == window
                }) {
                    self.code.push(Op::extra(u64::from(id.0)));
                    self.code.push(Op::extra(u64::from(table)));
                }
            }
            0x14 | 0x15 => {
                let id = self.type_id()?;
                let ty = self.function_type(id)?;
                let callee = ValType::Ref(RefType { nullable: true, heap: Heap::Type(id) });
                let callee = self.pop_slot(callee)?;
                let window = self.pop_window(&ty.params)?;
                if opcode == 0x15 {
                    self.finish_tail_call(Op::new(Code::ReturnCallRef, window, callee, 0), &ty.results)?;
                } else {
                    self.emit(Code::CallRef, window, callee, 0);
                    self.push_all(&ty.results);
                }
            }
            0x18 => {
                if self.controls.last().map(|c| c.frame) != Some(Frame::Try) {
                    return self.fail("delegate found outside of a try");
                }
                let depth = self.reader.u32()? as usize;
                // Counts from outside of the try.
                let Some(target) = self.controls.len().checked_sub(depth + 2) else {
                    return self.fail(format!("unknown label {depth}"));
                };
                let next = self.controls[target].region;
                let own = self.controls.last().and_then(|c| c.region);
                self.finish_part()?;
                if let Some(region) = own.filter(|_| !self.controls.last().is_none_or(|c| c.was_dead)) {
                    self.regions[region as usize].next = next;
                }
                self.leave();
            }
            0x1f => self.try_table()?,
            0xd5 | 0xd6 => {
                let target = self.label()?;
                let types = self.controls[target].label();
                let value = self.pop_ref()?;
                let slot = self.read(value);
                let ty = value.non_null();
                if opcode == 0xd5 {
                    self.check_top(types.as_slice(), true)?;
                    self.branch_if(Condition::Slot(slot), false, target);
                    self.push_again(value, ty);
                } else {
                    let Some((_, rest)) = types.as_slice().split_last() else {
                        return self.fail("type mismatch: the label does not take a reference");
                    };
                    self.push_again(value, ty);
                    self.check_top(types.as_slice(), false)?;
                    self.branch_if(Condition::Slot(slot), true, target);
                    self.pop()?;
                    self.check_top(rest, true)?;
                }
            }
            _ => return self.fail(format!("illegal opcode 0x{opcode:x}")),
        }
        Ok(())
    }

    /// Reads a label and returns the position of its block.
    fn label(&mut self) -> Result<usize> {
        let depth = self.reader.u32()?;
        match self.controls.len().checked_sub(depth as usize + 1) {
            Some(index) => Ok(index),
            None => self.fail(format!("unknown label {depth}")),
        }
    }

    fn tag_type(&self, index: u32) -> Result<&'a crate::types::FuncType> {
        match self.module.tags.get(index as usize) {
            Some(id) => self.function_type(*id),
            None => self.fail(format!("unknown tag {index}")),
        }
    }

    fn block_type(&mut self) -> Result<(Types<'a>, Types<'a>)> {
        let none = Types::Many(&[]);
        match self.reader.peek() {
            Some(0x40) => {
                self.reader.byte()?;
                Ok((none, none))
            }
            // One byte that is negative as a number.
            Some(0x41..=0x7f) => {
                let ids = &self.module.type_ids;
                let ty = self.reader.value(&|index| ids.get(index as usize).copied())?;
                Ok((none, Types::One(ty)))
            }
            _ => {
                let index = self.reader.block_index()?;
                let Some(id) = self.module.type_ids.get(index as usize) else {
                    return self.fail(format!("unknown type {index}"));
                };
                let ty = self.function_type(*id)?;
                Ok((Types::Many(&ty.params), Types::Many(&ty.results)))
            }
        }
    }

    // Blocks.

    fn enter(&mut self, frame: Frame, params: Types<'a>, results: Types<'a>) -> Result<()> {
        let count = params.as_slice().len();
        self.check_top(params.as_slice(), true)?;
        self.leave_locals();
        let slot = u32::from(self.settle_top(count));
        let mut control = Control::new(frame, params, results, self.operands.len() - count, slot);
        control.was_dead = self.is_dead;
        control.set = self.set_order.len();
        control.region = self.controls.last().and_then(|c| c.region);
        self.controls.push(control);
        self.last = None;
        Ok(())
    }

    fn block(&mut self, opcode: u8) -> Result<()> {
        let (params, results) = self.block_type()?;
        let frame = match opcode {
            0x02 => Frame::Block,
            0x03 => Frame::Loop(0),
            _ => Frame::Try,
        };
        self.enter(frame, params, results)?;
        if opcode == 0x03
            && let Some(control) = self.controls.last_mut()
        {
            control.frame = Frame::Loop(self.code.len() as u32);
        } else if opcode == 0x06 {
            self.open_region();
        }
        Ok(())
    }

    /// Starts to catch exceptions in the block just entered.
    fn open_region(&mut self) {
        if self.is_dead {
            return;
        }
        let index = self.regions.len() as u32;
        let Some(control) = self.controls.last_mut() else { return };
        let outer = control.region.replace(index);
        let start = self.code.len() as u32;
        self.regions.push(Region { start, end: u32::MAX, outer, next: outer, catches: Vec::new() });
    }

    /// Stops catching what the innermost block catches.
    fn close_region(&mut self) {
        let end = self.code.len() as u32;
        let Some(control) = self.controls.last_mut() else { return };
        if !control.was_dead
            && matches!(control.frame, Frame::Try | Frame::TryTable)
            && let Some(region) = control.region
        {
            let region = &mut self.regions[region as usize];
            region.end = end;
            control.region = region.outer;
        }
    }

    /// Checks the results at the end of a part of a block, and gets them where
    /// they belong.
    fn finish_part(&mut self) -> Result<()> {
        let Some(control) = self.controls.last() else { return Ok(()) };
        let (height, slot, results) = (control.height, control.slot, control.results);
        self.check_top(results.as_slice(), true)?;
        let count = results.as_slice().len();
        if self.operands.len() != height + count {
            return self.fail("type mismatch: values remaining on stack at end of block");
        }
        let first = self.settle_top(count);
        if u32::from(first) != slot {
            self.move_top(count, slot as u16);
        }
        Ok(())
    }

    /// Goes on with another part of the innermost block. Returns the types of
    /// the block's parameters.
    fn next_part(&mut self, frame: Frame) -> Types<'a> {
        if !self.is_dead {
            let at = self.code.len();
            self.code.push(Op::new(Code::Br, 0, 0, 0));
            if let Some(control) = self.controls.last_mut() {
                control.fixups.push(Fixup::Branch(at));
            }
        }
        self.close_region();
        let Some(control) = self.controls.last_mut() else { return Types::Many(&[]) };
        control.frame = frame;
        control.is_unreachable = false;
        let (height, slot, set, params) = (control.height, control.slot, control.set, control.params);
        self.is_dead = control.was_dead;
        self.last = None;
        self.truncate(height);
        self.slot = slot;
        self.forget_set(set);
        params
    }

    fn forget_set(&mut self, count: usize) {
        for index in self.set_order.drain(count..) {
            self.set.remove(&index);
        }
    }

    fn end(&mut self) -> Result<()> {
        let Some(frame) = self.controls.last().map(|c| c.frame) else { return Ok(()) };
        if frame == Frame::Function {
            self.check_top(self.results, false)?;
            if self.operands.len() != self.results.len() {
                return self.fail("type mismatch: values remaining on stack at end of function");
            }
            self.branch(0);
            self.controls.clear();
            return Ok(());
        }
        self.finish_part()?;
        if let Frame::If(branch) = frame {
            // The other part is empty, so what goes in has to be what comes out.
            let Some(control) = self.controls.last_mut() else { return Ok(()) };
            let (params, results) = (control.params, control.results);
            control.fixups.extend(branch.map(Fixup::Branch));
            if params.as_slice().len() != results.as_slice().len() {
                return self.fail("type mismatch: if without else has to keep its parameters");
            }
            for (param, result) in params.as_slice().iter().zip(results.as_slice()) {
                self.check(*param, *result)?;
            }
        }
        self.leave();
        Ok(())
    }

    /// Ends the innermost block, whose results are in place.
    fn leave(&mut self) {
        self.close_region();
        let Some(control) = self.controls.pop() else { return };
        let target = self.code.len();
        if !control.fixups.is_empty() {
            self.is_dead = false;
            self.last = None;
        }
        for fixup in control.fixups {
            match fixup {
                Fixup::Branch(at) => self.patch(at, target),
                Fixup::Catch { region, index } => self.set_catch_target(region as usize, index, target),
            }
        }
        let last = self.last;
        let hidden = usize::from(matches!(control.frame, Frame::Catch | Frame::CatchAll));
        self.truncate(control.height - hidden);
        self.slot = control.slot;
        self.push_all(control.results.as_slice());
        self.last = last;
        self.forget_set(control.set);
    }

    pub fn set_unreachable(&mut self) {
        self.is_dead = true;
        self.last = None;
        if let Some(control) = self.controls.last_mut() {
            control.is_unreachable = true;
            let height = control.height;
            self.truncate(height);
        }
    }

    // Branches.

    fn pop_condition(&mut self) -> Result<Condition> {
        let operand = self.pop_expect(ValType::I32)?;
        if operand.place == operand::Place::Home
            && let Some(last) = self.last.take()
            && let Some(op) = self.code.get(last).copied()
            && op.a == operand.home
            && last + 1 == self.code.len()
            && numeric::branch_on(op.code).is_some()
        {
            self.code.pop();
            return Ok(Condition::Compare(op));
        }
        Ok(Condition::Slot(self.read(operand)))
    }

    /// Adds a branch that is taken if the condition is as expected. Returns
    /// what to give to [`Self::patch`].
    fn emit_branch(&mut self, condition: Condition, expected: bool) -> Option<usize> {
        if self.is_dead {
            return None;
        }
        self.last = None;
        let at = self.code.len();
        let op = match condition {
            Condition::Slot(slot) => Op::new(if expected { Code::BrIf } else { Code::BrIfZero }, slot, 0, 0),
            Condition::Compare(op) => {
                // Skips a branch that reaches everything.
                let is_far = self.has_far_branches;
                let op = if expected == is_far { numeric::inverse(op) } else { op };
                let code = numeric::branch_on(op.code).unwrap_or(Code::Unreachable);
                self.code.push(Op::new(code, 1, op.b, op.c));
                if is_far {
                    self.code.push(Op::new(Code::Br, 0, 0, 0));
                    return Some(at + 1);
                }
                return Some(at);
            }
        };
        self.code.push(op);
        Some(at)
    }

    fn patch(&mut self, at: usize, target: usize) {
        let distance = target as i64 - at as i64 - 1;
        let op = &mut self.code[at];
        match op.code {
            Code::Br | Code::BrIf | Code::BrIfZero => *op = Op::wide(op.code, op.a, distance as i32 as u32),
            _ => match i16::try_from(distance) {
                Ok(distance) => op.a = distance as u16,
                Err(_) => self.too_far = true,
            },
        }
    }

    fn patch_to(&mut self, at: usize, target: usize) {
        let control = &mut self.controls[target];
        if let Frame::Loop(start) = control.frame {
            self.patch(at, start as usize);
        } else {
            control.fixups.push(Fixup::Branch(at));
        }
    }

    /// Copies the topmost operands to slots that are not above theirs, without
    /// taking them off the stack.
    fn move_top(&mut self, count: usize, slot: u16) {
        self.last = None;
        let first = self.operands.len() - count;
        let mut to = slot;
        if count > MOST_COPIES {
            let from = self.settle_top(count);
            if from != to {
                self.emit(Code::CopyRange, to, from, (self.slot - u32::from(from)) as u16);
            }
            return;
        }
        for index in first..self.operands.len() {
            let operand = self.operands[index];
            self.store_operand(operand, to);
            self.last = None;
            to = to.wrapping_add(operand.ty.slots() as u16);
        }
    }

    /// Whether operands are not yet where a branch has to bring them.
    fn has_to_move(&self, target: usize) -> bool {
        let types = self.controls[target].label();
        let first = self.operands.len() - types.as_slice().len();
        match self.operands.get(first) {
            None => false,
            Some(operand) => {
                u32::from(operand.home) != self.controls[target].slot
                    || self.operands[first..].iter().any(|o| o.place != operand::Place::Home)
            }
        }
    }

    /// Adds a branch that is always taken, with checked operands.
    fn branch(&mut self, target: usize) {
        if self.is_dead {
            return;
        }
        let control = &self.controls[target];
        let types = control.label();
        let count = types.as_slice().len();
        if control.frame == Frame::Function {
            self.settle_results(count);
            match self.operands.last() {
                Some(value) if count == 1 && value.ty != ValType::V128 => {
                    let value = self.read(*value);
                    self.emit(Code::ReturnValue, value, 0, 0);
                }
                Some(_) if count > 0 => {
                    let from = self.settle_top(count);
                    self.emit(Code::CopyRange, 0, from, (self.slot - u32::from(from)) as u16);
                    self.emit(Code::Return, 0, 0, 0);
                }
                _ => self.emit(Code::Return, 0, 0, 0),
            }
            return;
        }
        if self.has_to_move(target) {
            self.move_top(count, self.controls[target].slot as u16);
        }
        let at = self.code.len();
        self.emit(Code::Br, 0, 0, 0);
        self.patch_to(at, target);
    }

    /// Results go where locals are, so all but a single one have to be out of
    /// there first.
    fn settle_results(&mut self, count: usize) {
        if count > 1 || self.operands.last().is_some_and(|o| count == 1 && o.ty == ValType::V128) {
            self.settle_top(count);
        }
    }

    fn branch_if(&mut self, condition: Condition, expected: bool, target: usize) {
        if self.is_dead {
            return;
        }
        let is_return = self.controls[target].frame == Frame::Function;
        let count = self.controls[target].label().as_slice().len();
        if is_return {
            self.settle_results(count);
        } else if count > MOST_COPIES {
            self.settle_top(count);
        }
        if !is_return && !self.has_to_move(target) {
            if let Some(at) = self.emit_branch(condition, expected) {
                self.patch_to(at, target);
            }
            return;
        }
        let over = self.emit_branch(condition, !expected);
        self.branch(target);
        if let Some(over) = over {
            self.patch(over, self.code.len());
        }
        self.last = None;
    }

    fn branch_table(&mut self) -> Result<()> {
        let count = self.reader.u32()? as usize;
        if count > self.reader.remaining() {
            return self.fail("unexpected end");
        }
        let index = self.pop_slot(ValType::I32)?;
        let mut arity = None;
        let mut known = HashMap::new();
        let mut targets = Vec::with_capacity(count + 1);
        for _ in 0..=count {
            let target = self.label()?;
            if known.insert(target, None).is_none() {
                let types = self.controls[target].label();
                let own = types.as_slice().len();
                if *arity.get_or_insert(own) != own {
                    return self.fail("type mismatch: br_table target labels have different number of types");
                }
                self.check_top(types.as_slice(), false)?;
            }
            targets.push(target);
        }
        if !self.is_dead {
            let arity = arity.unwrap_or(0);
            self.settle_top(arity);
            self.emit_op(Op::wide(Code::BrTable, index, count as u32));
            let table = self.code.len();
            self.code.resize(table + targets.len(), Op::new(Code::Br, 0, 0, 0));
            for (at, target) in targets.into_iter().enumerate() {
                let at = table + at;
                if self.controls[target].frame == Frame::Function && arity == 0 {
                    self.code[at] = Op::new(Code::Return, 0, 0, 0);
                } else if self.controls[target].frame != Frame::Function && !self.has_to_move(target) {
                    self.patch_to(at, target);
                } else if let Some(Some(stub)) = known.get(&target) {
                    self.patch(at, *stub);
                } else {
                    let stub = self.code.len();
                    known.insert(target, Some(stub));
                    self.patch(at, stub);
                    self.branch(target);
                }
            }
        }
        self.set_unreachable();
        Ok(())
    }

    /// `br_on_cast` and `br_on_cast_fail`.
    pub fn branch_on_cast(&mut self, branch_if_matches: bool) -> Result<()> {
        let flags = self.reader.byte()?;
        if flags > 3 {
            return self.fail("malformed br_on_cast flags");
        }
        let target = self.label()?;
        let from = RefType { nullable: flags & 1 != 0, heap: self.heap()? };
        let to = RefType { nullable: flags & 2 != 0, heap: self.heap()? };
        if !self.module.types.ref_matches(to, from) {
            return self.fail("type mismatch: the type of a cast has to be a subtype");
        }
        // What is left if it is not of the type.
        let rest = RefType { nullable: from.nullable && !to.nullable, heap: from.heap };
        let (taken, other) = if branch_if_matches { (to, rest) } else { (rest, to) };
        let types = self.controls[target].label();
        let Some((_, below)) = types.as_slice().split_last() else {
            return self.fail("type mismatch: the label does not take a reference");
        };
        let value = self.pop_expect(ValType::Ref(from))?;
        let slot = self.read(value);
        self.push_again(value, ValType::Ref(taken));
        self.check_top(types.as_slice(), false)?;
        let result = self.push(ValType::I32);
        self.pop()?;
        self.emit_test(result, slot, to);
        self.branch_if(Condition::Slot(result), branch_if_matches, target);
        let value = self.pop()?;
        self.check_top(below, true)?;
        self.push_again(value, ValType::Ref(other));
        Ok(())
    }

    // Calls.

    fn finish_tail_call(&mut self, op: Op, results: &[ValType]) -> Result<()> {
        let matches = results.len() == self.results.len()
            && results.iter().zip(self.results).all(|(a, b)| self.module.types.matches(*a, *b));
        if !matches {
            return self.fail("type mismatch: a tail call has to return what its function does");
        }
        self.emit_op(op);
        self.set_unreachable();
        Ok(())
    }

    // Exceptions.

    fn try_table(&mut self) -> Result<()> {
        let (params, results) = self.block_type()?;
        let count = self.reader.count(limits::FUNCTION_BYTES, "catch clauses")?;
        let mut catches = Vec::with_capacity(count);
        for _ in 0..count {
            let kind = self.reader.byte()?;
            if kind > 3 {
                return self.fail("malformed catch clause");
            }
            let tag = if kind < 2 { Some(self.reader.u32()?) } else { None };
            let has_reference = kind & 1 != 0;
            let mut types = match tag {
                Some(tag) => self.tag_type(tag)?.params.to_vec(),
                None => Vec::new(),
            };
            let size = crate::types::slots(&types) as u16;
            if has_reference {
                types.push(ValType::Ref(RefType::EXN.non_null()));
            }
            let target = self.label()?;
            let label = self.controls[target].label();
            let label = label.as_slice();
            if label.len() != types.len() {
                return self.fail("type mismatch: the label of a catch clause takes something else");
            }
            for (ty, expected) in types.iter().zip(label) {
                self.check(*ty, *expected)?;
            }
            catches.push((tag, has_reference.then_some(size), target));
        }
        self.enter(Frame::TryTable, params, results)?;
        if self.is_dead {
            return Ok(());
        }
        // Handlers that leave the function need something that does.
        let mut return_stub = 0;
        if catches.iter().any(|(_, _, target)| self.controls[*target].frame == Frame::Function) {
            self.emit_op(Op::wide(Code::Br, 0, 1));
            return_stub = self.code.len() as u32;
            self.emit(Code::Return, 0, 0, 0);
        }
        self.open_region();
        let region = self.regions.len() - 1;
        for (index, (tag, reference, target)) in catches.into_iter().enumerate() {
            let control = &mut self.controls[target];
            let (payload, target) = match control.frame {
                Frame::Function => (0, return_stub),
                Frame::Loop(start) => (control.slot as u16, start),
                _ => {
                    control.fixups.push(Fixup::Catch { region: region as u32, index });
                    (control.slot as u16, 0)
                }
            };
            let reference = reference.map(|size| payload.wrapping_add(size));
            self.regions[region].catches.push(Catch { tag, payload, reference, target });
        }
        Ok(())
    }

    fn legacy_catch(&mut self, has_tag: bool) -> Result<()> {
        let frame = self.controls.last().map(|c| c.frame);
        if !matches!(frame, Some(Frame::Try | Frame::Catch)) {
            return self.fail("catch found outside of a try");
        }
        let (tag, types) = if has_tag {
            let tag = self.reader.u32()?;
            (Some(tag), &*self.tag_type(tag)?.params)
        } else {
            (None, &[][..])
        };
        self.finish_part()?;
        let region =
            if frame == Some(Frame::Try) { self.controls.last().and_then(|c| c.region) } else { None };
        if frame == Some(Frame::Catch) {
            // Without what it hid.
            if let Some(control) = self.controls.last_mut() {
                control.height -= 1;
            }
        }
        self.next_part(if has_tag { Frame::Catch } else { Frame::CatchAll });
        // The exception itself stays below its values, for `rethrow`.
        let slot = self.push(ValType::Ref(RefType::EXN));
        self.push_all(types);
        let Some(control) = self.controls.last_mut() else { return Ok(()) };
        control.height += 1;
        if self.is_dead {
            return Ok(());
        }
        let handler = Catch {
            tag,
            payload: slot.wrapping_add(1),
            reference: Some(slot),
            target: self.code.len() as u32,
        };
        let region = region.or(control.legacy);
        control.legacy = region;
        if let Some(region) = region {
            self.regions[region as usize].catches.push(handler);
        }
        Ok(())
    }
}
