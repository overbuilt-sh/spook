//! Running code: <https://webassembly.github.io/spec/core/exec/index.html>
//!
//! The interpreter never calls the host. It stops with an [`Outcome`] that
//! says what the host has to do, and goes on from there after. So nothing is
//! borrowed while scripts run, and they may call back into the store.

mod aggregate;
mod atomic;
mod bulk;
mod interpret;
mod suspend;
mod unwind;
mod vector;

use std::fmt;
use std::rc::Rc;

pub use suspend::Suspension;

use crate::store::{Func, FunctionKind, InstanceId, Ref, Store, Value};
use crate::types::slots;

/// Slots of all frames together.
const STACK_SLOTS: usize = 1 << 20;
/// Any slot that an operation can name.
pub(crate) const WINDOW: usize = 1 << 16;
/// Calls within calls, in the store.
const MOST_FRAMES: usize = 40_000;
/// Taken branches and calls between two times that the host may interrupt.
pub(crate) const FUEL: u32 = 1 << 20;

/// What ends the execution of a function without a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    Unreachable,
    DivideByZero,
    IntegerOverflow,
    InvalidConversion,
    OutOfBoundsMemory,
    OutOfBoundsTable,
    OutOfBoundsArray,
    UndefinedElement,
    UninitializedElement,
    IndirectCallType,
    NullReference,
    NullFunctionReference,
    NullStructReference,
    NullArrayReference,
    NullI31Reference,
    NullExceptionReference,
    CastFailure,
    ArrayTooLarge,
    UnalignedAtomic,
    ExpectedSharedMemory,
    /// The host cannot wait on this thread.
    CannotWait,
    /// Too many calls are within each other. Scripts get another error for it.
    StackOverflow,
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable => "unreachable",
            Self::DivideByZero => "integer divide by zero",
            Self::IntegerOverflow => "integer overflow",
            Self::InvalidConversion => "invalid conversion to integer",
            Self::OutOfBoundsMemory => "out of bounds memory access",
            Self::OutOfBoundsTable => "out of bounds table access",
            Self::OutOfBoundsArray => "out of bounds array access",
            Self::UndefinedElement => "undefined element",
            Self::UninitializedElement => "uninitialized element",
            Self::IndirectCallType => "indirect call type mismatch",
            Self::NullReference => "null reference",
            Self::NullFunctionReference => "null function reference",
            Self::NullStructReference => "null structure reference",
            Self::NullArrayReference => "null array reference",
            Self::NullI31Reference => "null i31 reference",
            Self::NullExceptionReference => "null exception reference",
            Self::CastFailure => "cast failure",
            Self::ArrayTooLarge => "requested new array is too large",
            Self::UnalignedAtomic => "unaligned atomic",
            Self::ExpectedSharedMemory => "expected shared memory",
            Self::CannotWait => "this thread is not allowed to wait",
            Self::StackOverflow => "call stack exhausted",
        })
    }
}

impl std::error::Error for Trap {}

/// Where a function goes on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub pc: u32,
    pub base: u32,
    pub instance: u32,
}

impl Frame {
    /// Where the host called.
    pub const OUTSIDE: Self = Self { pc: u32::MAX, base: 0, instance: u32::MAX };
}

/// A call from the host that has not returned.
#[derive(Debug)]
pub(crate) struct Activation {
    /// What called the host, if anything did.
    pub caller: Frame,
    /// How many frames there were before.
    frames: usize,
    /// What `top` was before, which is where the results go.
    top: usize,
    /// Where results of the function of the host that it waits for go.
    window: usize,
}

