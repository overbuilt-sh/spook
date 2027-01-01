//! The virtual machine: runs bytecode and implements the semantics that the
//! interpreter and the built-ins share.

mod call;
mod convert;
mod coroutine;
pub(crate) mod decorator;
mod embed;
mod error;
mod eval;
mod frames;
mod function;
mod host_module;
mod interpreter;
mod iterator;
mod jobs;
mod module;
mod names;
mod object;
mod operator;
mod property;
mod rare;
mod realm;
mod scope;
mod sites;

use frames::Frames;
use std::any::Any;
use std::collections::VecDeque;
use std::rc::Rc;

pub use call::{Call, NativeFunction};
pub use coroutine::SavedFrame;
pub use embed::{Persistent, Shape};
pub use error::{Error, JsResult};
pub(crate) use error::{ErrorKind, with_title};
pub(crate) use eval::DynamicFunction;
pub(crate) use iterator::IteratorRecord;
pub(crate) use jobs::Job;
pub use module::{ModuleGraph, ModuleId};
pub(crate) use names::Names;
pub(crate) use object::{Descriptor, PreferredType};
pub(crate) use operator::{power, wrap_bigint};
pub use property::{Property, Slot};
pub(crate) use realm::{Intrinsics, Lexical, Realm, RealmStatus};

use self::sites::SharedSites;
use crate::compiler::Code;
use crate::heap::{EnvironmentId, Flags, Heap, Kind, Marker, ObjectId, Trace};
use crate::host::{CodeGuard, Hooks};
use crate::stack::StackLimit;
use crate::string::JsString;
use crate::value::{Packed, Value, pack};

/// What a runtime may use. Exceeding the stack throws a `RangeError`;
/// exceeding the heap terminates the script.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub heap_bytes: usize,
    /// Native stack for nested calls between scripts and built-ins.
    pub native_stack_bytes: usize,
    /// Nested script calls.
    pub frames: usize,
    /// Whether `Atomics.wait` may block the thread.
    pub can_block: bool,
    /// Whether scripts may call `import()`.
    pub can_import: bool,
    /// Collect at every n-th opportunity, to find missing roots. 0 is off.
    pub stress_gc: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            heap_bytes: 2 << 30,
            native_stack_bytes: 1 << 20,
            frames: 10_000,
            can_block: false,
            can_import: true,
            stress_gc: 0,
        }
    }
}

/// Where something waits for `Atomics.notify`.
#[derive(Debug)]
pub(crate) enum Wait {
    Shared(crate::heap::Waiting),
    /// At a position in memory that no other thread can use.
    Local(crate::heap::SharedBytes, usize),
}

impl Wait {
    pub fn is_woken(&self) -> bool {
        matches!(self, Self::Shared(waiting) if waiting.is_woken())
    }
}

/// A promise of `Atomics.waitAsync`.
#[derive(Debug)]
pub(crate) struct AsyncWaiter {
    pub wait: Wait,
    /// `None` waits for ever.
    pub end: Option<std::time::Instant>,
    pub promise: ObjectId,
}

/// Values the operand stack may hold.
const MAX_STACK: usize = 4 << 20;
/// How often a running script looks whether it should stop.
const TICKS: u32 = 10_000;
/// The least for a collection that nobody waits for.
const MIN_QUIET_COLLECT: usize = 4 << 20;
/// Everything is looked at again once this much more has survived, or as much as
/// there was, up to a limit, or half of what there was.
const MIN_COLLECT: usize = 16 << 20;
const MOST_DOUBLED: usize = 32 << 20;
/// Collects what is new after this many bytes. That takes a few milliseconds.
const YOUNG: usize = 4 << 20;
/// The same after this many new bytes, or as many as there were, even if little
/// of it survived: names and shapes only go then.
const MOST_YOUNG: usize = 256 << 20;

/// An exception handler of a running function.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Handler {
    target: u32,
    /// Operand stack height, from the frame's base.
    height: u32,
    environment: Option<EnvironmentId>,
}

/// A running function.
#[derive(Debug)]
pub(crate) struct Frame {
    pub code: Rc<Code>,
    pub pc: usize,
    /// Where its registers start on the stack: the function, `this` and then the
    /// locals. Nearly every instruction counts from here.
    pub registers: usize,
    pub environment: Option<EnvironmentId>,
    pub new_target: Packed,
    /// All arguments, if the function needs more than its parameters.
    pub arguments: Vec<Packed>,
    pub handlers: Vec<Handler>,
    /// The generator or async function this is a part of.
    pub coroutine: Option<ObjectId>,
    /// The realm to go back to. As large as the rest, see `Handle`.
    pub caller_realm: usize,
}

