//! The loop that runs operations.

use std::rc::Rc;

use super::{FUEL, Frame, MOST_FRAMES, Outcome, STACK_SLOTS, Shared, Store, Trap, WINDOW, callee};
use super::{aggregate, vector};
use crate::code::{Code, Op, numeric_ops};
use crate::compile::decode_heap;
use crate::numeric::*;
use crate::store::{Contents, Func, FunctionKind, Object, Ref};
use crate::types::Heap;

/// Why the loop ended.
enum Exit {
    Done,
    /// The current function is of another instance now.
    Switch,
    /// The operation before the current position needs the whole store.
    Slow(Op),
    /// A function of the host is to be called, with its arguments from a slot
    /// of the stack on.
    Host(u32, usize),
    Throw(u64),
    Trap(Trap),
    Interrupt,
    Collect,
}

/// The slots that a function's operations name.
#[inline(always)]
fn window(stack: &mut [u64], base: usize) -> &mut [u64; WINDOW] {
    stack[base..].first_chunk_mut().expect("the stack goes on for a window after its limit")
}

#[inline(always)]
pub(super) fn get(slots: &[u64; WINDOW], slot: u16) -> u64 {
    slots[usize::from(slot)]
}

#[inline(always)]
pub(super) fn set(slots: &mut [u64; WINDOW], slot: u16, value: u64) {
    slots[usize::from(slot)] = value;
}

#[inline(always)]
pub(super) fn get_128(slots: &[u64; WINDOW], slot: u16) -> u128 {
    u128::from(get(slots, slot)) | u128::from(get(slots, slot.wrapping_add(1))) << 64
}

#[inline(always)]
pub(super) fn set_128(slots: &mut [u64; WINDOW], slot: u16, value: u128) {
    set(slots, slot, value as u64);
    set(slots, slot.wrapping_add(1), (value >> 64) as u64);
}

/// Bytes at an address plus an offset.
#[inline(always)]
pub(super) fn bytes_at<const N: usize>(memory: &[u8], address: u64, offset: u64) -> Result<[u8; N], Trap> {
    let start = address.saturating_add(offset) as usize;
    match memory.get(start..).and_then(|rest| rest.first_chunk::<N>()) {
        Some(bytes) => Ok(*bytes),
        None => Err(Trap::OutOfBoundsMemory),
    }
}

#[inline(always)]
pub(super) fn bytes_at_mut<const N: usize>(
    memory: &mut [u8],
    address: u64,
    offset: u64,
) -> Result<&mut [u8; N], Trap> {
    let start = address.saturating_add(offset) as usize;
    match memory.get_mut(start..).and_then(|rest| rest.first_chunk_mut::<N>()) {
        Some(bytes) => Ok(bytes),
        None => Err(Trap::OutOfBoundsMemory),
    }
}

/// The lower `N` bytes of a value.
#[inline(always)]
fn low_bytes<const N: usize>(value: u64) -> [u8; N] {
    let mut bytes = [0; N];
    bytes.copy_from_slice(&value.to_le_bytes()[..N]);
    bytes
}