/// Why the interpreter stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The function returned [`Store::results`].
    Done,
    /// A function of the host is to be called with [`Store::arguments`], and
    /// then [`Store::finish_call`], [`Store::throw`] or [`Store::abandon`].
    Call { func: Func, id: u64 },
    /// A thread is to wait, or others are to be woken up. The answer goes to
    /// [`Store::finish_call`].
    Atomic(AtomicWait),
    /// It is a good time to look for garbage, which has to include
    /// [`Store::sweep`]. [`Store::resume`] goes on.
    Collect,
    /// A lot of code ran, so the host may want to do something else, or stop.
    /// [`Store::resume`] goes on.
    Interrupt,
    /// The activation is over.
    Trap(Trap),
    /// The activation is over, with an exception that nothing caught.
    Exception(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtomicWait {
    pub memory: crate::store::Memory,
    pub address: u64,
    pub kind: AtomicKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicKind {
    /// Wake up so many that wait.
    Notify(u32),
    /// Wait for so many nanoseconds, or for ever if negative. That the value
    /// in memory is as expected was checked.
    Wait(i64),
}

impl Store {
    /// Starts to call a function with the slots of its arguments. The caller
    /// has to end what this starts by calling [`Self::resume`] and the others
    /// until an outcome says that it is over, or by [`Self::abandon`].
    pub fn call(&mut self, func: Func, arguments: &[u64]) -> Outcome {
        self.start();
        let window = self.top;
        if window > STACK_SLOTS {
            return self.fail(Trap::StackOverflow);
        }
        self.stack[window..window + arguments.len()].copy_from_slice(arguments);
        self.top += arguments.len();
        match self.functions[func.0].kind {
            FunctionKind::Host(id) => {
                self.wait_for_host(func, window);
                Outcome::Call { func, id }
            }
            FunctionKind::Defined { instance, body } => {
                self.frames.push(Frame { base: window as u32, ..Frame::OUTSIDE });
                self.enter(instance, body, window);
                self.run()
            }
        }
    }

    fn start(&mut self) {
        if self.stack.is_empty() {
            // Straight from the system, so that only what is used costs memory.
            self.stack = vec![0; STACK_SLOTS + 2 * WINDOW];
        }
        let (frames, top) = (self.frames.len(), self.top);
        self.activations.push(Activation { caller: self.current, frames, top, window: top });
        self.current = Frame { base: top as u32, ..Frame::OUTSIDE };
    }

    /// Makes a function current.
    fn enter(&mut self, instance: u32, body: u32, base: usize) {
        let body = self.instances[instance].module.bodies[body as usize];
        self.stack[base + body.params as usize..base + body.locals.max(body.params) as usize].fill(0);
        self.current = Frame { pc: body.entry, base: base as u32, instance };
    }

    pub(crate) fn run_constant(&mut self, instance: u32, body: u32) -> Result<Value, Trap> {
        self.start();
        let base = self.top;
        if base > STACK_SLOTS {
            self.end();
            return Err(Trap::StackOverflow);
        }
        self.frames.push(Frame { base: base as u32, ..Frame::OUTSIDE });
        self.enter(instance, body, base);
        // The instance is not safe from collections yet.
        let collect_at = std::mem::replace(&mut self.collect_at, usize::MAX);
        let outcome = loop {
            match self.run() {
                Outcome::Interrupt => {}
                outcome => break outcome,
            }
        };
        self.collect_at = collect_at;
        match outcome {
            Outcome::Trap(trap) => Err(trap),
            _ => Ok([self.stack[base], self.stack[base + 1]]),
        }
    }

    /// Ends the innermost activation.
    fn end(&mut self) {
        if let Some(activation) = self.activations.pop() {
            self.frames.truncate(activation.frames);
            self.current = activation.caller;
            self.top = activation.top;
        }
    }

    fn fail(&mut self, trap: Trap) -> Outcome {
        self.end();
        Outcome::Trap(trap)
    }

    /// Goes on after [`Outcome::Collect`] and [`Outcome::Interrupt`].
    pub fn resume(&mut self) -> Outcome {
        self.run()
    }

    fn wait_for_host(&mut self, func: Func, window: usize) {
        let ty = self.func_type(func);
        self.top = window + slots(&ty.params).max(slots(&ty.results));
        self.set_window(window);
    }

    fn set_window(&mut self, window: usize) {
        if let Some(activation) = self.activations.last_mut() {
            activation.window = window;
        }
    }

    fn window(&self) -> usize {
        self.activations.last().map_or(0, |activation| activation.window)
    }

    /// The slots of the arguments that a function of the host is called with.
    pub fn arguments(&self, func: Func) -> &[u64] {
        &self.stack[self.window()..][..slots(&self.func_type(func).params)]
    }

    /// Returns from a function of the host.
    pub fn finish_call(&mut self, results: &[u64]) -> Outcome {
        let window = self.window();
        self.stack[window..window + results.len()].copy_from_slice(results);
        self.run()
    }

    /// Throws an exception where the host was called, or where it was asked
    /// whether to go on.
    pub fn throw(&mut self, exception: u64) -> Outcome {
        if self.unwind(exception) { self.run() } else { Outcome::Exception(exception) }
    }

    /// Ends the activation, as the host does not want to go on.
    pub fn abandon(&mut self) {
        self.end();
    }

    /// The slots that the function which just returned left. They are there
    /// until the next call.
    pub fn results(&self, count: usize) -> &[u64] {
        &self.stack[self.top..][..count]
    }

    /// The number of the first slot after those of the current function.
    fn frame_end(&self) -> usize {
        let Some(instance) = self.instances.get(self.current.instance) else { return self.top };
        let module = &instance.module;
        let functions = module.functions.len() - module.imported.functions;
        let (bodies, constants) = module.bodies.split_at(functions);
        let pc = self.current.pc;
        let bodies = if bodies.first().is_some_and(|body| pc >= body.entry) { bodies } else { constants };
        let slots = match bodies.partition_point(|body| body.entry <= pc) {
            0 => 0,
            index => bodies[index - 1].slots,
        };
        self.current.base as usize + slots as usize
    }

    /// The instance whose code called the host, if any did.
    pub fn calling_instance(&self) -> Option<InstanceId> {
        let instance = self.current.instance;
        (instance != u32::MAX).then_some(InstanceId(instance))
    }
}

/// The function that a reference is to.
#[inline(always)]
fn callee(bits: u64) -> Result<u32, Trap> {
    Ref::func(bits).ok_or(Trap::NullFunctionReference)
}

type Shared = Rc<crate::store::Instance>;