impl Frame {
    pub fn is_construct(&self) -> bool {
        !self.new_target.is_undefined()
    }
}

/// Gives a buffer over memory of the host's another length.
pub(crate) type Resizer = fn(&mut Vm, ObjectId, usize) -> JsResult<()>;

/// A JavaScript runtime: a heap, one or more global objects, and a job queue.
///
/// Not thread-safe: it stays on the thread that made it.
pub struct Vm {
    pub(crate) heap: Heap,
    pub(crate) names: Names,
    pub(crate) stack: Vec<Packed>,
    pub(crate) frames: Frames,
    pub(crate) realms: Vec<Realm>,
    /// The realm of the running function.
    pub(crate) realm: u32,
    /// The realm that called the native function that is running.
    pub(crate) caller: u32,
    /// The realm of the script or callback that the host runs, if it is no job.
    pub(crate) entry: Option<u32>,
    /// Realms that the host comes back to.
    pub(crate) outer_realms: Vec<u32>,
    pub(crate) jobs: VecDeque<(Job, Option<ObjectId>)>,
    job_contexts: Vec<Option<ObjectId>>,
    pub(crate) modules: module::Modules,
    /// Values the host holds on to.
    pub(crate) persistent: Vec<Option<Value>>,
    pub(crate) free_persistent: Vec<u32>,
    /// Whether the last exception that left a function was from muted code.
    pub(crate) was_muted: bool,
    /// The code that threw it, and where in there.
    pub(crate) thrown_at: Option<(Rc<Code>, usize)>,
    /// That exception, only to compare it, as nothing keeps it.
    pub(crate) last_thrown: Option<Value>,
    /// Rejected promises that nobody handles, until reported.
    pub(crate) rejections: Vec<(ObjectId, u32)>,
    /// Those that were reported, which this does not keep.
    pub(crate) reported: Vec<(ObjectId, u32)>,
    pub(crate) hooks: Box<dyn Hooks>,
    /// Whatever the host wants its native functions to reach.
    pub(crate) host_data: Option<Box<dyn Any>>,
    pub(crate) code_guard: Option<CodeGuard>,
    pub(crate) limits: Limits,
    pub(crate) native_stack: StackLimit,
    /// Calls from the host that are in progress.
    entries: u32,
    ticks: u32,
    collections: u32,
    collect_at: usize,
    is_at_rest: bool,
    collect_fully_at: usize,
    /// Whether a realm was released since everything was last looked at.
    has_lost_realm: bool,
    /// Compiled or changed since the last collection, maybe for old functions.
    pub(crate) new_code: Vec<Rc<Code>>,
    stress: u32,
    terminated: bool,
    /// The realm and the functions that ran when that happened.
    stopped_at: Option<(u32, String)>,
    /// Whether that was because of memory, for whoever asks.
    ran_out: bool,
    pub(crate) waiters: Vec<AsyncWaiter>,
    pub(crate) waker: Option<crate::heap::Waker>,
    /// Objects being converted to strings by `join`, to stop at cycles.
    pub(crate) joining: Vec<ObjectId>,
    /// Where properties were read, and where they were written.
    loads: SharedSites,
    stores: SharedSites,
    pub(crate) intl: crate::intl::Defaults,
    /// Resizes buffers over memory of the host's.
    pub(crate) resizer: Option<Resizer>,
}

impl Vm {
    pub fn new(hooks: Box<dyn Hooks>, limits: Limits) -> Self {
        let mut heap = Heap::new();
        let names = Names::new(&mut heap);
        let mut vm = Self {
            heap,
            names,
            stack: Vec::with_capacity(1024),
            frames: Frames::default(),
            realms: Vec::new(),
            realm: 0,
            caller: 0,
            entry: None,
            outer_realms: Vec::new(),
            jobs: VecDeque::new(),
            job_contexts: Vec::new(),
            modules: module::Modules::default(),
            persistent: Vec::new(),
            free_persistent: Vec::new(),
            was_muted: false,
            thrown_at: None,
            last_thrown: None,
            rejections: Vec::new(),
            reported: Vec::new(),
            hooks,
            host_data: None,
            code_guard: None,
            limits,
            native_stack: StackLimit::new(limits.native_stack_bytes),
            entries: 0,
            ticks: TICKS,
            collections: 0,
            is_at_rest: false,
            collect_at: YOUNG,
            collect_fully_at: MIN_COLLECT,
            has_lost_realm: false,
            new_code: Vec::new(),
            stress: 0,
            terminated: false,
            stopped_at: None,
            ran_out: false,
            waiters: Vec::new(),
            waker: None,
            joining: Vec::new(),
            loads: SharedSites::new(),
            stores: SharedSites::new(),
            intl: crate::intl::Defaults::default(),
            resizer: None,
        };
        vm.create_realm();
        vm
    }