macro_rules! define_execute {
    (
        unary { $($o1:literal $unary:ident ($a1:ident: $p1:ty) -> $r1:ident $b1:block)* }
        binary { $($o2:literal $binary:ident ($a2:ident: $p2:ty, $c2:ident: $q2:ty) -> $r2:ident $b2:block)* }
        immediate { $($imm:ident ($a3:ident: $p3:ty, $c3:ident: $q3:ty) -> $r3:ident $b3:block)* }
        compare { $($compare:ident $branch:ident ($a4:ident: $p4:ty, $c4:ident: $q4:ty) $b4:block)* }
        compare_immediate { $($compare_i:ident $branch_i:ident ($a5:ident: $p5:ty, $c5:ident: $q5:ty) $b5:block)* }
        load { $($o6:literal $load:ident $load_far:ident $t6:ident ($x6:ident: [u8; $n6:literal]) $b6:block)* }
        store { $($o7:literal $store:ident $store_far:ident $t7:ident $n7:literal)* }
    ) => {
        impl Store {
            /// Runs code of one instance for as long as nothing out of the
            /// ordinary happens. `memory` is the first one.
            #[inline(never)]
            fn execute(&mut self, instance: &Shared, memory: &mut [u8]) -> Exit {
                let Self {
                    stack, frames, current, functions, tables, globals, objects, types, memories, allocated,
                    collect_at, ..
                } = self;
                let stack = &mut stack[..];
                let module = &*instance.module;
                let code = &module.code[..];
                let id = current.instance;
                let mut pc = current.pc as usize;
                let mut base = current.base as usize;
                let mut fuel = self.fuel;
                let mut slots = window(stack, base);

                macro_rules! exit {
                    ($exit:expr) => {{
                        *current = Frame { pc: pc as u32, base: base as u32, instance: id };
                        self.fuel = fuel;
                        return $exit;
                    }};
                }
                macro_rules! unwrap {
                    ($result:expr) => {
                        match $result {
                            Ok(value) => value,
                            Err(trap) => exit!(Exit::Trap(trap)),
                        }
                    };
                }
                macro_rules! burn {
                    () => {
                        fuel -= 1;
                        if fuel == 0 {
                            exit!(Exit::Interrupt);
                        }
                    };
                }
                macro_rules! branch {
                    ($distance:expr) => {
                        pc = pc.wrapping_add_signed($distance as isize);
                        burn!();
                    };
                }
                macro_rules! extra {
                    () => {{
                        let op = code[pc];
                        pc += 1;
                        op
                    }};
                }
                macro_rules! add_shifted {
                    ($op:expr, $shift:literal) => {{
                        let shifted = (get(slots, $op.c) as u32) << $shift;
                        set(slots, $op.a, u64::from((get(slots, $op.b) as u32).wrapping_add(shifted)));
                    }};
                }
                // Calls the function with an index in the store.
                macro_rules! call {
                    ($function:expr, $window:expr) => {{
                        let (function, at) = ($function, usize::from($window));
                        match functions[function].kind {
                            FunctionKind::Defined { instance: other, body } => {
                                if base + at > STACK_SLOTS || frames.len() >= MOST_FRAMES {
                                    exit!(Exit::Trap(Trap::StackOverflow));
                                }
                                frames.push(Frame { pc: pc as u32, base: base as u32, instance: id });
                                if other != id {
                                    self.fuel = fuel;
                                    self.enter(other, body, base + at);
                                    return Exit::Switch;
                                }
                                enter!(body, base + at);
                            }
                            FunctionKind::Host(_) => exit!(Exit::Host(function, base + at)),
                        }
                    }};
                }
                macro_rules! enter {
                    ($body:expr, $base:expr) => {
                        let body = &module.bodies[$body as usize];
                        base = $base;
                        slots = window(stack, base);
                        for slot in body.params..body.locals {
                            slots[slot as usize & (WINDOW - 1)] = 0;
                        }
                        pc = body.entry as usize;
                        burn!();
                    };
                }
                macro_rules! tail_call {
                    ($function:expr, $window:expr) => {{
                        let (function, at) = ($function, usize::from($window));
                        let ty = types.func(functions[function].ty).expect("functions have function types");
                        let count = crate::types::slots(&ty.params);
                        slots.copy_within(at..at + count, 0);
                        match functions[function].kind {
                            FunctionKind::Defined { instance: other, body } => {
                                if other != id {
                                    self.fuel = fuel;
                                    self.enter(other, body, base);
                                    return Exit::Switch;
                                }
                                enter!(body, base);
                            }
                            FunctionKind::Host(_) => {
                                *current = frames.pop().unwrap_or(Frame::OUTSIDE);
                                self.fuel = fuel;
                                return Exit::Host(function, base);
                            }
                        }
                    }};
                }
                // The function in a table, which has to be of a type.
                macro_rules! table_function {
                    ($index:expr) => {{
                        let (index, ty, table) = (get(slots, $index), extra!(), extra!());
                        let table = &tables[instance.tables[table.bits() as usize]];
                        let Some(item) = usize::try_from(index).ok().and_then(|i| table.items.get(i)) else {
                            exit!(Exit::Trap(Trap::UndefinedElement));
                        };
                        let Some(function) = Ref::func(*item) else {
                            exit!(Exit::Trap(Trap::UninitializedElement));
                        };
                        let (ty, expected) = (functions[function].ty, instance.types[ty.bits() as usize]);
                        if ty != expected && !types.is_subtype(ty, expected) {
                            exit!(Exit::Trap(Trap::IndirectCallType));
                        }
                        function
                    }};
                }
                macro_rules! leave {
                    () => {
                        let Some(frame) = frames.pop() else { exit!(Exit::Done) };
                        if frame.instance != id {
                            *current = frame;
                            self.fuel = fuel;
                            return if frame.pc == Frame::OUTSIDE.pc { Exit::Done } else { Exit::Switch };
                        }
                        pc = frame.pc as usize;
                        base = frame.base as usize;
                        slots = window(stack, base);
                    };
                }
                macro_rules! fields {
                    ($slot:expr) => {{
                        let object = Ref::object(get(slots, $slot)).and_then(|index| objects.get_mut(index));
                        match object {
                            Some(Object { contents: Contents::Struct(fields), .. }) => fields,
                            _ => exit!(Exit::Trap(Trap::NullStructReference)),
                        }
                    }};
                }
                macro_rules! elements {
                    ($slot:expr) => {{
                        let object = Ref::object(get(slots, $slot)).and_then(|index| objects.get_mut(index));
                        match object {
                            Some(Object { contents: Contents::Array { bytes, size }, .. }) => (bytes, *size),
                            _ => exit!(Exit::Trap(Trap::NullArrayReference)),
                        }
                    }};
                }

                loop {
                    let op = code[pc];
                    pc += 1;
                    match op.code {
                        $(Code::$unary => {
                            let $a1 = <$p1 as Slot>::load(get(slots, op.b));
                            let run = || -> Result<$r1, Trap> { Ok($b1) };
                            set(slots, op.a, unwrap!(run()).store());
                        })*
                        $(Code::$binary => {
                            let $a2 = <$p2 as Slot>::load(get(slots, op.b));
                            let $c2 = <$q2 as Slot>::load(get(slots, op.c));
                            let run = || -> Result<$r2, Trap> { Ok($b2) };
                            set(slots, op.a, unwrap!(run()).store());
                        })*
                        $(Code::$imm => {
                            let $a3 = <$p3 as Slot>::load(get(slots, op.b));
                            let $c3 = op.c as i16 as $q3;
                            let value: $r3 = $b3;
                            set(slots, op.a, value.store());
                        })*
                        $(Code::$compare => {
                            let $a4 = <$p4 as Slot>::load(get(slots, op.b));
                            let $c4 = <$q4 as Slot>::load(get(slots, op.c));
                            set(slots, op.a, u64::from($b4));
                        }
                        Code::$branch => {
                            let $a4 = <$p4 as Slot>::load(get(slots, op.b));
                            let $c4 = <$q4 as Slot>::load(get(slots, op.c));
                            if $b4 {
                                branch!(op.a as i16);
                            }
                        })*
                        $(Code::$compare_i => {
                            let $a5 = <$p5 as Slot>::load(get(slots, op.b));
                            let $c5 = op.c as i16 as $q5;
                            set(slots, op.a, u64::from($b5));
                        }
                        Code::$branch_i => {
                            let $a5 = <$p5 as Slot>::load(get(slots, op.b));
                            let $c5 = op.c as i16 as $q5;
                            if $b5 {
                                branch!(op.a as i16);
                            }
                        })*
                        $(Code::$load => {
                            let $x6 = unwrap!(bytes_at::<$n6>(memory, get(slots, op.b), u64::from(op.c)));
                            set(slots, op.a, $b6);
                        }
                        Code::$load_far => {
                            let offset = extra!().bits();
                            let $x6 = unwrap!(bytes_at::<$n6>(memory, get(slots, op.b), offset));
                            set(slots, op.a, $b6);
                        })*
                        $(Code::$store => {
                            let value = low_bytes::<$n7>(get(slots, op.a));
                            *unwrap!(bytes_at_mut::<$n7>(memory, get(slots, op.b), u64::from(op.c))) = value;
                        }
                        Code::$store_far => {
                            let offset = extra!().bits();
                            let value = low_bytes::<$n7>(get(slots, op.a));
                            *unwrap!(bytes_at_mut::<$n7>(memory, get(slots, op.b), offset)) = value;
                        })*

                        Code::I32AddShl1 => add_shifted!(op, 1),
                        Code::I32AddShl2 => add_shifted!(op, 2),
                        Code::I32AddShl3 => add_shifted!(op, 3),
                        Code::F32MulAdd => {
                            let [a, b, c] =
                                [op.b, op.c, extra!().a].map(|slot| <f32 as Slot>::load(get(slots, slot)));
                            set(slots, op.a, (a * b + c).store());
                        }
                        Code::F64MulAdd => {
                            let [a, b, c] =
                                [op.b, op.c, extra!().a].map(|slot| <f64 as Slot>::load(get(slots, slot)));
                            set(slots, op.a, (a * b + c).store());
                        }

                        Code::Extra | Code::Unreachable => exit!(Exit::Trap(Trap::Unreachable)),

                        // Moving values.
                        Code::Copy => set(slots, op.a, get(slots, op.b)),
                        Code::Copy128 => set_128(slots, op.a, get_128(slots, op.b)),
                        Code::CopyRange => {
                            let from = usize::from(op.b);
                            slots.copy_within(from..from + usize::from(op.c), usize::from(op.a));
                        }
                        Code::Const => set(slots, op.a, u64::from(op.number())),
                        Code::Const64 => {
                            let upper = extra!().bits();
                            set(slots, op.a, u64::from(op.number()) | upper << 32);
                        }
                        Code::Const128 => {
                            let (low, middle, high) = (extra!().bits(), extra!().bits(), extra!().bits());
                            let value = u128::from(low) | u128::from(middle) << 48 | u128::from(high) << 96;
                            set_128(slots, op.a, value);
                        }
                        Code::Select => {
                            let condition = get(slots, extra!().a);
                            let (first, second) = (get(slots, op.b), get(slots, op.c));
                            set(slots, op.a, if condition != 0 { first } else { second });
                        }
                        Code::Select128 => {
                            let condition = get(slots, extra!().a);
                            let (first, second) = (get_128(slots, op.b), get_128(slots, op.c));
                            set_128(slots, op.a, if condition != 0 { first } else { second });
                        }
                        Code::GlobalGet => {
                            let index = instance.globals[op.number() as usize];
                            set(slots, op.a, globals[index].value[0]);
                        }
                        Code::GlobalSet => {
                            let index = instance.globals[op.number() as usize];
                            globals[index].value[0] = get(slots, op.a);
                        }
                        Code::GlobalGet128 => {
                            let [low, high] = globals[instance.globals[op.number() as usize]].value;
                            set_128(slots, op.a, u128::from(low) | u128::from(high) << 64);
                        }
                        Code::GlobalSet128 => {
                            let value = [get(slots, op.a), get(slots, op.a.wrapping_add(1))];
                            globals[instance.globals[op.number() as usize]].value = value;
                        }

                        // Control.
                        Code::Br => {
                            branch!(op.number() as i32);
                        }
                        Code::BrIf => {
                            if get(slots, op.a) != 0 {
                                branch!(op.number() as i32);
                            }
                        }
                        Code::BrIfZero => {
                            if get(slots, op.a) == 0 {
                                branch!(op.number() as i32);
                            }
                        }
                        Code::BrTable => {
                            pc += (get(slots, op.a) as u32).min(op.number()) as usize;
                        }
                        Code::ReturnValue => {
                            slots[0] = get(slots, op.a);
                            leave!();
                        }
                        Code::Return => {
                            leave!();
                        }
                        Code::Call => {
                            if base + usize::from(op.a) > STACK_SLOTS || frames.len() >= MOST_FRAMES {
                                exit!(Exit::Trap(Trap::StackOverflow));
                            }
                            frames.push(Frame { pc: pc as u32, base: base as u32, instance: id });
                            enter!(op.number(), base + usize::from(op.a));
                        }
                        Code::CallImport => call!(instance.functions[op.number() as usize], op.a),
                        Code::CallRef => {
                            let function = unwrap!(callee(get(slots, op.b)));
                            call!(function, op.a);
                        }
                        Code::CallIndirect => {
                            let function = table_function!(op.b);
                            call!(function, op.a);
                        }
                        Code::ReturnCall => tail_call!(instance.functions[op.number() as usize], op.a),
                        Code::ReturnCallRef => {
                            let function = unwrap!(callee(get(slots, op.b)));
                            tail_call!(function, op.a);
                        }
                        Code::ReturnCallIndirect => {
                            let function = table_function!(op.b);
                            tail_call!(function, op.a);
                        }
                        Code::ThrowRef => {
                            let exception = get(slots, op.a);
                            let trap = Exit::Trap(Trap::NullExceptionReference);
                            exit!(if exception == 0 { trap } else { Exit::Throw(exception) });
                        }

                        // References.
                        Code::NonNull => {
                            if get(slots, op.a) == 0 {
                                exit!(Exit::Trap(Trap::NullReference));
                            }
                        }
                        Code::RefFunc => {
                            let function = instance.functions[op.number() as usize];
                            set(slots, op.a, Ref::Func(function).to_bits());
                        }
                        Code::RefTest | Code::RefCast => {
                            let is_test = op.code == Code::RefTest;
                            let bits = get(slots, if is_test { op.b } else { op.a });
                            let heap = match decode_heap(extra!()) {
                                Heap::Type(id) => Heap::Type(instance.types[id.0 as usize]),
                                heap => heap,
                            };
                            let matches = match Ref::from_bits(bits) {
                                None => op.c != 0,
                                Some(value) => value.is(heap, types, functions, objects),
                            };
                            if is_test {
                                set(slots, op.a, u64::from(matches));
                            } else if !matches {
                                exit!(Exit::Trap(Trap::CastFailure));
                            }
                        }
                        Code::RefI31 => {
                            let value = get(slots, op.b) as u32;
                            set(slots, op.a, Ref::I31(value).to_bits());
                        }
                        Code::I31GetS | Code::I31GetU => {
                            let Some(value) = Ref::i31(get(slots, op.b)) else {
                                exit!(Exit::Trap(Trap::NullI31Reference));
                            };
                            let is_signed = op.code == Code::I31GetS;
                            let value = if is_signed { ((value << 1) as i32 >> 1) as u32 } else { value };
                            set(slots, op.a, u64::from(value));
                        }
                        Code::TableGet => {
                            let table = &tables[instance.tables[extra!().bits() as usize]];
                            let index = usize::try_from(get(slots, op.b)).ok();
                            let Some(item) = index.and_then(|index| table.items.get(index)) else {
                                exit!(Exit::Trap(Trap::OutOfBoundsTable));
                            };
                            set(slots, op.a, *item);
                        }
                        Code::TableSet => {
                            let table = &mut tables[instance.tables[extra!().bits() as usize]];
                            let index = usize::try_from(get(slots, op.b)).ok();
                            let Some(item) = index.and_then(|index| table.items.get_mut(index)) else {
                                exit!(Exit::Trap(Trap::OutOfBoundsTable));
                            };
                            *item = get(slots, op.a);
                        }

                        // Structures and arrays.
                        Code::StructNew | Code::StructNewDefault => {
                            if *allocated >= *collect_at {
                                pc -= 1;
                                exit!(Exit::Collect);
                            }
                            let ty = instance.types[extra!().bits() as usize];
                            let (first, count) = (usize::from(op.b), usize::from(op.c));
                            let fields: Box<[u64]> = if op.code == Code::StructNew {
                                slots[first..first + count].into()
                            } else {
                                vec![0; count].into()
                            };
                            let contents = Contents::Struct(fields);
                            *allocated += contents.size();
                            let object = objects.add(Object { ty, contents });
                            set(slots, op.a, Ref::Object(object).to_bits());
                        }
                        Code::StructGet => {
                            let value = fields!(op.b)[usize::from(op.c)];
                            set(slots, op.a, value);
                        }
                        Code::StructGet8S => {
                            let value = i32::from(fields!(op.b)[usize::from(op.c)] as i8);
                            set(slots, op.a, u64::from(value as u32));
                        }
                        Code::StructGet8U => {
                            let value = fields!(op.b)[usize::from(op.c)] & 0xff;
                            set(slots, op.a, value);
                        }
                        Code::StructGet16S => {
                            let value = i32::from(fields!(op.b)[usize::from(op.c)] as i16);
                            set(slots, op.a, u64::from(value as u32));
                        }
                        Code::StructGet16U => {
                            let value = fields!(op.b)[usize::from(op.c)] & 0xffff;
                            set(slots, op.a, value);
                        }
                        Code::StructGet128 => {
                            let fields = fields!(op.b);
                            let (low, high) = (fields[usize::from(op.c)], fields[usize::from(op.c) + 1]);
                            set_128(slots, op.a, u128::from(low) | u128::from(high) << 64);
                        }
                        Code::StructSet => {
                            let value = get(slots, op.b);
                            fields!(op.a)[usize::from(op.c)] = value;
                        }
                        Code::StructSet128 => {
                            let (low, high) = (get(slots, op.b), get(slots, op.b.wrapping_add(1)));
                            let fields = fields!(op.a);
                            fields[usize::from(op.c)] = low;
                            fields[usize::from(op.c) + 1] = high;
                        }
                        Code::ArrayGet | Code::ArrayGetS => {
                            let index = get(slots, op.c) as u32;
                            let size = extra!().a;
                            let bytes = &**elements!(op.b).0;
                            let value = unwrap!(aggregate::element(bytes, index, size));
                            match size {
                                16 => set_128(slots, op.a, value),
                                1 if op.code == Code::ArrayGetS => {
                                    set(slots, op.a, u64::from(i32::from(value as i8) as u32));
                                }
                                2 if op.code == Code::ArrayGetS => {
                                    set(slots, op.a, u64::from(i32::from(value as i16) as u32));
                                }
                                _ => set(slots, op.a, value as u64),
                            }
                        }
                        Code::ArraySet => {
                            let index = get(slots, op.b) as u32;
                            let size = extra!().a;
                            let value = if size == 16 { get_128(slots, op.c) } else { get(slots, op.c).into() };
                            let bytes = &mut **elements!(op.a).0;
                            unwrap!(aggregate::set_element(bytes, index, size, value));
                        }
                        Code::ArrayLen => {
                            let (bytes, size) = elements!(op.b);
                            let length = bytes.len() as u64 >> size.trailing_zeros();
                            set(slots, op.a, length);
                        }
                        Code::ArrayNew | Code::ArrayNewDefault | Code::ArrayNewFixed if *allocated >= *collect_at => {
                            pc -= 1;
                            exit!(Exit::Collect);
                        }
                        Code::ArrayNewData | Code::ArrayNewElem if *allocated >= *collect_at => {
                            pc -= 1;
                            exit!(Exit::Collect);
                        }

                        // Vectors.
                        Code::VectorUnary => {
                            let value = vector::unary(extra!().a, get_128(slots, op.b));
                            set_128(slots, op.a, value);
                        }
                        Code::VectorBinary => {
                            let value = vector::binary(extra!().a, get_128(slots, op.b), get_128(slots, op.c));
                            set_128(slots, op.a, value);
                        }
                        Code::VectorTernary => {
                            let extra = extra!();
                            let (a, b, c) =
                                (get_128(slots, op.b), get_128(slots, op.c), get_128(slots, extra.b));
                            set_128(slots, op.a, vector::ternary(extra.a, a, b, c));
                        }
                        Code::VectorShift => {
                            let value = vector::shift(extra!().a, get_128(slots, op.b), get(slots, op.c) as u32);
                            set_128(slots, op.a, value);
                        }
                        Code::VectorSplat => {
                            let value = vector::splat(extra!().a, get(slots, op.b));
                            set_128(slots, op.a, value);
                        }
                        Code::VectorExtract => {
                            let extra = extra!();
                            let value = vector::extract(extra.a, get_128(slots, op.b), extra.b);
                            set(slots, op.a, value);
                        }
                        Code::VectorReplace => {
                            let extra = extra!();
                            let vector = get_128(slots, op.b);
                            let value = vector::replace(extra.a, vector, get(slots, op.c), extra.b);
                            set_128(slots, op.a, value);
                        }
                        Code::VectorShuffle => {
                            let (low, middle, high) = (extra!().bits(), extra!().bits(), extra!().bits());
                            let lanes = u128::from(low) | u128::from(middle) << 48 | u128::from(high) << 96;
                            let value = vector::shuffle(get_128(slots, op.b), get_128(slots, op.c), lanes);
                            set_128(slots, op.a, value);
                        }
                        Code::Load128 => {
                            let bytes = unwrap!(bytes_at::<16>(memory, get(slots, op.b), u64::from(op.c)));
                            set_128(slots, op.a, u128::from_le_bytes(bytes));
                        }
                        Code::Store128 => {
                            let value = get_128(slots, op.a).to_le_bytes();
                            *unwrap!(bytes_at_mut::<16>(memory, get(slots, op.b), u64::from(op.c))) = value;
                        }
                        Code::Load128Far | Code::Store128Far | Code::VectorMemory => {
                            pc += unwrap!(access(memory, slots, op, &code[pc..]));
                        }
                        Code::InMemory => {
                            let other = &memories[instance.memories[usize::from(op.a)]].bytes;
                            let op = extra!();
                            if op.code == Code::Atomic {
                                pc -= 1;
                                exit!(Exit::Slow(Op::new(Code::InMemory, code[pc - 1].a, 0, 0)));
                            }
                            // The same memory may be there more than once.
                            pc += if Rc::ptr_eq(other, &instance.memory) {
                                unwrap!(access(memory, slots, op, &code[pc..]))
                            } else {
                                unwrap!(access(&mut other.borrow_mut(), slots, op, &code[pc..]))
                            };
                        }

                        Code::Add128 => {
                            let value = get_128(slots, op.a);
                            let other = get_128(slots, op.a.wrapping_add(2));
                            set_128(slots, op.a, value.wrapping_add(other));
                        }
                        Code::Sub128 => {
                            let value = get_128(slots, op.a);
                            let other = get_128(slots, op.a.wrapping_add(2));
                            set_128(slots, op.a, value.wrapping_sub(other));
                        }
                        Code::MulWideS => {
                            let value = i128::from(get(slots, op.a) as i64);
                            let other = i128::from(get(slots, op.a.wrapping_add(1)) as i64);
                            set_128(slots, op.a, value.wrapping_mul(other) as u128);
                        }
                        Code::MulWideU => {
                            let value = u128::from(get(slots, op.a));
                            let other = u128::from(get(slots, op.a.wrapping_add(1)));
                            set_128(slots, op.a, value.wrapping_mul(other));
                        }

                        Code::MemorySize
                        | Code::MemoryGrow
                        | Code::MemoryFill
                        | Code::MemoryCopy
                        | Code::MemoryInit
                        | Code::DataDrop
                        | Code::TableSize
                        | Code::TableGrow
                        | Code::TableFill
                        | Code::TableCopy
                        | Code::TableInit
                        | Code::ElemDrop
                        | Code::ArrayNew
                        | Code::ArrayNewDefault
                        | Code::ArrayNewFixed
                        | Code::ArrayNewData
                        | Code::ArrayNewElem
                        | Code::ArrayFill
                        | Code::ArrayCopy
                        | Code::ArrayInitData
                        | Code::ArrayInitElem
                        | Code::Throw
                        | Code::Atomic => exit!(Exit::Slow(op)),
                    }
                }
            }
        }

        /// Loads or stores in any memory. Returns how many extra words the
        /// operation has.
        #[inline(never)]
        fn access(memory: &mut [u8], slots: &mut [u64; WINDOW], op: Op, extra: &[Op]) -> Result<usize, Trap> {
            let address = get(slots, op.b);
            let near = u64::from(op.c);
            match op.code {
                $(Code::$load => {
                    let $x6 = bytes_at::<$n6>(memory, address, near)?;
                    set(slots, op.a, $b6);
                    return Ok(0);
                }
                Code::$load_far => {
                    let $x6 = bytes_at::<$n6>(memory, address, extra[0].bits())?;
                    set(slots, op.a, $b6);
                })*
                $(Code::$store => {
                    *bytes_at_mut::<$n7>(memory, address, near)? = low_bytes(get(slots, op.a));
                    return Ok(0);
                }
                Code::$store_far => {
                    *bytes_at_mut::<$n7>(memory, address, extra[0].bits())? = low_bytes(get(slots, op.a));
                })*
                Code::Load128 | Code::Load128Far => {
                    let is_near = op.code == Code::Load128;
                    let offset = if is_near { near } else { extra[0].bits() };
                    set_128(slots, op.a, u128::from_le_bytes(bytes_at(memory, address, offset)?));
                    return Ok(usize::from(!is_near));
                }
                Code::Store128 | Code::Store128Far => {
                    let is_near = op.code == Code::Store128;
                    let offset = if is_near { near } else { extra[0].bits() };
                    *bytes_at_mut(memory, address, offset)? = get_128(slots, op.a).to_le_bytes();
                    return Ok(usize::from(!is_near));
                }
                _ => {
                    vector::access(memory, slots, op, extra[0], extra[1].bits())?;
                    return Ok(2);
                }
            }
            Ok(1)
        }
    };
}
numeric_ops!(define_execute);

