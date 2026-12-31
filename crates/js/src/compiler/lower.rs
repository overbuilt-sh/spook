//! Stack code to register code.
//!
//! The compiler emits code for a stack machine, which is simple to get right.
//! How high the stack is at each instruction is known in advance, so every
//! place on it can be a register of the function's frame. Common instructions
//! then name their operands, wherever these are, and most of the pushing and
//! popping goes away.
//!
//! The rest runs as it is, on the real stack. `Op::Stack` cuts the frame off at
//! the height that such instructions expect, and `Op::Registers` brings it back
//! to its full size. Code that a jump, a call or an exception leads to always
//! finds a frame of full size.

use super::code::Code;
use super::op::*;
use super::switch::Switch;
use crate::hash::FastMap;
use crate::syntax::ast::BinaryOp;
use crate::value::{Packed, Value};

/// Registers before the locals: the running function and `this`.
const CALLEE: u16 = 0;
const THIS: u16 = 1;
const FIRST_LOCAL: usize = 2;

/// Where a value on the imagined stack is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    /// In the register that belongs to its place on the stack.
    Home,
    /// In another register, which keeps its value as long as this is on the stack.
    Register(u16),
    /// In the list of constants.
    Constant(u32),
}

/// What an instruction that runs on the real stack does to its height.
enum Effect {
    Falls(i32),
    /// The same for one that leaves the loop, which then restores the frame.
    Leaves(i32),
    Ends,
    Jumps {
        falls: i32,
        jumps: i32,
        target: u32,
    },
}

struct Lowering<'a> {
    old: &'a [Op],
    switches: &'a [Switch],
    ops: Vec<Op>,
    positions: Vec<(u32, u32)>,
    constants: Vec<Packed>,
    /// Numbers and other constants that were needed as operands.
    constant_index: FastMap<Packed, u32>,
    stack: Vec<Entry>,
    max_height: usize,
    local_count: usize,
    /// The instruction that is being lowered.
    at: usize,
    offset: u32,
    is_target: Vec<bool>,
    /// The height at places that jumps lead to.
    heights: Vec<Option<u32>>,
    /// How high the real stack is, if it does not have the full size.
    cut: Option<usize>,
    /// The instruction that put the topmost value into its home, if it is the last one.
    definition: Option<usize>,
    /// The last copy to a home, which the next one can become a part of.
    last_move: Option<usize>,
    has_failed: bool,
}

/// Lowers a finished function. Fails if it needs too many registers.
pub fn lower(code: &mut Code) -> Result<(), ()> {
    let old = std::mem::take(&mut code.ops);
    let mut lowering = Lowering {
        ops: Vec::with_capacity(old.len()),
        positions: Vec::with_capacity(code.positions.len()),
        constants: std::mem::take(&mut code.constants),
        constant_index: FastMap::default(),
        stack: Vec::new(),
        max_height: 0,
        local_count: code.local_count as usize,
        at: 0,
        offset: code.start,
        is_target: vec![false; old.len() + 1],
        heights: vec![None; old.len() + 1],
        cut: None,
        definition: None,
        last_move: None,
        has_failed: false,
        old: &old,
        switches: &code.switches,
    };
    for target in old.iter().filter_map(|op| op.target()) {
        lowering.is_target[target as usize] = true;
    }
    for target in lowering.switches.iter().flat_map(|switch| &switch.targets) {
        lowering.is_target[*target as usize] = true;
    }

    let mut new_index = vec![0; old.len() + 1];
    let mut positions = code.positions.iter().peekable();
    let mut is_reachable = true;
    let mut next = 0;
    while next < old.len() {
        let at = next;
        while let Some((_, offset)) = positions.next_if(|(p, _)| *p as usize <= at) {
            lowering.offset = *offset;
        }
        lowering.at = at;
        if lowering.is_target[at] {
            if is_reachable {
                lowering.settle(at);
            } else if let Some(height) = lowering.heights[at] {
                lowering.stack = vec![Entry::Home; height as usize];
                lowering.cut = None;
                is_reachable = true;
            }
            lowering.definition = None;
            lowering.last_move = None;
        }
        new_index[at] = lowering.ops.len() as u32;
        next += 1;
        if is_reachable {
            let (falls_through, skipped) = lowering.instruction(old[at]);
            is_reachable = falls_through;
            for _ in 0..skipped {
                new_index[next] = lowering.ops.len() as u32;
                next += 1;
            }
        }
    }
    new_index[old.len()] = lowering.ops.len() as u32;

    let registers = FIRST_LOCAL + lowering.local_count + lowering.max_height;
    if lowering.has_failed || registers > usize::from(u16::MAX) {
        return Err(());
    }
    for op in &mut lowering.ops {
        if let Some(target) = op.target_mut() {
            *target = new_index[*target as usize];
        }
    }
    for (start, end) in &mut code.strict_ranges {
        (*start, *end) = (new_index[*start as usize], new_index[*end as usize]);
    }
    code.frame_size = (lowering.local_count + lowering.max_height) as u32;
    code.constants = lowering.constants;
    code.positions = lowering.positions;
    code.ops = lowering.ops;
    code.ops.shrink_to_fit();
    for target in code.switches.iter_mut().flat_map(|switch| &mut switch.targets) {
        *target = new_index[*target as usize];
    }
    Ok(())
}