    /// Adds a realm with fresh built-ins. Returns its index.
    pub fn create_realm(&mut self) -> u32 {
        let outer = self.realm;
        let free = self.realms.iter().position(|realm| realm.status == RealmStatus::Gone);
        let index = free.unwrap_or(self.realms.len());
        if index == self.realms.len() {
            self.realms.push(Realm::new());
        } else {
            self.realms[index] = Realm::new();
        }
        self.realm = index as u32;
        crate::builtins::set_up_realm(self);
        std::mem::replace(&mut self.realm, outer)
    }

    /// Says that a realm is only needed as long as anything uses its functions.
    /// Its index may then come back from `create_realm`.
    pub fn release_realm(&mut self, realm: u32) {
        self.realms[realm as usize].status = RealmStatus::Released;
        self.has_lost_realm = true;
    }

    /// Keeps something of the host's as long as the current realm.
    pub fn set_realm_data(&mut self, data: std::rc::Rc<dyn crate::host::HostData>) {
        self.realms[self.realm as usize].host.0 = Some(data);
    }

    #[inline]
    pub(crate) fn intrinsics(&self) -> &Intrinsics {
        &self.realms[self.realm as usize].intrinsics
    }

    pub(crate) fn intrinsics_mut(&mut self) -> &mut Intrinsics {
        &mut self.realms[self.realm as usize].intrinsics
    }

    /// The global object of the current realm.
    pub fn global(&self) -> ObjectId {
        self.realms[self.realm as usize].global
    }

    /// Runs `f` as an entry from the host, which is where native stack use is measured from.
    pub(crate) fn enter<T>(&mut self, f: impl FnOnce(&mut Self) -> JsResult<T>) -> JsResult<T> {
        if self.entries == 0 {
            self.native_stack = StackLimit::new(self.limits.native_stack_bytes);
            self.terminated = false;
        }
        self.entries += 1;
        let result = f(self);
        self.entries -= 1;
        result
    }

    pub(crate) fn check_native_stack(&mut self) -> JsResult<()> {
        if self.native_stack.is_exceeded() {
            return self.throw_range("Maximum call stack size exceeded");
        }
        Ok(())
    }

    /// Counts work done. Every loop that a script can make long has to call this.
    #[inline]
    pub(crate) fn tick(&mut self) -> JsResult<()> {
        self.ticks -= 1;
        if self.ticks == 0 { self.check_interrupt() } else { Ok(()) }
    }

    #[cold]
    pub(crate) fn check_interrupt(&mut self) -> JsResult<()> {
        self.ticks = TICKS;
        if self.heap.live + self.heap.allocated > self.limits.heap_bytes.saturating_mul(2) {
            self.run_out();
        }
        let was_terminated = self.terminated;
        self.terminated |= self.hooks.should_interrupt();
        if self.terminated {
            if !was_terminated {
                self.stopped_at = Some((self.current_realm(), self.stack_trace()));
            }
            self.ticks = 1;
            return Err(Error::Terminated);
        }
        Ok(())
    }

    /// The realm in which a script had to stop, and the functions that ran,
    /// innermost first, one per line. Only tells once.
    pub fn take_stopped_at(&mut self) -> Option<(u32, String)> {
        self.stopped_at.take()
    }

    /// Whether the running script takes too long.
    pub fn should_stop(&mut self) -> bool {
        self.hooks.should_interrupt()
    }

    fn run_out(&mut self) {
        if !self.terminated {
            self.stopped_at = Some((self.current_realm(), self.stack_trace()));
        }
        self.terminated = true;
        self.ran_out = true;
    }

    /// Whether a script was stopped since this was last asked because it had
    /// no memory left. Scripts cannot catch that, so the host has to tell.
    pub fn take_ran_out(&mut self) -> bool {
        std::mem::take(&mut self.ran_out)
    }