impl Store {
    /// Runs until the host has something to do.
    pub(super) fn run(&mut self) -> Outcome {
        loop {
            if self.current.pc == Frame::OUTSIDE.pc {
                self.end();
                return Outcome::Done;
            }
            let instance = Rc::clone(&self.instances[self.current.instance]);
            let exit = {
                let mut memory = instance.memory.borrow_mut();
                self.execute(&instance, &mut memory)
            };
            match exit {
                Exit::Done | Exit::Switch => {}
                Exit::Slow(op) => match self.slow(&instance, op) {
                    Ok(None) => {}
                    Ok(Some(outcome)) => return outcome,
                    Err(trap) => return self.fail(trap),
                },
                Exit::Host(function, window) => {
                    let func = Func(function);
                    let Some(id) = self.host_id(func) else { continue };
                    self.wait_for_host(func, window);
                    return Outcome::Call { func, id };
                }
                Exit::Throw(exception) => {
                    if !self.unwind(exception) {
                        return Outcome::Exception(exception);
                    }
                }
                Exit::Trap(trap) => return self.fail(trap),
                Exit::Interrupt => {
                    self.fuel = FUEL;
                    self.top = self.frame_end();
                    return Outcome::Interrupt;
                }
                Exit::Collect => {
                    self.top = self.frame_end();
                    return Outcome::Collect;
                }
            }
        }
    }

