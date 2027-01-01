//! The bytecode loop.

use std::cell::Cell;

use super::sites::SharedSites;
use super::*;
use crate::compiler::{Cache, Literal, Op, RESUME_NEXT, RESUME_THROW, Site, Switch};
use crate::heap::{ArrayIterator, Atom, Elements, Host, IterationKind, Object, PropertyKey, Slots};
use crate::numeric::to_int32;
use crate::syntax::ast::{BinaryOp, MethodKind};
use crate::value::unpack;

/// What happened to an exception.
enum Unwound {
    /// A handler of the now topmost frame has it.
    Caught,
    /// It ended an async function, which gives its caller this value instead.
    Value(Value),
}

/// How to go on after an instruction on the real stack.
pub(super) enum Flow {
    Next,
    Jump(u32),
    /// Calls the function below `count` arguments on the stack.
    Call {
        count: usize,
        new_target: Packed,
    },
    TailCall(usize),
    /// Looks at the topmost frame again.
    Resume,
    /// Gives the result of a finished or suspended frame to whoever called it.
    Deliver(Value),
    Stop,
}

#[inline(always)]
fn compare_numbers(op: BinaryOp, a: f64, b: f64) -> bool {
    match op {
        BinaryOp::Lt => a < b,
        BinaryOp::Le => a <= b,
        BinaryOp::Gt => a > b,
        BinaryOp::Ge => a >= b,
        BinaryOp::Eq | BinaryOp::StrictEq => a == b,
        _ => a != b,
    }
}

#[inline(always)]
fn compute_numbers(op: BinaryOp, a: f64, b: f64) -> Packed {
    match op {
        BinaryOp::BitAnd => Packed::number(f64::from(to_int32(a) & to_int32(b))),
        BinaryOp::BitOr => Packed::number(f64::from(to_int32(a) | to_int32(b))),
        op if op.is_comparison() => Packed::bool(compare_numbers(op, a, b)),
        op => compute_rarely(op, a, b),
    }
}

#[inline(never)]
fn compute_rarely(op: BinaryOp, a: f64, b: f64) -> Packed {
    Packed::number(super::operator::number_op(op, a, b))
}

impl Vm {
    #[inline(always)]
    pub(super) fn push(&mut self, value: Value) {
        self.stack.push(value.into());
    }