    /// Makes the running script stop as soon as possible.
    pub fn terminate(&mut self) -> Error {
        self.terminated = true;
        self.ticks = 1;
        Error::Terminated
    }

    // Collection.

    #[inline]
    pub(crate) fn should_collect(&self) -> bool {
        self.heap.allocated >= self.collect_at || self.limits.stress_gc > 0
    }

    /// Collects if it is time. All values in use must be on the stack, in
    /// `Heap::recent` or otherwise reachable.
    pub(crate) fn safe_point(&mut self) -> JsResult<()> {
        if self.limits.stress_gc > 0 && self.heap.allocated < self.collect_at {
            self.stress += 1;
            if !self.stress.is_multiple_of(self.limits.stress_gc) {
                return Ok(());
            }
        }
        let is_full = if let Some(round) = self.stress.checked_div(self.limits.stress_gc) {
            round.is_multiple_of(4)
        } else {
            let since_full = self.heap.since_full + self.heap.allocated;
            self.heap.live + self.heap.allocated >= self.collect_fully_at
                || since_full >= MOST_YOUNG.max(self.heap.live)
                || self.heap.live + since_full > self.limits.heap_bytes
        };
        if !is_full {
            self.collect_young();
        }
        if is_full {
            self.collect();
        }
        if self.heap.live > self.limits.heap_bytes {
            self.run_out();
            return Err(self.terminate());
        }
        Ok(())
    }

    /// About how many bytes the heap has, with garbage.
    pub fn memory(&self) -> usize {
        self.heap.live + self.heap.allocated
    }

    /// Whether enough was allocated since the last collection for another one
    /// while there is nothing else to do.
    pub fn has_much_new(&self) -> bool {
        self.heap.since_full + self.heap.allocated >= MIN_QUIET_COLLECT.max(self.heap.live / 8)
    }

    /// Frees all unreachable memory.
    pub fn collect_garbage(&mut self) {
        if self.entries == 0 {
            self.heap.recent.clear();
        }
        self.collect();
    }

    /// Whether [`Self::collect_garbage`] is worth its pause while the host waits
    /// for something, as a realm was released. The host may keep far more for
    /// one than is counted here, and only looking at everything frees it.
    pub fn has_lost_much(&self) -> bool {
        self.has_lost_realm && self.entries == 0 && self.has_much_new()
    }

    /// Like [`Self::collect_garbage`], for when nothing is going to happen soon:
    /// syntax trees go as well, even if functions were compiled from them lately.
    /// One that is needed after all is parsed again alone.
    pub fn collect_at_rest(&mut self) {
        self.is_at_rest = true;
        self.collect_garbage();
        self.is_at_rest = false;
    }

    /// Frees what came since the last collection and is not needed any more.
    fn collect_young(&mut self) {
        self.collections = self.collections.wrapping_add(1).max(1);
        let Self {
            heap,
            stack,
            frames,
            realms,
            jobs,
            job_contexts,
            modules,
            persistent,
            rejections,
            joining,
            waiters,
            hooks,
            new_code,
            ..
        } = self;
        frames.trim();
        let looked_at = heap.collect_young(self.collections, |m| {
            m.packed(stack);
            frames.iter().for_each(|f| f.trace(m));
            for (index, realm) in realms.iter().enumerate().filter(|(_, r)| r.status != RealmStatus::Gone) {
                realm.trace(m);
                modules.trace(index as u32, m);
            }
            jobs.iter().for_each(|(job, context)| {
                job.trace(m);
                context.iter().for_each(|id| m.object(*id));
            });
            job_contexts.iter().flatten().for_each(|id| m.object(*id));
            persistent.iter().flatten().for_each(|v| m.value(*v));
            rejections.iter().map(|(p, _)| p).chain(joining.iter()).for_each(|p| m.object(*p));
            waiters.iter().for_each(|w| m.object(w.promise));
            hooks.trace_roots(&mut crate::host::Tracer(m));
            new_code.iter().for_each(|code| m.code(code));
        });
        new_code.clear();
        let objects = &self.heap.objects;
        self.hooks.collected(&|object| objects.contains(object));
        self.reported.retain(|(promise, _)| objects.contains(*promise));
        // Large things that change all the time must not be looked at too often.
        self.collect_at = YOUNG.max(looked_at / 2);
    }