    /// Does what the loop cannot, for which nothing may be borrowed.
    #[inline(never)]
    fn slow(&mut self, instance: &Shared, op: Op) -> Result<Option<Outcome>, Trap> {
        match op.code {
            Code::Throw => {
                let tag = instance.tags[op.number() as usize];
                let count = self.types.func(self.tags[tag]).map_or(0, |ty| crate::types::slots(&ty.params));
                let start = self.current.base as usize + usize::from(op.a);
                let values = self.stack[start..start + count].to_vec();
                let exception = self.new_exception(crate::store::Tag(tag), &values).to_bits();
                if !self.unwind(exception) {
                    return Ok(Some(Outcome::Exception(exception)));
                }
            }
            Code::Atomic => return self.atomic(instance, 0, op),
            Code::InMemory => {
                let next = self.extra(instance);
                return self.atomic(instance, usize::from(op.a), next);
            }
            Code::ArrayNew
            | Code::ArrayNewDefault
            | Code::ArrayNewFixed
            | Code::ArrayNewData
            | Code::ArrayNewElem
            | Code::ArrayFill
            | Code::ArrayCopy
            | Code::ArrayInitData
            | Code::ArrayInitElem => self.array(instance, op)?,
            _ => self.bulk(instance, op)?,
        }
        Ok(None)
    }

    /// The next extra word of an operation.
    pub(super) fn extra(&mut self, instance: &Shared) -> Op {
        let op = instance.module.code[self.current.pc as usize];
        self.current.pc += 1;
        op
    }

    /// Reads a slot of the current function.
    pub(super) fn slot(&self, slot: u16) -> u64 {
        self.stack[self.current.base as usize + usize::from(slot)]
    }

    pub(super) fn set_slot(&mut self, slot: u16, value: u64) {
        self.stack[self.current.base as usize + usize::from(slot)] = value;
    }
}