impl Lowering<'_> {
    fn emit(&mut self, op: Op) {
        if self.positions.last().is_none_or(|(_, offset)| *offset != self.offset) {
            self.positions.push((self.ops.len() as u32, self.offset));
        }
        self.ops.push(op);
    }

    /// Emits an instruction that works on registers.
    fn emit_on_registers(&mut self, op: Op) {
        if self.cut.take().is_some() {
            self.emit(Op::Registers);
        }
        self.emit(op);
    }

    /// The register that belongs to a place on the stack. Too large ones wrap
    /// around, but then the function is refused in the end.
    fn home(&self, place: usize) -> u16 {
        (FIRST_LOCAL + self.local_count + place) as u16
    }

    fn local(slot: u32) -> u16 {
        (FIRST_LOCAL + slot as usize) as u16
    }

    fn push(&mut self, entry: Entry) {
        self.stack.push(entry);
        self.max_height = self.max_height.max(self.stack.len());
    }

    /// Emits an instruction with a result, given the register for it.
    fn define(&mut self, op: impl FnOnce(u16) -> Op) {
        self.push(Entry::Home);
        let op = op(self.home(self.stack.len() - 1));
        self.emit_on_registers(op);
        self.definition = Some(self.ops.len() - 1);
    }

    fn pop(&mut self) -> Entry {
        self.stack.pop().unwrap_or(Entry::Home)
    }

    /// Puts the value of a place into the register that belongs to it.
    fn bring_home(&mut self, place: usize) {
        let home = self.home(place);
        match std::mem::replace(&mut self.stack[place], Entry::Home) {
            Entry::Home => {}
            entry => self.move_to(home, entry),
        }
    }

    fn move_to(&mut self, register: u16, entry: Entry) {
        self.definition = None;
        if let Entry::Register(second) = entry {
            if let Some(at) = self.last_move.take().filter(|at| *at + 1 == self.ops.len())
                && let Op::Move { to, from: first } = self.ops[at]
                && to.checked_add(1) == Some(register)
            {
                self.ops[at] = Op::MoveTwo { to, first, second };
                return;
            }
            self.emit_on_registers(Op::Move { to: register, from: second });
            self.last_move = Some(self.ops.len() - 1);
            return;
        }
        self.emit_on_registers(match entry {
            Entry::Home | Entry::Register(_) => unreachable!("the caller knows which register that is"),
            Entry::Constant(index) => match self.constants[index as usize].as_number() {
                Some(n) if is_small(n) => Op::LoadInt { to: register, value: n as i32 },
                _ => Op::LoadConstant { to: register, index },
            },
        });
    }

    fn bring_all_home(&mut self) {
        (0..self.stack.len()).for_each(|place| self.bring_home(place));
    }

    /// The register that holds the value `below` the topmost one.
    fn operand(&mut self, below: usize) -> u16 {
        let place = self.stack.len() - 1 - below;
        match self.stack[place] {
            Entry::Home => self.home(place),
            Entry::Register(register) => register,
            Entry::Constant(_) => {
                self.bring_home(place);
                self.home(place)
            }
        }
    }

    /// The topmost value as a constant, if it is one that an instruction can name.
    fn constant_operand(&self) -> Option<u16> {
        match self.stack.last() {
            Some(Entry::Constant(index)) => u16::try_from(*index).ok(),
            _ => None,
        }
    }

    fn drop_entries(&mut self, count: usize) {
        self.stack.truncate(self.stack.len() - count);
    }

    fn constant(&mut self, value: Value) -> Entry {
        let value = Packed::new(value);
        let constants = &mut self.constants;
        Entry::Constant(*self.constant_index.entry(value).or_insert_with(|| {
            constants.push(value);
            constants.len() as u32 - 1
        }))
    }

    /// Makes the state what everything that leads to `target` agrees on.
    fn settle(&mut self, target: usize) {
        self.bring_all_home();
        if self.cut.take().is_some() {
            self.emit(Op::Registers);
        }
        self.record(target, self.stack.len());
        let height = self.heights[target].unwrap_or_default() as usize;
        self.stack.truncate(height);
    }

    fn record(&mut self, target: usize, height: usize) {
        // Nothing was generated for code that only a jump backwards leads to.
        // The compiler has no such loops.
        self.has_failed |= target < self.at && self.heights[target].is_none();
        // Jumps out of an expression leave behind what it had on the stack, and
        // nobody looks at that again.
        let height = self.heights[target].map_or(height, |known| height.min(known as usize));
        self.heights[target] = Some(height as u32);
        self.max_height = self.max_height.max(height);
    }

    /// Emits a jump that takes the stack along without the `dropped` topmost values.
    fn jump(&mut self, op: Op, target: u32, dropped: usize) {
        let height = self.stack.len() - dropped;
        (0..height).for_each(|place| self.bring_home(place));
        self.emit_on_registers(op);
        self.record(target as usize, height);
        self.definition = None;
    }

    /// Before a local changes: entries that stand for it need its value now.
    fn local_changes(&mut self, register: u16) -> bool {
        let mut any = false;
        for place in 0..self.stack.len() {
            if self.stack[place] == Entry::Register(register) {
                self.bring_home(place);
                any = true;
            }
        }
        any
    }

    fn store_local(&mut self, slot: u32) {
        let to = Self::local(slot);
        let top = self.stack.len() - 1;
        let entry = self.pop();
        if entry == Entry::Register(to) {
            return;
        }
        let from = match entry {
            Entry::Home => self.home(top),
            Entry::Register(from) => from,
            Entry::Constant(_) => {
                self.local_changes(to);
                return self.move_to(to, entry);
            }
        };
        let definition = self.definition.take().filter(|at| *at + 1 == self.ops.len());
        if self.local_changes(to) {
            return self.move_to(to, Entry::Register(from));
        }
        if let Some(at) = definition
            && let Some(result) = self.ops[at].result_mut().filter(|result| **result == from)
        {
            if entry == Entry::Home {
                *result = to;
                return;
            }
            // A copy was stored, so whoever wants the value again finds it there.
            if let Some(place) = top.checked_sub(1)
                && self.stack[place] == Entry::Home
                && from == (FIRST_LOCAL + self.local_count + place) as u16
            {
                *result = to;
                self.stack[place] = Entry::Register(to);
                return;
            }
        }
        self.move_to(to, Entry::Register(from));
    }

    fn unary(&mut self, op: impl FnOnce(u16, u16) -> Op) {
        let from = self.operand(0);
        self.pop();
        self.define(|to| op(to, from));
    }

    fn binary(&mut self, op: BinaryOp) {
        if let Some(constant) = self.constant_operand() {
            let left = self.operand(1);
            self.drop_entries(2);
            return self.define(|to| match op {
                BinaryOp::Add => Op::AddConstant { to, left, constant },
                BinaryOp::Sub => Op::SubConstant { to, left, constant },
                BinaryOp::Mul => Op::MulConstant { to, left, constant },
                BinaryOp::Div => Op::DivConstant { to, left, constant },
                _ => Op::ComputeConstant { op, to, left, constant },
            });
        }
        let (left, right) = (self.operand(1), self.operand(0));
        self.drop_entries(2);
        self.define(|to| match op {
            BinaryOp::Add => Op::AddRegisters { to, left, right },
            BinaryOp::Sub => Op::SubRegisters { to, left, right },
            BinaryOp::Mul => Op::MulRegisters { to, left, right },
            BinaryOp::Div => Op::DivRegisters { to, left, right },
            _ => Op::Compute { op, to, left, right },
        });
    }

    /// Jumps if comparing the two topmost values gives `when`.
    fn compare_and_jump(&mut self, op: BinaryOp, when: bool, target: u32) {
        let constant = self.constant_operand();
        let left = self.operand(1);
        let compare = match constant {
            Some(constant) => compare_with_constant(op, when, left, constant),
            None => compare(op, when, left, self.operand(0)),
        };
        self.drop_entries(2);
        self.jump(compare, target, 0);
        // Belongs to the comparison, which does not run it.
        self.emit(Op::Jump(target));
    }

    /// Pops a condition and jumps if it is `when`.
    fn jump_if(&mut self, when: bool, target: u32) {
        let top = self.stack.len() - 1;
        if let Some(at) = self.definition
            && at + 1 == self.ops.len()
            && self.stack[top] == Entry::Home
            && self.ops[at].result_mut().copied() == Some(self.home(top))
        {
            // Stays where it is, as errors tell where a property was read.
            if let Op::GetNamed { object, site, .. } = self.ops[at]
                && self.stack.iter().all(|entry| *entry == Entry::Home)
            {
                self.ops[at] = Op::JumpIfNamed { when, object, site };
                self.pop();
                self.record(target as usize, top);
                self.definition = None;
                self.emit(Op::Jump(target));
                return;
            }
            let compare = match self.ops[at] {
                Op::Compute { op, left, right, .. } if op.is_comparison() => {
                    Some(compare(op, when, left, right))
                }
                Op::ComputeConstant { op, left, constant, .. } if op.is_comparison() => {
                    Some(compare_with_constant(op, when, left, constant))
                }
                _ => None,
            };
            if let Some(compare) = compare {
                self.ops.pop();
                self.pop();
                self.jump(compare, target, 0);
                self.emit(Op::Jump(target));
                return;
            }
        }
        let condition = self.operand(0);
        self.pop();
        let op =
            if when { Op::JumpIfTruthy { condition, target } } else { Op::JumpIfFalsy { condition, target } };
        self.jump(op, target, 0);
    }

    /// Whether the next instruction does nothing but drop the result of this one.
    fn is_dropped(&self) -> bool {
        matches!(self.old.get(self.at + 1), Some(Op::Pop)) && !self.is_target[self.at + 1]
    }

    /// An assignment has the assigned value as its result, on top of what is
    /// `below` it. Says whether to skip the next instruction, which drops it.
    fn assigned(&mut self, below: usize) -> usize {
        let top = self.stack.len() - 1;
        let value = self.stack[top];
        self.drop_entries(below + 1);
        self.definition = None;
        if self.is_dropped() {
            return 1;
        }
        let from = self.home(top);
        match value {
            Entry::Home => self.define(|to| Op::Move { to, from }),
            Entry::Register(register) if register >= self.home(self.stack.len()) => {
                self.define(|to| Op::Move { to, from: register });
            }
            value => self.push(value),
        }
        0
    }

    /// Exchanges the values of two places.
    fn swap(&mut self, a: usize, b: usize) {
        let height = self.stack.len();
        let (a, b) = (height - 1 - a, height - 1 - b);
        let is_free = |entry| match entry {
            Entry::Home => false,
            Entry::Register(register) => usize::from(register) < FIRST_LOCAL + self.local_count,
            Entry::Constant(_) => true,
        };
        if is_free(self.stack[a]) && is_free(self.stack[b]) {
            self.stack.swap(a, b);
            return;
        }
        // Copies of what is moved have to be made first.
        (a.min(b)..height).for_each(|place| self.bring_home(place));
        self.emit_on_registers(Op::Exchange { a: self.home(a), b: self.home(b) });
        self.definition = None;
    }

    /// Lowers one instruction. Returns whether the next one can come after it,
    /// and how many of the next ones it has taken care of.
    fn instruction(&mut self, op: Op) -> (bool, usize) {
        let height = self.stack.len();
        match op {
            Op::Const(index) => self.push(Entry::Constant(index)),
            Op::Int(value) => {
                let entry = self.constant(value.into());
                self.push(entry);
            }
            Op::Undefined | Op::Null | Op::True | Op::False | Op::Empty => {
                let entry = self.constant(match op {
                    Op::Null => Value::Null,
                    Op::True => Value::TRUE,
                    Op::False => Value::FALSE,
                    Op::Empty => Value::Empty,
                    _ => Value::Undefined,
                });
                self.push(entry);
            }
            Op::LoadLocal(slot) => self.push(Entry::Register(Self::local(slot))),
            Op::LoadThis => self.push(Entry::Register(THIS)),
            Op::LoadCallee => self.push(Entry::Register(CALLEE)),
            Op::Pop => {
                self.pop();
            }
            Op::Dup => self.copy(0),
            Op::Dup2 => {
                self.copy(1);
                self.copy(1);
            }
            Op::Swap => self.swap(0, 1),
            Op::Rot3 => {
                self.swap(0, 1);
                self.swap(1, 2);
            }
            Op::Rot4 => {
                self.swap(0, 1);
                self.swap(1, 2);
                self.swap(2, 3);
            }
            Op::Nip => {
                self.assigned_nip();
            }
            Op::StoreLocal(slot) => self.store_local(slot),
            Op::IncrementLocal(slot) => {
                let local = Self::local(slot);
                self.local_changes(local);
                self.emit_on_registers(Op::IncrementRegister { to: local, from: local });
                self.definition = None;
            }

            Op::LoadEnv { depth, slot } if depth <= 0xFF => {
                self.define(|to| Op::LoadVariable { depth: depth as u8, to, slot });
            }
            Op::LoadReference { depth, slot } if depth <= 0xFF => {
                self.define(|to| Op::LoadImport { depth: depth as u8, to, slot });
            }
            Op::StoreEnv { depth, slot } if depth <= 0xFF => {
                let from = self.operand(0);
                self.pop();
                self.emit_on_registers(Op::StoreVariable { depth: depth as u8, from, slot });
            }
            Op::CheckInitialized(name) => {
                let value = self.operand(0);
                self.emit_on_registers(Op::CheckVariable { value, name });
            }
            Op::CheckThis => {
                let value = self.operand(0);
                self.emit_on_registers(Op::CheckThisIn(value));
            }
            Op::CheckCoercible => {
                let value = self.operand(0);
                self.emit_on_registers(Op::CheckCoercibleIn(value));
            }
            Op::PushEnv(_) | Op::PopEnv | Op::CopyEnv => {
                self.emit_on_registers(op);
            }
            Op::LoadGlobal(site) => self.define(|to| Op::LoadGlobalTo { to, site }),
            Op::StoreGlobal(site) => {
                let from = self.operand(0);
                self.pop();
                self.emit_on_registers(Op::StoreGlobalFrom { from, site });
            }

            Op::GetProperty(site) if let Ok(site) = u16::try_from(site) => {
                self.unary(|to, object| Op::GetNamed { to, object, site });
            }
            Op::GetMethod(site) if let Ok(site) = u16::try_from(site) => {
                let object = self.operand(0);
                self.pop();
                self.define(|to| Op::GetNamedMethod { to, object, site });
                self.push(Entry::Home);
                self.definition = None;
            }
            Op::SetProperty(site) if let Ok(site) = u16::try_from(site) => {
                let (object, value) = (self.operand(1), self.operand(0));
                self.emit_on_registers(Op::SetNamed { object, value, site });
                return (true, self.assigned(1));
            }
            Op::GetIndex => {
                if let Some(Entry::Constant(index)) = self.stack.last()
                    && let Some(n) = self.constants[*index as usize].as_number()
                    && is_small(n)
                    && let Ok(index) = u16::try_from(n as i32)
                {
                    let object = self.operand(1);
                    self.drop_entries(2);
                    self.define(|to| Op::GetPosition { to, object, index });
                } else {
                    let (object, key) = (self.operand(1), self.operand(0));
                    self.drop_entries(2);
                    self.define(|to| Op::GetElement { to, object, key });
                }
            }
            Op::ArgumentsLength(local) => {
                let made = local as u16;
                self.define(|to| Op::LoadArgumentsLength { to, made });
            }
            Op::GetArgument(local) => {
                let (made, key) = (local as u16, self.operand(0));
                self.drop_entries(1);
                self.define(|to| Op::LoadArgument { to, key, made });
            }
            Op::GetIndexMethod => {
                let (object, key) = (self.operand(1), self.operand(0));
                self.drop_entries(2);
                self.define(|to| Op::GetElementMethod { to, object, key });
                self.push(Entry::Home);
                self.definition = None;
            }
            Op::SetIndex => {
                let (object, key, value) = (self.operand(2), self.operand(1), self.operand(0));
                self.emit_on_registers(Op::SetElement { object, key, value });
                return (true, self.assigned(2));
            }
            Op::GetPrivate => {
                let (object, name) = (self.operand(1), self.operand(0));
                self.drop_entries(2);
                self.define(|to| Op::GetPrivateTo { to, object, name });
            }
            Op::SetPrivate => {
                let (object, name, value) = (self.operand(2), self.operand(1), self.operand(0));
                self.emit_on_registers(Op::SetPrivateTo { object, name, value });
                return (true, self.assigned(2));
            }

            Op::NewObject(count) => self.define(|to| Op::NewObjectTo { to, count }),
            Op::NewObjectOf { count, literal } => {
                let first = height - usize::from(count);
                (first..height).for_each(|place| self.bring_home(place));
                self.drop_entries(usize::from(count));
                let first = self.home(first);
                self.define(|to| Op::NewObjectFrom { to, first, literal });
            }
            Op::JoinStrings(count) => {
                let first = height - count as usize;
                (first..height).for_each(|place| self.bring_home(place));
                self.drop_entries(count as usize);
                let (first, count) = (self.home(first), count as u16);
                self.define(|to| Op::JoinRegisters { to, first, count });
            }
            Op::NewArray(count) => self.define(|to| Op::NewArrayTo { to, count }),
            Op::DefineField(site) if let Ok(site) = u16::try_from(site) => {
                let (object, value) = (self.operand(1), self.operand(0));
                self.pop();
                self.emit_on_registers(Op::DefineNamed { object, value, site });
            }
            Op::ArrayPush => {
                let (array, value) = (self.operand(1), self.operand(0));
                self.pop();
                self.emit_on_registers(Op::Append { array, value });
            }
            Op::Closure(index) => self.define(|to| Op::NewFunction { to, index }),

            Op::Call(count) | Op::TailCall(count) | Op::New(count) => {
                let callee = height - count as usize - 2;
                // The call itself can see to a `this` that is undefined.
                let is_function = matches!(op, Op::Call(_))
                    && matches!(self.stack[callee + 1], Entry::Constant(index)
                        if self.constants[index as usize].is_undefined());
                if is_function {
                    self.stack[callee + 1] = Entry::Home;
                }
                (callee..height).for_each(|place| self.bring_home(place));
                self.drop_entries(count as usize + 2);
                let (callee, count) = (self.home(callee), count as u16);
                self.define(|_| match op {
                    Op::Call(_) if is_function => Op::CallFunctionAt { callee, count },
                    Op::Call(_) => Op::CallAt { callee, count },
                    Op::TailCall(_) => Op::TailCallAt { callee, count },
                    _ => Op::NewAt { callee, count },
                });
                // Its result is always where the function was.
                self.definition = None;
            }

            Op::Not => self.unary(|to, from| Op::NotRegister { to, from }),
            Op::Negate => self.unary(|to, from| Op::NegateRegister { to, from }),
            Op::BitNot => self.unary(|to, from| Op::BitNotRegister { to, from }),
            Op::Typeof => self.unary(|to, from| Op::TypeofRegister { to, from }),
            Op::ToNumber => self.unary(|to, from| Op::ToNumberRegister { to, from }),
            Op::ToNumeric => self.unary(|to, from| Op::ToNumericRegister { to, from }),
            Op::ToString => self.unary(|to, from| Op::ToStringRegister { to, from }),
            Op::Increment => self.unary(|to, from| Op::IncrementRegister { to, from }),
            Op::Decrement => self.unary(|to, from| Op::DecrementRegister { to, from }),
            Op::Add => self.binary(BinaryOp::Add),
            Op::Sub => self.binary(BinaryOp::Sub),
            Op::Mul => self.binary(BinaryOp::Mul),
            Op::Div => self.binary(BinaryOp::Div),
            Op::Lt => self.binary(BinaryOp::Lt),
            Op::StrictEq => self.binary(BinaryOp::StrictEq),
            Op::Binary(op) => self.binary(op),

            Op::Switch { value, table } => {
                self.bring_all_home();
                self.emit_on_registers(Op::Switch { value: Self::local(value.into()), table });
                let switches = self.switches;
                for target in &switches[table as usize].targets {
                    self.record(*target as usize, height);
                }
                self.definition = None;
            }
            Op::Jump(target) | Op::Loop(target) => {
                self.jump(op, target, 0);
                return (false, 0);
            }
            Op::JumpIfFalse(target) => self.jump_if(false, target),
            Op::JumpIfTrue(target) => self.jump_if(true, target),
            Op::JumpUnless { op, target } => self.compare_and_jump(op, false, target),
            Op::JumpIfFalseKeep(target)
            | Op::JumpIfTrueKeep(target)
            | Op::JumpUnlessNullishKeep(target)
            | Op::JumpUnlessUndefinedKeep(target) => {
                let condition = self.home(height - 1);
                let op = match op {
                    Op::JumpIfFalseKeep(_) => Op::JumpIfFalsy { condition, target },
                    Op::JumpIfTrueKeep(_) => Op::JumpIfTruthy { condition, target },
                    Op::JumpUnlessNullishKeep(_) => Op::JumpUnlessNullish { value: condition, target },
                    _ => Op::JumpUnlessUndefined { value: condition, target },
                };
                self.jump(op, target, 0);
                self.pop();
            }
            Op::JumpIfNullishPop(target) => {
                let value = self.operand(0);
                self.jump(Op::JumpIfNullish { value, target }, target, 1);
            }
            Op::JumpIfCalleeNullish(target) => {
                let value = self.operand(1);
                self.jump(Op::JumpIfNullish { value, target }, target, 2);
            }
            Op::JumpIfEmptyPop(target) => {
                let value = self.operand(0);
                self.jump(Op::JumpIfEmpty { value, target }, target, 1);
            }
            Op::IteratorStep { slot, target } => {
                self.jump(Op::Step { slot, to: self.home(height) }, target, 0);
                self.emit(Op::Jump(target));
                self.push(Entry::Home);
            }
            Op::Return => {
                if let Some(Entry::Constant(index)) = self.stack.last() {
                    let index = *index;
                    self.emit_on_registers(Op::ReturnConstant(index));
                } else {
                    let value = self.operand(0);
                    self.emit_on_registers(Op::ReturnRegister(value));
                }
                return (false, 0);
            }
            _ => return (self.on_stack(op), 0),
        }
        (true, 0)
    }

    /// Pushes the value that is `below` the topmost one again.
    fn copy(&mut self, below: usize) {
        let place = self.stack.len() - 1 - below;
        let entry = match self.stack[place] {
            Entry::Home => Entry::Register(self.home(place)),
            entry => entry,
        };
        self.push(entry);
    }

    /// Drops the value below the topmost one.
    fn assigned_nip(&mut self) {
        let top = self.stack.len() - 1;
        let value = self.stack[top];
        self.drop_entries(2);
        let place = top - 1;
        match value {
            Entry::Home => {
                let from = self.home(top);
                self.define(|to| Op::Move { to, from });
            }
            Entry::Register(register) if register == self.home(place) => self.push(Entry::Home),
            value => self.push(value),
        }
        self.definition = None;
    }

    /// Emits an instruction as it is, to run on the real stack.
    fn on_stack(&mut self, op: Op) -> bool {
        self.bring_all_home();
        if self.cut != Some(self.stack.len()) {
            self.emit(Op::Stack((self.local_count + self.stack.len()) as u32));
        }
        self.emit(op);
        self.definition = None;
        let height = self.stack.len() as i32;
        let mut leaves = false;
        let falls = match effect(op) {
            Effect::Ends => {
                self.cut = None;
                return false;
            }
            Effect::Falls(change) => change,
            Effect::Leaves(change) => {
                leaves = true;
                change
            }
            Effect::Jumps { falls, jumps, target } => {
                self.record(target as usize, (height + jumps) as usize);
                falls
            }
        };
        self.stack.resize((height + falls) as usize, Entry::Home);
        self.cut = (!leaves).then_some(self.stack.len());
        self.max_height = self.max_height.max(self.stack.len());
        true
    }
}