    fn collect(&mut self) {
        self.collections = self.collections.wrapping_add(1).max(1);
        let Self {
            heap,
            stack,
            frames,
            realms,
            realm: current,
            outer_realms,
            jobs,
            job_contexts,
            modules,
            persistent,
            rejections,
            is_at_rest,
            names,
            joining,
            waiters,
            hooks,
            ..
        } = self;
        frames.trim();
        let mut released: Vec<u32> = Vec::new();
        let registries = heap.collect(self.collections, |m| {
            m.is_at_rest = *is_at_rest;
            m.packed(stack);
            frames.iter().for_each(|f| f.trace(m));
            for (index, realm) in realms.iter().enumerate().filter(|(_, r)| r.status == RealmStatus::Kept) {
                realm.trace(m);
                modules.trace(index as u32, m);
            }
            jobs.iter().for_each(|(job, context)| {
                job.trace(m);
                context.iter().for_each(|id| m.object(*id));
            });
            job_contexts.iter().flatten().for_each(|id| m.object(*id));
            persistent.iter().flatten().for_each(|v| m.value(*v));
            rejections.iter().map(|(p, _)| p).chain(joining.iter()).for_each(|p| m.object(*p));
            waiters.iter().for_each(|w| m.object(w.promise));
            names.all().into_iter().for_each(|n| m.atom(n));
            hooks.trace_roots(&mut crate::host::Tracer(m));
            // The others stay if anything uses them.
            released = (0..realms.len() as u32)
                .filter(|index| realms[*index as usize].status == RealmStatus::Released)
                .collect();
            loop {
                m.drain();
                let is_used =
                    |index: &u32| index == current || outer_realms.contains(index) || m.uses_realm(*index);
                let Some(used) = released.iter().position(is_used) else { break };
                let index = released.swap_remove(used);
                realms[index as usize].trace(m);
                modules.trace(index, m);
            }
        });
        for index in released {
            self.realms[index as usize] = Realm { status: RealmStatus::Gone, ..Realm::new() };
            self.modules.forget(index);
        }
        self.has_lost_realm = false;
        self.new_code.clear();
        self.loads.clear();
        self.stores.clear();
        let objects = &self.heap.objects;
        self.hooks.collected(&|object| objects.contains(object));
        self.reported.retain(|(promise, _)| objects.contains(*promise));
        self.collect_at = YOUNG;
        self.collect_fully_at =
            self.heap.live + MIN_COLLECT.max(self.heap.live.min(MOST_DOUBLED)).max(self.heap.live / 2);
        for registry in registries {
            self.jobs.push_back((Job::Finalize(registry), None));
        }
    }

    // Making values.

    pub fn new_string(&mut self, text: &str) -> Value {
        Value::String(self.heap.new_string(JsString::from(text)))
    }

    pub fn new_js_string(&mut self, text: JsString) -> Value {
        Value::String(self.heap.new_string(text))
    }

    /// An empty object, like `{}`.
    pub fn new_object(&mut self) -> ObjectId {
        let prototype = self.intrinsics().object_prototype;
        self.heap.new_object(Some(prototype), Kind::Ordinary)
    }

    pub fn new_array(&mut self, values: Vec<Value>) -> ObjectId {
        self.new_packed_array(pack(&values))
    }

    pub(crate) fn new_packed_array(&mut self, values: Vec<Packed>) -> ObjectId {
        let prototype = self.intrinsics().array_prototype;
        self.heap.allocated += values.len() * size_of::<Packed>();
        let length = values.len() as u32;
        let array = self.heap.new_object(Some(prototype), Kind::Array { length, length_writable: true });
        self.heap[array].elements = crate::heap::Elements::from_vec(values);
        array
    }

    /// Adds a plain property to an object that is known to be ordinary.
    pub(crate) fn put_value(&mut self, object: ObjectId, name: &str, value: Value) {
        let key = self.heap.intern(&JsString::from(name));
        self.heap.put(object, key, value, Flags::ALL);
    }
}

impl Trace for Frame {
    fn trace(&self, m: &mut Marker<'_>) {
        m.code(&self.code);
        self.environment.iter().for_each(|e| m.environment(*e));
        m.packed(&[self.new_target]);
        m.packed(&self.arguments);
        self.handlers.iter().filter_map(|h| h.environment).for_each(|e| m.environment(e));
        self.coroutine.iter().for_each(|c| m.object(*c));
    }
}