    #[inline(always)]
    pub(super) fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or_default().get()
    }

    #[inline(always)]
    pub(super) fn peek(&self) -> Value {
        self.stack.last().copied().unwrap_or_default().get()
    }

    #[inline(always)]
    pub(super) fn peek_at(&self, below: usize) -> Value {
        self.stack[self.stack.len() - 1 - below].get()
    }

    /// A value at a position that the running code knows.
    #[inline(always)]
    pub(super) fn at(&self, index: usize) -> Value {
        self.stack[index].get()
    }

    /// Pops an exception's way through the frames above `depth`.
    fn unwind(&mut self, mut error: Error, depth: usize) -> JsResult<Unwound> {
        loop {
            if self.frames.len() <= depth {
                return Err(error);
            }
            let Some(frame) = self.frames.last_mut() else { return Err(error) };
            if let Error::Exception(value) = error {
                if let Some(handler) = frame.handlers.pop() {
                    frame.pc = handler.target as usize;
                    frame.environment = handler.environment;
                    let height = frame.registers + 2 + handler.height as usize;
                    // What an `await` waited for may be gone already.
                    self.stack.resize(height, Packed::UNDEFINED);
                    self.push(value);
                    self.last_thrown = None;
                    return Ok(Unwound::Caught);
                }
                self.heap.recent.push(value.into());
            }
            let coroutine = frame.coroutine;
            // What counts is where it was thrown, not who passes it on.
            if let Error::Exception(value) = error
                && self.last_thrown.replace(value) != Some(value)
            {
                self.was_muted = frame.code.source.is_muted();
                self.thrown_at = Some((Rc::clone(&frame.code), frame.pc.saturating_sub(1)));
            }
            self.stack.truncate(frame.registers);
            self.realm = frame.caller_realm as u32;
            self.frames.leave();
            if let Some(coroutine) = coroutine {
                match self.finish_coroutine(coroutine, Err(error)) {
                    Ok(value) => return Ok(Unwound::Value(value)),
                    Err(next) => error = next,
                }
            }
        }
    }

    /// Runs the topmost frame until the number of frames is back at `depth`.
    /// With `pending`, it starts by throwing that.
    pub(crate) fn run(&mut self, depth: usize, mut pending: Option<Error>) -> JsResult<Packed> {
        let recent = self.heap.recent.len();
        if depth == 0 {
            (self.was_muted, self.last_thrown, self.thrown_at) = (false, None, None);
        }
        'frame: loop {
            if let Some(error) = pending.take() {
                match self.unwind(error, depth)? {
                    Unwound::Caught => {}
                    Unwound::Value(value) => {
                        if self.frames.len() <= depth {
                            return Ok(value.into());
                        }
                        self.push(value);
                    }
                }
            }
            let Some(frame) = self.frames.last() else { return Ok(Packed::UNDEFINED) };
            let code = Rc::clone(&frame.code);
            let mut pc = frame.pc;
            // Registers count from the function on, before `this` and the locals.
            let registers = frame.registers;
            let base = registers + 2;
            let mut environment = frame.environment;

            macro_rules! frame {
                () => {
                    match self.frames.last_mut() {
                        Some(frame) => frame,
                        None => return Ok(Packed::UNDEFINED),
                    }
                };
            }
            // Evaluates something that can throw or look at the running code.
            macro_rules! check {
                ($e:expr) => {{
                    frame!().pc = pc;
                    match $e {
                        Ok(value) => value,
                        Err(error) => {
                            pending = Some(error);
                            continue 'frame;
                        }
                    }
                }};
            }
            // Gives the result of a finished or suspended frame to whoever called it.
            macro_rules! deliver {
                ($value:expr) => {{
                    let value: Packed = $value.into();
                    if self.frames.len() <= depth {
                        return Ok(value);
                    }
                    self.stack.push(value);
                    continue 'frame;
                }};
            }
            macro_rules! safe_point {
                () => {{
                    self.heap.recent.truncate(recent);
                    if self.should_collect() {
                        check!(self.safe_point());
                    }
                    self.ticks -= 1;
                    if self.ticks == 0 {
                        check!(self.check_interrupt());
                    }
                }};
            }
            macro_rules! begin_call {
                ($count:expr, $new_target:expr) => {{
                    match check!(self.begin_call($count, $new_target)) {
                        Some(value) => self.stack.push(value),
                        None => continue 'frame,
                    }
                }};
            }
            // Calls something in place of the running function.
            macro_rules! tail_call {
                ($count:expr) => {{
                    let count = $count;
                    if self.leave_for_tail_call(count) {
                        // The frame on top is that of the caller now.
                        match self.begin_call(count, Packed::UNDEFINED) {
                            Ok(Some(value)) => deliver!(value),
                            Ok(None) => {}
                            Err(error) => pending = Some(error),
                        }
                        continue 'frame;
                    }
                }};
            }

            let ops = code.ops.as_slice();
            let end = base + code.frame_size as usize;
            // After a call there mostly is enough already.
            if self.stack.len() < end {
                self.stack.resize(end, Packed::UNDEFINED);
            } else {
                self.stack.truncate(end);
            }
            macro_rules! get {
                ($register:expr) => {
                    self.stack[registers + usize::from($register)]
                };
            }
            macro_rules! set {
                ($register:expr, $value:expr) => {{
                    let value: Packed = $value;
                    self.stack[registers + usize::from($register)] = value;
                }};
            }
            macro_rules! constant {
                ($index:expr) => {
                    code.constants[usize::from($index)]
                };
            }
            // Ends the frame after the arguments, and gives it back its size after the call.
            macro_rules! call_at {
                ($count:expr, $new_target:expr) => {{
                    match check!(self.begin_call($count, $new_target)) {
                        Some(value) => {
                            self.stack.push(value);
                            self.stack.resize(end, Packed::UNDEFINED);
                        }
                        None => continue 'frame,
                    }
                }};
            }
            // Calls the function in a register. Most are closures, which only need a frame.
            macro_rules! call_register {
                ($callee:expr, $count:expr) => {{
                    let first = base + usize::from($callee);
                    let count = usize::from($count);
                    self.stack.truncate(first + count);
                    safe_point!();
                    if let Some(function) = self.stack[first - 2].as_object() {
                        frame!().pc = pc;
                        if self.enter_directly(function, first) {
                            continue 'frame;
                        }
                    }
                    call_at!(count, Packed::UNDEFINED);
                }};
            }
            // Ends the running function with a result.
            macro_rules! leave {
                ($value:expr) => {{
                    let mut value: Packed = $value;
                    let frame = frame!();
                    let (coroutine, caller_realm) = (frame.coroutine, frame.caller_realm);
                    if frame.is_construct() {
                        if value.as_object().is_none() {
                            value = self.stack[base - 1];
                        }
                        // The next instance will need as much room.
                        if let Some(instance) = value.as_object() {
                            code.instance_slots.set(self.heap[instance].slots.len().min(256) as u32);
                        }
                    }
                    self.realm = caller_realm as u32;
                    self.frames.leave();
                    if let Some(coroutine) = coroutine {
                        self.stack.truncate(base - 2);
                        let value = value.get();
                        self.heap.recent.push(value.into());
                        match self.finish_coroutine(coroutine, Ok(value)) {
                            Ok(value) => deliver!(value),
                            Err(error) => {
                                pending = Some(error);
                                continue 'frame;
                            }
                        }
                    }
                    if self.frames.len() <= depth {
                        self.stack.truncate(base - 2);
                        return Ok(value);
                    }
                    // What is behind it are places for operands of the caller,
                    // which writes them before it reads them.
                    self.stack[base - 2] = value;
                    continue 'frame;
                }};
            }
            macro_rules! numbers {
                ($to:expr, $left:expr, $right:expr, $op:tt, $slow:expr) => {{
                    let (left, right): (Packed, Packed) = ($left, $right);
                    let result = match (left.as_number(), right.as_number()) {
                        (Some(a), Some(b)) => Packed::number(a $op b),
                        _ => check!($slow(self, left.get(), right.get())).into(),
                    };
                    set!($to, result);
                }};
            }
            macro_rules! compute {
                ($op:expr, $to:expr, $left:expr, $right:expr) => {{
                    let (left, right): (Packed, Packed) = ($left, $right);
                    let result = match (left.as_number(), right.as_number()) {
                        (Some(a), Some(b)) if !matches!($op, BinaryOp::In | BinaryOp::InstanceOf) => {
                            compute_numbers($op, a, b)
                        }
                        _ => match self.compare_directly($op, left, right) {
                            Some(result) => Packed::bool(result),
                            None => check!(self.binary($op, left.get(), right.get())).into(),
                        },
                    };
                    set!($to, result);
                }};
            }
            macro_rules! jump_if {
                ($op:expr, $when:expr, $left:expr, $right:expr) => {{
                    let (left, right): (Packed, Packed) = ($left, $right);
                    let holds = match (left.as_number(), right.as_number()) {
                        (Some(a), Some(b)) => compare_numbers($op, a, b),
                        _ => match $op {
                            BinaryOp::StrictEq => self.packed_equal(left, right),
                            BinaryOp::StrictNe => !self.packed_equal(left, right),
                            op => match self.compare_directly(op, left, right) {
                                Some(holds) => holds,
                                None => check!(self.binary(op, left.get(), right.get())) == Value::TRUE,
                            },
                        },
                    };
                    take_jump!(holds == $when);
                }};
            }
            // The next instruction is a jump, which is only there to say where to.
            macro_rules! take_jump {
                ($jumps:expr) => {
                    if $jumps && let Some(Op::Jump(target)) = ops.get(pc) {
                        pc = *target as usize;
                    } else {
                        pc += 1;
                    }
                };
            }
            macro_rules! jump_when {
                ($condition:expr, $target:expr) => {
                    if $condition {
                        pc = $target as usize;
                    }
                };
            }

            loop {
                // Each instruction reads its own operands. With all of them at hand
                // here, the compiler has no registers left for anything else.
                let op = &ops[pc];
                pc += 1;
                match *op {
                    Op::Move { to, from } => set!(to, get!(from)),
                    Op::MoveTwo { to, first, second } => {
                        set!(to, get!(first));
                        set!(to + 1, get!(second));
                    }
                    Op::Exchange { a, b } => {
                        self.stack.swap(registers + usize::from(a), registers + usize::from(b));
                    }
                    Op::LoadInt { to, value } => set!(to, Packed::number(f64::from(value))),
                    Op::LoadConstant { to, index } => set!(to, code.constants[index as usize]),

                    // Variables.
                    Op::LoadVariable { depth, to, slot } => {
                        let id = self.environment_at(environment, depth.into());
                        set!(to, self.heap.environments[id].slots[slot as usize]);
                    }
                    Op::StoreVariable { depth, from, slot } => {
                        let value = get!(from);
                        let id = self.environment_at(environment, depth.into());
                        self.heap.environments[id].slots[slot as usize] = value;
                    }
                    Op::LoadImport { depth, to, slot } => {
                        let id = self.environment_at(environment, depth.into());
                        let value = self.heap.environments[id].slots[slot as usize].get();
                        set!(to, self.dereference(value).into());
                    }
                    Op::CheckVariable { value, name } => {
                        if get!(value).is_empty() {
                            check!(self.throw_uninitialized(code.names[name as usize]));
                        }
                    }
                    Op::CheckThisIn(value) => {
                        if get!(value).is_empty() {
                            check!(self.throw_no_this::<()>());
                        }
                    }
                    Op::CheckCoercibleIn(value) => {
                        if get!(value).is_nullish() {
                            check!(self.throw_not_coercible(get!(value).get()));
                        }
                    }
                    Op::PushEnv(template) => {
                        let slots = code.environments[template as usize].as_slice().into();
                        let id = self.heap.new_environment(environment, slots);
                        environment = Some(id);
                        frame!().environment = environment;
                    }
                    Op::PopEnv => {
                        environment = environment.and_then(|e| self.heap.environments[e].parent);
                        frame!().environment = environment;
                    }
                    Op::CopyEnv => {
                        if let Some(id) = environment {
                            let current = &self.heap.environments[id];
                            let (parent, slots) = (current.parent, current.slots.clone());
                            environment = Some(self.heap.new_environment(parent, slots));
                            frame!().environment = environment;
                        }
                    }
                    Op::LoadGlobalTo { to, site } => {
                        let site = &code.sites[site as usize];
                        let value = match self.cached_global(site) {
                            Some(value) => value,
                            None => check!(self.load_defined_global(site)).into(),
                        };
                        set!(to, value);
                    }
                    Op::StoreGlobalFrom { from, site } => {
                        let (key, value) = (code.sites[site as usize].key, get!(from).get());
                        check!(self.store_global(key, value, code.is_strict_at(pc)));
                    }

                    // Properties.
                    Op::GetNamed { to, object, site } => {
                        let site = &code.sites[usize::from(site)];
                        let object = get!(object);
                        let value = match self.cached_get(object, site) {
                            Some(value) => value,
                            None => check!(self.get_at_site(object.get(), site)).into(),
                        };
                        set!(to, value);
                    }
                    Op::GetNamedMethod { to, object, site } => {
                        let site = &code.sites[usize::from(site)];
                        let object = get!(object);
                        let value = match self.cached_get(object, site) {
                            Some(value) => value,
                            None => check!(self.get_at_site(object.get(), site)).into(),
                        };
                        set!(to, value);
                        set!(to + 1, object);
                    }
                    Op::SetNamed { object, value, site } => {
                        let site = &code.sites[usize::from(site)];
                        let (object, value) = (get!(object), get!(value));
                        if !self.cached_set(object, site, value) {
                            let is_strict = code.is_strict_at(pc);
                            check!(self.set_at_site(object.get(), site, value.get(), is_strict));
                        }
                    }
                    Op::GetPosition { to, object, index } => {
                        let object = get!(object);
                        let value = match self.fast_element(object, index.into()) {
                            Some(value) => value,
                            None => check!(self.get_index(object.get(), f64::from(index).into())).into(),
                        };
                        set!(to, value);
                    }
                    Op::GetElement { to, object, key } => {
                        let (object, key) = (get!(object), get!(key));
                        let value = match key.as_index().and_then(|index| self.fast_element(object, index)) {
                            Some(value) => value,
                            None => check!(self.get_index(object.get(), key.get())).into(),
                        };
                        set!(to, value);
                    }
                    Op::LoadArgumentsLength { to, made } => {
                        let made = self.stack[base + usize::from(made)];
                        let value = if made.is_undefined() {
                            Value::from(self.frames.last().map_or(0, |frame| frame.arguments.len()))
                        } else {
                            check!(self.get_value(made.get(), self.names.length))
                        };
                        set!(to, value.into());
                    }
                    Op::LoadArgument { to, key, made } => {
                        let (at, key) = (base + usize::from(made), get!(key));
                        let known = if self.stack[at].is_undefined() { self.own_argument(key) } else { None };
                        let value = match known {
                            Some(value) => value,
                            None => {
                                let object = self.late_arguments(at);
                                check!(self.get_index(object, key.get())).into()
                            }
                        };
                        set!(to, value);
                    }
                    Op::GetElementMethod { to, object, key } => {
                        let (object, key) = (get!(object), get!(key));
                        let value = check!(self.get_index(object.get(), key.get()));
                        set!(to, value.into());
                        set!(to + 1, object);
                    }
                    Op::SetElement { object, key, value } => {
                        let (object, key, value) = (get!(object), get!(key), get!(value));
                        if !self.fast_set_index(object, key, value) {
                            let is_strict = code.is_strict_at(pc);
                            check!(self.set_index(object.get(), key.get(), value.get(), is_strict));
                        }
                    }
                    Op::GetPrivateTo { to, object, name } => {
                        let value = check!(self.get_private(get!(object).get(), get!(name).get()));
                        set!(to, value.into());
                    }
                    Op::SetPrivateTo { object, name, value } => {
                        let (object, name, value) = (get!(object), get!(name), get!(value));
                        check!(self.set_private(object.get(), name.get(), value.get()));
                    }

                    // Literals.
                    Op::NewObjectTo { to, count } => {
                        let prototype = self.intrinsics().object_prototype;
                        let slots = Slots::with_capacity(count.into());
                        let object = self.heap.new_object_with(Some(prototype), Kind::Ordinary, slots);
                        set!(to, Packed::object(object));
                    }
                    Op::NewObjectFrom { to, first, literal } => {
                        let first = registers + usize::from(first);
                        let object = self.object_from(&code.literals[usize::from(literal)], first);
                        set!(to, Packed::object(object));
                    }
                    Op::JoinRegisters { to, first, count } => {
                        let first = registers + usize::from(first);
                        let value = check!(self.join_strings(first, usize::from(count)));
                        set!(to, value);
                    }
                    Op::NewArrayTo { to, count } => {
                        let prototype = self.intrinsics().array_prototype;
                        let array = self.heap.new_array(prototype, 0, count.into());
                        set!(to, Packed::object(array));
                    }
                    Op::DefineNamed { object, value, site } => {
                        let (object, value) = (get!(object), get!(value));
                        self.define_field(object, &code.sites[usize::from(site)], value);
                    }
                    Op::Append { array, value } => {
                        let (array, value) = (get!(array), get!(value));
                        self.push_element(array, value);
                    }
                    Op::NewFunction { to, index } => {
                        let function = Rc::clone(&code.functions[index as usize]);
                        set!(to, Packed::object(self.new_function(function, environment)));
                    }

                    // Calls.
                    Op::CallAt { callee, count } => call_register!(callee, count),
                    Op::CallFunctionAt { callee, count } => {
                        set!(callee + 1, Packed::UNDEFINED);
                        call_register!(callee, count);
                    }
                    Op::NewAt { callee, count } => {
                        let function = get!(callee);
                        let count = usize::from(count);
                        self.stack.truncate(base + usize::from(callee) + count);
                        safe_point!();
                        if !self.is_constructor(function.get()) {
                            let what = self.describe(function.get());
                            check!(self.throw_type::<()>(&format!("{what} is not a constructor")));
                        }
                        call_at!(count, function);
                    }
                    Op::TailCallAt { callee, count } => {
                        let count = usize::from(count);
                        self.stack.truncate(base + usize::from(callee) + count);
                        safe_point!();
                        tail_call!(count);
                        call_at!(count, Packed::UNDEFINED);
                    }
                    Op::ReturnRegister(value) => leave!(get!(value)),
                    Op::ReturnConstant(index) => leave!(code.constants[index as usize]),

                    // Operators.
                    Op::NotRegister { to, from } => {
                        let value = get!(from);
                        set!(to, Packed::bool(!self.is_truthy(value)));
                    }
                    Op::NegateRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(n) => Packed::number(-n),
                            None => check!(self.negate(value.get())).into(),
                        };
                        set!(to, result);
                    }
                    Op::BitNotRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(n) => Packed::number(f64::from(!to_int32(n))),
                            None => check!(self.bit_not(value.get())).into(),
                        };
                        set!(to, result);
                    }
                    Op::TypeofRegister { to, from } => {
                        let name = self.typeof_value(get!(from).get());
                        set!(to, self.heap.key_value(name.into()).into());
                    }
                    Op::ToNumberRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(_) => value,
                            None => Packed::number(check!(self.to_number(value.get()))),
                        };
                        set!(to, result);
                    }
                    Op::ToNumericRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(_) => value,
                            None => match check!(self.to_numeric(value.get())) {
                                super::convert::Numeric::Number(n) => Packed::number(n),
                                super::convert::Numeric::BigInt(b) => Value::BigInt(b).into(),
                            },
                        };
                        set!(to, result);
                    }
                    Op::ToStringRegister { to, from } => {
                        let value = get!(from).get();
                        let result = match value {
                            Value::String(_) => value,
                            value => check!(self.to_string_id(value)).into(),
                        };
                        set!(to, result.into());
                    }
                    Op::IncrementRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(n) => Packed::number(n + 1.0),
                            None => check!(self.step(value.get(), 1)).into(),
                        };
                        set!(to, result);
                    }
                    Op::DecrementRegister { to, from } => {
                        let value = get!(from);
                        let result = match value.as_number() {
                            Some(n) => Packed::number(n - 1.0),
                            None => check!(self.step(value.get(), -1)).into(),
                        };
                        set!(to, result);
                    }
                    Op::AddRegisters { to, left, right } => {
                        numbers!(to, get!(left), get!(right), +, Self::add_values);
                    }
                    Op::AddConstant { to, left, constant } => {
                        numbers!(to, get!(left), constant!(constant), +, Self::add_values);
                    }
                    Op::SubRegisters { to, left, right } => {
                        numbers!(to, get!(left), get!(right), -, Self::subtract_values);
                    }
                    Op::SubConstant { to, left, constant } => {
                        numbers!(to, get!(left), constant!(constant), -, Self::subtract_values);
                    }
                    Op::MulRegisters { to, left, right } => {
                        numbers!(to, get!(left), get!(right), *, Self::multiply_values);
                    }
                    Op::MulConstant { to, left, constant } => {
                        numbers!(to, get!(left), constant!(constant), *, Self::multiply_values);
                    }
                    Op::DivRegisters { to, left, right } => {
                        numbers!(to, get!(left), get!(right), /, Self::divide_values);
                    }
                    Op::DivConstant { to, left, constant } => {
                        numbers!(to, get!(left), constant!(constant), /, Self::divide_values);
                    }
                    Op::Compute { op, to, left, right } => compute!(op, to, get!(left), get!(right)),
                    Op::ComputeConstant { op, to, left, constant } => {
                        compute!(op, to, get!(left), constant!(constant));
                    }

                    // Jumps.
                    Op::Switch { value, table } => {
                        let (value, table) = (get!(value), &code.switches[table as usize]);
                        let target = match value.as_number() {
                            Some(number) => table.find_number(number),
                            None if table.has_strings() => self.find_case(value, table),
                            None => None,
                        };
                        if let Some(target) = target {
                            pc = target as usize;
                        }
                    }
                    Op::Jump(target) => pc = target as usize,
                    Op::Loop(target) => {
                        pc = target as usize;
                        safe_point!();
                    }
                    Op::JumpIfTruthy { condition, target } => {
                        jump_when!(self.is_truthy(get!(condition)), target);
                    }
                    Op::JumpIfFalsy { condition, target } => {
                        jump_when!(!self.is_truthy(get!(condition)), target);
                    }
                    Op::JumpUnlessNullish { value, target } => {
                        jump_when!(!get!(value).is_nullish(), target);
                    }
                    Op::JumpUnlessUndefined { value, target } => {
                        jump_when!(get!(value) != Packed::UNDEFINED, target);
                    }
                    Op::JumpIfNullish { value, target } => jump_when!(get!(value).is_nullish(), target),
                    Op::JumpIfEmpty { value, target } => jump_when!(get!(value).is_empty(), target),
                    Op::JumpIfCompared { op, when, left, right } => {
                        jump_if!(op, when, get!(left), get!(right));
                    }
                    Op::JumpIfConstant { op, when, left, constant } => {
                        jump_if!(op, when, get!(left), constant!(constant));
                    }
                    Op::JumpIfSame { when, left, right } => {
                        take_jump!(self.is_same(get!(left), get!(right)) == when);
                    }
                    Op::JumpIfSameConstant { when, left, constant } => {
                        take_jump!(self.is_same(get!(left), constant!(constant)) == when);
                    }
                    Op::JumpIfLess { when, left, right } => {
                        jump_if!(BinaryOp::Lt, when, get!(left), get!(right));
                    }
                    Op::JumpIfNamed { when, object, site } => {
                        let site = &code.sites[usize::from(site)];
                        let object = get!(object);
                        let value = match self.cached_get(object, site) {
                            Some(value) => value,
                            None => check!(self.get_at_site(object.get(), site)).into(),
                        };
                        take_jump!(self.is_truthy(value) == when);
                    }
                    Op::Step { slot, to } => {
                        let at = base + usize::from(slot);
                        let value = match self.step_array(at) {
                            Some(value) => value,
                            None => check!(self.step_iterator(at)).map_or(Packed::EMPTY, Packed::new),
                        };
                        if !value.is_empty() {
                            set!(to, value);
                        }
                        take_jump!(value.is_empty());
                    }

                    // Everything else works on the real stack.
                    Op::Stack(height) => self.stack.truncate(base + height as usize),
                    Op::Registers => self.stack.resize(end, Packed::UNDEFINED),
                    op => match check!(self.run_on_stack(op, &code, pc, base, environment)) {
                        Flow::Next => {}
                        Flow::Jump(target) => {
                            pc = target as usize;
                            self.stack.resize(end, Packed::UNDEFINED);
                        }
                        Flow::Call { count, new_target } => {
                            safe_point!();
                            begin_call!(count, new_target);
                            continue 'frame;
                        }
                        Flow::TailCall(count) => {
                            safe_point!();
                            tail_call!(count);
                            begin_call!(count, Packed::UNDEFINED);
                            continue 'frame;
                        }
                        Flow::Resume => continue 'frame,
                        Flow::Deliver(value) => deliver!(value),
                        Flow::Stop => return Ok(Packed::UNDEFINED),
                    },
                }
            }
        }
    }

    pub(super) fn await_awaited(&mut self, value: Value) -> JsResult {
        let promise_constructor = self.intrinsics().promise;
        // Resolve first, while a failure can still be thrown into the frame.
        let promise = self.promise_resolve(promise_constructor, value)?;
        self.pop();
        self.await_promise(promise)
    }

    fn add_values(&mut self, left: Value, right: Value) -> JsResult {
        match (left, right) {
            (Value::String(a), Value::String(b)) => self.concat(a, b),
            _ => self.add(left, right),
        }
    }

    fn subtract_values(&mut self, left: Value, right: Value) -> JsResult {
        self.arithmetic(BinaryOp::Sub, left, right)
    }

    fn multiply_values(&mut self, left: Value, right: Value) -> JsResult {
        self.arithmetic(BinaryOp::Mul, left, right)
    }

    fn divide_values(&mut self, left: Value, right: Value) -> JsResult {
        self.arithmetic(BinaryOp::Div, left, right)
    }

    #[inline(always)]
    pub(crate) fn is_truthy(&self, value: Packed) -> bool {
        match value {
            Packed::TRUE => true,
            Packed::FALSE | Packed::UNDEFINED | Packed::NULL => false,
            value => match value.as_object() {
                Some(object) => !self.heap.is_undetectable(object),
                None => self.to_boolean(value.get()),
            },
        }
    }

    /// `===`, which neither NaN nor zeros with different signs decide by their bits.
    #[inline(always)]
    fn is_same(&mut self, left: Packed, right: Packed) -> bool {
        match (left.as_number(), right.as_number()) {
            (Some(a), Some(b)) => a == b,
            _ => self.packed_equal(left, right),
        }
    }

    /// `===` for values that are not both numbers.
    #[inline(always)]
    fn packed_equal(&mut self, left: Packed, right: Packed) -> bool {
        left == right || (left.may_equal_another() && self.strict_equals(left.get(), right.get()))
    }

    fn find_case(&mut self, value: Packed, table: &Switch) -> Option<u32> {
        let Value::String(id) = value.get() else { return None };
        table.find_string(&self.heap.string(id))
    }

    fn load_defined_global(&mut self, site: &Site) -> JsResult {
        if let Some(value) = self.load_global(site)? {
            return Ok(value);
        }
        let name = self.heap[site.key].text.to_string();
        self.throw_reference(&format!("{name} is not defined"))
    }

    #[cold]
    fn throw_not_coercible(&mut self, value: Value) -> JsResult<()> {
        let what = self.describe(value);
        self.throw_type(&format!("Cannot destructure '{what}' as it is {what}."))
    }

    #[inline(always)]
    pub(crate) fn environment_at(&self, environment: Option<EnvironmentId>, depth: u16) -> EnvironmentId {
        let mut id = environment.unwrap_or(EnvironmentId::DANGLING);
        for _ in 0..depth {
            id = self.heap.environments[id].parent.unwrap_or(EnvironmentId::DANGLING);
        }
        id
    }

    #[cold]
    pub(crate) fn throw_uninitialized(&mut self, name: crate::heap::Atom) -> JsResult<()> {
        let name = self.heap[name].text.to_string();
        self.throw_reference(&format!("Cannot access '{name}' before initialization"))
    }

    #[cold]
    pub(super) fn throw_no_this<T>(&mut self) -> JsResult<T> {
        self.throw_reference(
            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
        )
    }

    // Property access with caches.

    /// Where the lookup of a property of `value` starts.
    #[inline(always)]
    fn lookup_start(&self, value: Value) -> Option<ObjectId> {
        match value {
            Value::Object(id) => Some(id),
            Value::Undefined | Value::Null | Value::Empty => None,
            _ => Some(self.prototype_of_primitive(value)),
        }
    }

    #[inline(always)]
    pub(crate) fn cached_get(&self, value: Packed, site: &Site) -> Option<Packed> {
        let start = match value.as_object() {
            Some(id) => id,
            None => match value.get() {
                Value::String(string) if site.key == self.names.length => {
                    return Some(Packed::number(self.heap.string_len(string) as f64));
                }
                value => self.lookup_start(value)?,
            },
        };
        let object = &self.heap.objects[start];
        let mut cache = site.cache.get();
        if object.shape != cache.shape {
            if let Kind::Array { length, .. } = object.kind
                && site.key == self.names.length
                && value.as_object().is_some()
            {
                return Some(Packed::number(length.into()));
            }
            cache = *self.loads.find(object.shape, site.key)?;
            site.cache.set(cache);
        }
        self.found_at(object, &cache)
    }

    /// The value where the property of an object of this shape was before.
    #[inline(always)]
    fn found_at(&self, object: &Object, cache: &Cache) -> Option<Packed> {
        let found = match cache.holder {
            _ if cache.slot >= Cache::ACCESSOR && cache.slot != Cache::MISSING => return None,
            None if cache.slot != Cache::MISSING => object.slots[cache.slot as usize],
            _ if cache.epoch != self.heap.prototype_epoch => return None,
            None => Packed::UNDEFINED,
            Some(holder) => self.heap.objects[holder].slots[cache.slot as usize],
        };
        if found.is_empty() { None } else { Some(found) }
    }

    /// The property of a value, with what places in the code found out about its
    /// shape. For names that built-in functions look up again and again.
    pub(crate) fn get_known(&mut self, value: Value, key: Atom) -> JsResult {
        if let Value::Object(id) = value {
            let object = &self.heap.objects[id];
            let cache = self.loads.find(object.shape, key);
            if let Some(found) = cache.and_then(|cache| self.found_at(object, cache)) {
                return Ok(found.get());
            }
        }
        self.get_at_site(value, &Site { key, cache: Cell::new(Cache::EMPTY) })
    }

    /// Writes a property like [`Self::set`], with what is known about the shape.
    pub(crate) fn set_known(&mut self, object: ObjectId, key: Atom, value: Value) -> JsResult<()> {
        let shape = self.heap[object].shape;
        if !self.heap.shapes[shape].is_shared {
            return self.set(object, key, value);
        }
        let site = Site { key, cache: Cell::new(Cache::EMPTY) };
        if self.cached_set(Packed::object(object), &site, value.into()) {
            return Ok(());
        }
        self.set_at_site(object.into(), &site, value, true)
    }

    pub(crate) fn get_at_site(&mut self, value: Value, site: &Site) -> JsResult {
        let key = site.key;
        if let Value::String(string) = value
            && key == self.names.length
        {
            return Ok(Value::from(self.heap.string_len(string)));
        }
        let Some(start) = self.lookup_start(value) else { return self.get_value(value, key) };
        if let Some((get, _)) = self.known_accessor(start, site, |vm| &vm.loads) {
            if key == self.names.length
                && get == Value::Object(self.intrinsics().typed_array_length)
                && matches!(self.heap[start].kind, Kind::TypedArray(_))
            {
                return Ok(Value::from(self.typed_array_length(start).unwrap_or(0)));
            }
            return if get.is_undefined() { Ok(Value::Undefined) } else { self.call(get, value, &[]) };
        }
        let (mut next, mut may_know) = (Some(start), false);
        while let Some(object) = next {
            // Only names that could be numbers are special in typed arrays.
            let is_typed = matches!(self.heap[object].kind, Kind::TypedArray(_))
                && self.typed_array_index(key.into()).is_none();
            let data = &self.heap[object];
            may_know |= data.answers_for_missing();
            let has_length = !is_typed && !matches!(data.kind, Kind::Ordinary | Kind::Host(_));
            if !(is_typed || data.has_usual_names()) || (key == self.names.length && has_length) {
                return self.get_with(start, key.into(), value);
            }
            if let Some((slot, flags)) = self.heap.find_property(object, key) {
                let mut found = self.heap[object].slots[slot].get();
                let is_accessor = flags.is_accessor();
                // Functions decide about these themselves.
                if is_accessor && (key == self.names.caller || key == self.names.arguments) {
                    return self.get_with(start, key.into(), value);
                }
                if found.is_empty() {
                    found = self.materialize(object, slot);
                }
                let cache = Cache {
                    shape: self.heap[start].shape,
                    holder: (object != start).then_some(object),
                    slot: slot as u32 | if is_accessor { Cache::ACCESSOR } else { 0 },
                    epoch: self.heap.prototype_epoch,
                    ..Cache::EMPTY
                };
                site.cache.set(cache);
                self.loads.insert(key, cache);
                if is_accessor {
                    return self.get_with(object, key.into(), value);
                }
                return Ok(found);
            }
            next = self.heap.prototype(object);
        }
        if may_know {
            return self.get_with(start, key.into(), value);
        }
        let cache = Cache {
            shape: self.heap[start].shape,
            slot: Cache::MISSING,
            epoch: self.heap.prototype_epoch,
            ..Cache::EMPTY
        };
        site.cache.set(cache);
        self.loads.insert(key, cache);
        Ok(Value::Undefined)
    }

    /// The getter and setter that were found for objects of this shape before.
    fn known_accessor(
        &self,
        start: ObjectId,
        site: &Site,
        shared: fn(&Self) -> &SharedSites,
    ) -> Option<(Value, Value)> {
        let object = &self.heap[start];
        let mut cache = site.cache.get();
        if object.shape != cache.shape {
            cache = *shared(self).find(object.shape, site.key)?;
            site.cache.set(cache);
        }
        if cache.slot < Cache::ACCESSOR || cache.slot == Cache::MISSING {
            return None;
        }
        let holder = match cache.holder {
            None => object,
            Some(_) if cache.epoch != self.heap.prototype_epoch => return None,
            Some(holder) => &self.heap[holder],
        };
        let pair = holder.slots[(cache.slot - Cache::ACCESSOR) as usize].as_object()?;
        match self.heap[pair].kind {
            Kind::Accessor { get, set } => Some((get.get(), set.get())),
            _ => None,
        }
    }

    /// Remembers the setter that writing a property calls, if it does.
    fn remember_setter(&mut self, start: ObjectId, site: &Site) {
        let mut next = Some(start);
        while let Some(object) = next {
            if !self.heap[object].has_usual_names() {
                return;
            }
            if let Some((slot, flags)) = self.heap.find_property(object, site.key) {
                if flags.is_accessor() {
                    let cache = Cache {
                        shape: self.heap[start].shape,
                        holder: (object != start).then_some(object),
                        slot: slot as u32 | Cache::ACCESSOR,
                        epoch: self.heap.prototype_epoch,
                        ..Cache::EMPTY
                    };
                    site.cache.set(cache);
                    self.stores.insert(site.key, cache);
                }
                return;
            }
            next = self.heap.prototype(object);
        }
    }

    #[inline(always)]
    pub(super) fn cached_set(&mut self, target: Packed, site: &Site, value: Packed) -> bool {
        let Some(id) = target.as_object() else { return false };
        let mut cache = site.cache.get();
        let object = &mut self.heap.objects[id];
        if object.shape != cache.shape {
            match self.stores.find(object.shape, site.key) {
                Some(found) => {
                    cache = *found;
                    site.cache.set(cache);
                }
                None => return false,
            }
        }
        if cache.slot >= Cache::ACCESSOR {
            return false;
        }
        if cache.next == crate::heap::ShapeId::DANGLING {
            object.slots[cache.slot as usize] = value;
            return true;
        }
        if !object.extensible
            || cache.epoch != self.heap.prototype_epoch
            || object.is_prototype
            // The collector frees shapes that no object has.
            || !self.heap.shapes.contains(cache.next)
        {
            return false;
        }
        object.shape = cache.next;
        object.slots.push(value);
        self.heap.allocated += size_of::<Packed>();
        true
    }

    pub(super) fn set_at_site(
        &mut self,
        target: Value,
        site: &Site,
        value: Value,
        strict: bool,
    ) -> JsResult<()> {
        let key = PropertyKey::Atom(site.key);
        let Value::Object(object) = target else { return self.set_on_value(target, key, value, strict) };
        if let Some((_, set)) = self.known_accessor(object, site, |vm| &vm.stores)
            && !set.is_undefined()
        {
            self.call(set, target, &[value])?;
            return Ok(());
        }
        self.remember_setter(object, site);
        let before = self.heap[object].shape;
        if !self.set_with(object, key, value, target)? {
            if strict {
                return self.throw_read_only(key, target);
            }
            return Ok(());
        }
        if self.heap[object].has_only_usual_names()
            && let Some((slot, flags)) = self.heap.find_property(object, site.key)
        {
            self.remember_store(object, site, before, slot, flags);
        }
        Ok(())
    }

    /// Caches how a property was just written or added.
    fn remember_store(
        &mut self,
        object: ObjectId,
        site: &Site,
        before: crate::heap::ShapeId,
        slot: usize,
        flags: Flags,
    ) {
        if !flags.writable() || flags.is_accessor() {
            return;
        }
        let after = self.heap[object].shape;
        let epoch = self.heap.prototype_epoch;
        let cache = if after == before {
            Cache { shape: after, slot: slot as u32, epoch, ..Cache::EMPTY }
        } else if self.heap.shapes.contains(before)
            && self.heap.shapes[before].is_shared
            && self.heap.shapes[before].transitions.get(&(site.key, flags)) == Some(&after)
        {
            Cache { shape: before, next: after, slot: slot as u32, epoch, holder: None }
        } else {
            return;
        };
        site.cache.set(cache);
        self.stores.insert(site.key, cache);
    }

    /// Assigns to a property of a primitive or of nothing.
    fn set_on_value(&mut self, target: Value, key: PropertyKey, value: Value, strict: bool) -> JsResult<()> {
        let Some(start) = self.lookup_start(target) else {
            let what = self.describe(target);
            let name = self.heap.key_text(key);
            return self.throw_type(&format!("Cannot set properties of {what} (setting '{name}')"));
        };
        if let Value::String(_) = target {
            // The characters and length of a string are read-only.
            let object = self.to_object(target)?;
            if self.ordinary_own_property(object, key).is_some() {
                return if strict { self.throw_read_only(key, target) } else { Ok(()) };
            }
        }
        if !self.set_with(start, key, value, target)? && strict {
            let name = self.heap.key_text(key);
            let what = self.describe(target);
            return self.throw_type(&format!("Cannot create property '{name}' on {what}"));
        }
        Ok(())
    }

    /// Makes the object of a literal from the values from `first` on the stack on.
    #[inline]
    fn object_from(&mut self, literal: &Literal, first: usize) -> ObjectId {
        let prototype = self.intrinsics().object_prototype;
        if let Some((known, shape)) = literal.made.get()
            && known == prototype
            // The collector frees shapes that no object has.
            && self.heap.shapes.contains(shape)
        {
            let slots = Slots::from(&self.stack[first..first + literal.keys.len()]);
            return self.heap.new_object_like(shape, slots);
        }
        self.first_object_from(literal, first, prototype)
    }

    #[inline(never)]
    fn first_object_from(&mut self, literal: &Literal, first: usize, prototype: ObjectId) -> ObjectId {
        let slots = Slots::with_capacity(literal.keys.len());
        let object = self.heap.new_object_with(Some(prototype), Kind::Ordinary, slots);
        for (at, key) in literal.keys.iter().enumerate() {
            let value = self.stack[first + at].get();
            self.heap.add_property(object, *key, value, Flags::ALL);
        }
        let shape = self.heap[object].shape;
        if self.heap.shapes[shape].is_shared {
            literal.made.set(Some((prototype, shape)));
        }
        object
    }

    pub(super) fn define_field(&mut self, object: Packed, site: &Site, value: Packed) {
        let Some(id) = object.as_object() else { return };
        let cache = site.cache.get();
        let object = &mut self.heap.objects[id];
        if object.shape == cache.shape && self.heap.shapes.contains(cache.next) {
            object.shape = cache.next;
            object.slots.push(value);
            self.heap.allocated += size_of::<Packed>();
            return;
        }
        let before = object.shape;
        self.heap.put(id, site.key, value.get(), Flags::ALL);
        let after = self.heap[id].shape;
        if after != before
            && self.heap.shapes.contains(before)
            && self.heap.shapes[before].transitions.get(&(site.key, Flags::ALL)) == Some(&after)
        {
            site.cache.set(Cache { shape: before, next: after, ..Cache::EMPTY });
        }
    }

    #[inline(always)]
    pub(crate) fn fast_element(&mut self, object: Packed, index: u32) -> Option<Packed> {
        let id = object.as_object()?;
        let object = &self.heap.objects[id];
        match (&object.kind, &object.elements) {
            (Kind::TypedArray(view), _) => match self.typed_number(view, index as usize) {
                Some(value) => Some(value),
                None => Some(self.typed_array_get(id, Some(index as usize)).unwrap_or_default().into()),
            },
            (Kind::Array { .. } | Kind::Ordinary, Elements::Dense(values, _)) => {
                values.get(index as usize).copied().filter(|v| !v.is_empty())
            }
            (Kind::Host(host), elements) => Self::host_element(host, elements, index),
            _ => None,
        }
    }

    /// Not a part of the above, which is copied to wherever elements are read.
    #[inline(never)]
    fn host_element(host: &Host, elements: &Elements, index: u32) -> Option<Packed> {
        let Elements::Dense(values, _) = elements else { return None };
        let value = values.get(index as usize)?;
        host.class.as_ref().is_some_and(|class| class.holds_elements()).then_some(*value)
    }

    pub(super) fn get_index(&mut self, object: Value, key: Value) -> JsResult {
        if object.is_nullish() {
            let what = self.describe(object);
            let name = match key {
                Value::Object(_) => "[object]".to_owned(),
                key => self.describe(key).trim_matches('"').to_owned(),
            };
            return self.throw_type(&format!("Cannot read properties of {what} (reading '{name}')"));
        }
        let key = self.to_property_key(key)?;
        // Computed names vary at a single instruction, but can still share
        // the shape-and-name cache used by named reads.
        if let (Value::Object(id), PropertyKey::Atom(name)) = (object, key)
            && matches!(self.heap[id].kind, Kind::Ordinary)
        {
            let site = Site { key: name, cache: Cache::EMPTY.into() };
            if let Some(value) = self.cached_get(object.into(), &site) {
                return Ok(value.get());
            }
            return self.get_at_site(object, &site);
        }
        self.get_value(object, key)
    }

    #[inline(always)]
    fn fast_set_index(&mut self, object: Packed, key: Packed, value: Packed) -> bool {
        let (Some(id), Some(index)) = (object.as_object(), key.as_index()) else { return false };
        if index == u32::MAX {
            return false;
        }
        let object = &mut self.heap.objects[id];
        let is_array = match object.kind {
            Kind::Array { .. } => true,
            Kind::Ordinary => false,
            Kind::TypedArray(ref view) => {
                let view = **view;
                return value.as_number().is_some_and(|n| self.set_typed_number(&view, index as usize, n));
            }
            _ => return false,
        };
        let Elements::Dense(values, flags) = &mut object.elements else { return false };
        if !flags.writable() {
            return false;
        }
        if let Some(slot) = values.get_mut(index as usize) {
            if slot.is_empty() {
                return false;
            }
            *slot = value;
            return true;
        }
        // Appending is common enough to be worth the look at the prototypes.
        let appends = is_array && index as usize == values.len() && object.extensible && *flags == Flags::ALL;
        if !appends || self.inherits_elements(id) {
            return false;
        }
        let object = &mut self.heap.objects[id];
        if let (Kind::Array { length, length_writable: true }, Elements::Dense(values, _)) =
            (&mut object.kind, &mut object.elements)
        {
            *length = (*length).max(index + 1);
            values.push(value);
            self.heap.allocated += size_of::<Packed>();
            return true;
        }
        false
    }

    /// Whether some prototype has indexed properties or special rules.
    pub(crate) fn inherits_elements(&self, id: ObjectId) -> bool {
        let mut next = self.heap.prototype(id);
        while let Some(prototype) = next {
            let object = &self.heap[prototype];
            let has_elements = match &object.elements {
                Elements::Dense(values, _) => !values.is_empty(),
                Elements::Sparse(_) => true,
            };
            if has_elements || object.is_exotic() || matches!(object.kind, Kind::String(_)) {
                return true;
            }
            next = self.heap.prototype(prototype);
        }
        false
    }

    fn set_index(&mut self, target: Value, key: Value, value: Value, strict: bool) -> JsResult<()> {
        if target.is_nullish() {
            let what = self.describe(target);
            return self.throw_type(&format!("Cannot set properties of {what}"));
        }
        let key = self.to_property_key(key)?;
        let Value::Object(object) = target else { return self.set_on_value(target, key, value, strict) };
        if !self.set_with(object, key, value, target)? && strict {
            return self.throw_read_only(key, target);
        }
        Ok(())
    }

    /// Appends to an array that is being made.
    pub(super) fn push_element(&mut self, array: Packed, value: Packed) {
        let Some(array) = array.as_object() else { return };
        self.heap.allocated += size_of::<Packed>();
        let object = &mut self.heap[array];
        if let Kind::Array { length, .. } = &mut object.kind {
            if let Elements::Dense(values, _) = &mut object.elements {
                // Trailing holes are only part of the length.
                values.resize(*length as usize, Packed::EMPTY);
                values.push(value);
            }
            *length += 1;
        }
    }

    pub(super) fn spread(&mut self, iterable: Value) -> JsResult<Vec<Value>> {
        // An ordinary array with the built-in iterator can be copied.
        if let Value::Object(id) = iterable
            && let Kind::Array { length, .. } = self.heap[id].kind
            && let Elements::Dense(values, _) = &self.heap[id].elements
            && values.len() == length as usize
            && !values.iter().any(|v| v.is_empty())
        {
            let values = unpack(values);
            if self.array_iteration_is_untouched(id) {
                return Ok(values);
            }
        }
        self.collect_iterable(iterable)
    }

    /// Puts what the iterable on the stack gives in its place, and says how many
    /// values that is.
    pub(super) fn spread_in_place(&mut self) -> JsResult<usize> {
        let iterable = self.peek();
        let height = self.stack.len() - 1;
        if let Value::Object(id) = iterable
            && let Kind::Array { length, .. } = self.heap[id].kind
            && self.array_iteration_is_untouched(id)
            && let Elements::Dense(values, _) = &self.heap[id].elements
            && values.len() == length as usize
            && values.len() <= super::call::MAX_ARGUMENTS
            && !values.iter().any(|v| v.is_empty())
        {
            self.stack.truncate(height);
            self.stack.extend_from_slice(values);
            return Ok(self.stack.len() - height);
        }
        let values = self.spread(iterable)?;
        if values.len() > super::call::MAX_ARGUMENTS {
            return self.throw_range("Too many arguments");
        }
        self.stack.truncate(height);
        self.stack.extend(values.iter().map(|v| Packed::new(*v)));
        Ok(values.len())
    }

    /// Whether iterating this array gives its elements without running scripts.
    pub(crate) fn array_iteration_is_untouched(&self, array: ObjectId) -> bool {
        let intrinsics = self.intrinsics();
        let iterator = self.names.sym_iterator;
        self.heap.prototype(array) == Some(intrinsics.array_prototype)
            && self.heap.find_property(array, iterator).is_none()
            && self.heap.own_value(intrinsics.array_prototype, iterator)
                == Some(intrinsics.array_values.into())
            && self.heap.own_value(intrinsics.array_iterator_prototype, self.names.next)
                == Some(intrinsics.array_iterator_next.into())
    }

    /// Replaces the argument array on top of the stack by its elements.
    pub(super) fn unpack_arguments(&mut self) -> JsResult<usize> {
        let Value::Object(array) = self.pop() else { return Ok(0) };
        let Elements::Dense(values, _) = &self.heap[array].elements else { return Ok(0) };
        let count = values.len();
        if count > super::call::MAX_ARGUMENTS {
            return self.throw_range("Too many arguments");
        }
        self.stack.extend(values.iter().map(|v| v.or_undefined()));
        Ok(count)
    }

    pub(super) fn store_iterator(&mut self, at: usize, record: IteratorRecord) {
        self.stack[at] = Packed::new(record.iterator);
        self.stack[at + 1] = Packed::new(record.next);
        self.stack[at + 2] = Packed::new(Value::FALSE);
    }

    /// The next element of an ordinary array, whose iterator is at `at` on the
    /// stack. Empty at the end, and `None` if the iterator has to be asked.
    #[inline]
    fn step_array(&mut self, at: usize) -> Option<Packed> {
        let [iterator, next, is_done] = [self.stack[at], self.stack[at + 1], self.stack[at + 2]];
        if is_done != Packed::FALSE || next != Packed::object(self.intrinsics().array_iterator_next) {
            return None;
        }
        let iterator = iterator.as_object()?;
        let Kind::ArrayIterator(state) = &self.heap[iterator].kind else { return None };
        let ArrayIterator { target: Some(target), index, kind: IterationKind::Values } = **state else {
            return None;
        };
        let array = &self.heap[target];
        let (Kind::Array { length, .. }, Elements::Dense(values, _)) = (&array.kind, &array.elements) else {
            return None;
        };
        // The iterator ends itself.
        if index >= u64::from(*length) {
            return None;
        }
        let value = values.get(index as usize).copied().filter(|value| !value.is_empty())?;
        if let Kind::ArrayIterator(state) = &mut self.heap[iterator].kind {
            state.index += 1;
        }
        Some(value)
    }

    /// Advances the iterator in the three stack slots from `at`.
    #[inline]
    pub(super) fn step_iterator(&mut self, at: usize) -> JsResult<Option<Value>> {
        if self.at(at + 2) == Value::TRUE {
            return Ok(None);
        }
        // While `next` runs, and after it fails, the iterator must not be closed.
        self.stack[at + 2] = Packed::new(Value::TRUE);
        let record = IteratorRecord { iterator: self.at(at), next: self.at(at + 1) };
        let value = self.iterator_step(record)?;
        if value.is_some() {
            self.stack[at + 2] = Packed::new(Value::FALSE);
        }
        Ok(value)
    }

    /// One step of `yield*`: passes the last resumption on to the inner iterator.
    pub(super) fn delegate_call(&mut self, at: usize, is_async: bool) -> JsResult {
        let (iterator, next) = (self.at(at), self.at(at + 1));
        let (how, received) = (self.at(at + 3), self.at(at + 4));
        if how == Value::Number(RESUME_NEXT) {
            return self.call(next, iterator, &[received]);
        }
        if how == Value::Number(RESUME_THROW) {
            let method = self.get_method(iterator, self.names.throw)?;
            if method.is_undefined() {
                if is_async {
                    let method = self.get_method(iterator, self.names.return_)?;
                    if !method.is_undefined() {
                        self.call(method, iterator, &[])?;
                    }
                } else {
                    self.iterator_close(iterator)?;
                }
                return self.throw_type("The iterator does not provide a 'throw' method");
            }
            return self.call(method, iterator, &[received]);
        }
        let method = self.get_method(iterator, self.names.return_)?;
        if method.is_undefined() {
            return Ok(Value::Empty);
        }
        self.call(method, iterator, &[received])
    }

    pub(super) fn define_method(
        &mut self,
        target: Value,
        key: Value,
        function: Value,
        kind: MethodKind,
        enumerable: bool,
    ) -> JsResult<()> {
        let Value::Object(object) = target else { return Ok(()) };
        self.set_home(function, target);
        self.name_function(function, key, kind.prefix())?;
        let key = self.to_property_key(key)?;
        let flags = Flags::HIDDEN.with(Flags::ENUMERABLE, enumerable);
        let descriptor = match kind {
            MethodKind::Method => Descriptor::data(function, flags),
            _ => {
                let accessor = Descriptor {
                    enumerable: Some(enumerable),
                    configurable: Some(true),
                    ..Descriptor::default()
                };
                if kind == MethodKind::Get {
                    Descriptor { get: Some(function), ..accessor }
                } else {
                    Descriptor { set: Some(function), ..accessor }
                }
            }
        };
        self.define_or_throw(object, key, descriptor)
    }
}