/// The instruction that jumps if comparing two registers gives `when`.
fn compare(op: BinaryOp, when: bool, left: u16, right: u16) -> Op {
    match op {
        BinaryOp::StrictEq => Op::JumpIfSame { when, left, right },
        BinaryOp::StrictNe => Op::JumpIfSame { when: !when, left, right },
        BinaryOp::Lt => Op::JumpIfLess { when, left, right },
        _ => Op::JumpIfCompared { op, when, left, right },
    }
}

fn compare_with_constant(op: BinaryOp, when: bool, left: u16, constant: u16) -> Op {
    match op {
        BinaryOp::StrictEq => Op::JumpIfSameConstant { when, left, constant },
        BinaryOp::StrictNe => Op::JumpIfSameConstant { when: !when, left, constant },
        _ => Op::JumpIfConstant { op, when, left, constant },
    }
}

/// Whether a number fits an instruction as an integer.
fn is_small(n: f64) -> bool {
    f64::from(n as i32) == n && !(n == 0.0 && n.is_sign_negative())
}

/// What the instructions do that are not lowered to others.
fn effect(op: Op) -> Effect {
    use Effect::{Ends, Falls, Jumps, Leaves};
    match op {
        Op::Throw
        | Op::ThrowConstant(_)
        | Op::ThrowError(_)
        | Op::IteratorCloseThrow(_)
        | Op::ReturnDerived => Ends,

        Op::CallSpread | Op::SuperCall | Op::ApplyArguments(_) | Op::CallEvalSpread(_) => Leaves(-2),
        Op::NewSpread => Leaves(-1),
        Op::CallSpreadLast(before) => Leaves(-(before as i32 + 2)),
        Op::NewSpreadLast(before) => Leaves(-(before as i32 + 1)),
        Op::DefaultSuperCall | Op::Yield | Op::YieldResult => Leaves(1),
        Op::CallEval { count, .. } => Leaves(-(i32::from(count) + 1)),
        Op::InitialYield | Op::Await => Leaves(0),

        Op::LoadFieldInit(target) => Jumps { falls: 1, jumps: -1, target },
        Op::JumpIfBaseEmpty(target) => Jumps { falls: 0, jumps: -1, target },
        Op::PushTry(target) => Jumps { falls: 0, jumps: 1, target },
        Op::IteratorResult { target, .. } => Jumps { falls: 0, jumps: -1, target },
        Op::ForInStep { target, .. } => Jumps { falls: 1, jumps: 0, target },
        Op::AfterYield(target) => Jumps { falls: -1, jumps: -1, target },
        Op::DelegateDone(target) => Jumps { falls: 0, jumps: 0, target },

        Op::ClassDefaults => Falls(2),
        Op::LoadEnv { .. }
        | Op::LoadReference { .. }
        | Op::ResolveDynamic(_)
        | Op::LoadDynamicCallee(_)
        | Op::DeleteGlobal(_)
        | Op::LoadGlobalOrUndefined(_)
        | Op::LoadNewTarget
        | Op::LoadGlobalThis
        | Op::GetMethod(_)
        | Op::NewPrivateName(_)
        | Op::ClassHeritage
        | Op::IteratorValue(_)
        | Op::IteratorRest(_)
        | Op::IteratorNext(_)
        | Op::IteratorReturn(_)
        | Op::DelegateCall(_)
        | Op::CreateArguments
        | Op::CreateRest(_)
        | Op::TemplateObject(_)
        | Op::RegExp(_)
        | Op::ImportMeta
        | Op::NewDisposableStack
        | Op::DisposeStep(_) => Falls(1),
        Op::DeclareGlobalVar(_)
        | Op::DeclareEvalVar { .. }
        | Op::LoadDynamic(_)
        | Op::DeleteDynamic(_)
        | Op::GetProperty(_)
        | Op::PrepareIndex
        | Op::SuperBase
        | Op::DecoratedElement(_)
        | Op::ArrayHole
        | Op::ToPropertyKey
        | Op::NameFromKey { .. }
        | Op::CreateClass(_)
        | Op::SetHome
        | Op::SuperConstructor
        | Op::PopTry
        | Op::EndFinally(_)
        | Op::IteratorClose(_)
        | Op::CheckObject
        | Op::ToObject
        | Op::IteratorResultValue => Falls(0),
        Op::StoreEnv { .. }
        | Op::DeclareGlobalFunction(_)
        | Op::InitGlobalLexical(_)
        | Op::SetProperty(_)
        | Op::DeleteIndex
        | Op::HasPrivate
        | Op::DefineField(_)
        | Op::AccessorPair
        | Op::DecorateElements
        | Op::DecorateClass
        | Op::InitializeElement(_)
        | Op::RunInitializers(_)
        | Op::SetPrototype
        | Op::CopyProperties
        | Op::ArraySpread
        | Op::SetInstanceInit
        | Op::CheckSuperOnce
        | Op::GetIterator(_)
        | Op::GetAsyncIterator(_)
        | Op::GetForIn(_)
        | Op::ImportCall(_)
        | Op::AddDisposable { .. }
        | Op::DisposeError(_) => Falls(-1),
        Op::StoreDynamic(_)
        | Op::GetSuper
        | Op::DefinePrivate
        | Op::DefinePrivateMethod(_)
        | Op::DefineIndex
        | Op::DefineMethod { .. }
        | Op::DefineAccessorField
        | Op::InstallPrivate(_) => Falls(-2),
        Op::SetSuper => Falls(-3),
        Op::ObjectRest(count) => Falls(-(count as i32)),
        Op::NewDecorations(count) => Falls(1 - 2 * count as i32),
        Op::AddClassElement { count, .. } => Falls(-(2 * i32::from(count) + 3)),
        _ => unreachable!("{op:?} works on registers"),
    }
}
