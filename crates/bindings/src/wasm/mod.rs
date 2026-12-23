//! <https://webassembly.github.io/spec/js-api/>
//!
//! The engine in `spook-wasm` knows nothing about scripts. Its functions,
//! memories and so on have numbers in a store; [`Machine`] has that store and
//! what connects it to the objects that scripts see. How the two collect
//! garbage together is described in docs/decisions/0007-webassembly.md.

mod address;
mod call;
pub mod esm;
mod exception;
mod function;
mod global;
mod instance;
mod memory;
mod module;
mod namespace;
mod strings;
mod suspend;
mod table;
mod value;

pub use exception::{EXCEPTION, TAG};
pub use global::GLOBAL;
pub use instance::INSTANCE;
pub use memory::{MEMORY, resize};
pub use module::{MODULE, ModuleState};
pub use namespace::install;
pub use suspend::SUSPENDING;
pub use table::TABLE;

use crate::webidl::{Cx, Platform, State};
use spook_js::{Error, HostData, JsResult, ObjectId, Tracer, Value, Vm};
use spook_wasm::{Arena, Func, FuncType, Reached, Store, Tag, ValType};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use strings::Builtin;

/// A function that WebAssembly can call but does not have the code of.
pub struct HostFunction {
    kind: HostKind,
    ty: Rc<FuncType>,
    /// Which import it was made for, which scripts see as its name.
    index: u32,
}

#[derive(Clone, Copy)]
pub enum HostKind {
    Script(Value),
    /// A script that returns a promise to wait for.
    Suspending(Value),
    Builtin(Builtin),
}

/// The WebAssembly side of a world: everything that its modules made.
pub struct Machine {
    store: RefCell<Store>,
    /// Values of scripts that WebAssembly has, by the numbers it knows them by.
    values: RefCell<Arena<Value>>,
    functions: RefCell<Arena<Rc<HostFunction>>>,
    /// For the two above, which are marked and swept along with the store.
    mark: Cell<u32>,
    /// The objects that scripts got for things in the store.
    objects: RefCell<HashMap<Reached, ObjectId>>,
    /// What running natives need although nothing refers to it yet.
    held: RefCell<Vec<Reached>>,
    /// The prototype of functions, by realm.
    prototypes: RefCell<HashMap<u32, ObjectId>>,
    /// Globals that variables of modules follow.
    live: RefCell<Vec<esm::LiveExport>>,
    /// The tag of exceptions that scripts throw.
    script_tag: Cell<Option<Tag>>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            store: RefCell::default(),
            values: RefCell::default(),
            functions: RefCell::default(),
            mark: Cell::new(1),
            objects: RefCell::default(),
            held: RefCell::default(),
            prototypes: RefCell::default(),
            live: RefCell::default(),
            script_tag: Cell::new(None),
        }
    }
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Machine").finish_non_exhaustive()
    }
}

/// How much of something that scripts allocate counts towards the next
/// collection. More would only stop scripts that use a lot of memory.
const MOST_COUNTED: usize = 64 << 20;

fn count(vm: &mut Vm, bytes: usize) {
    vm.add_external_bytes(bytes.min(MOST_COUNTED));
}

impl Machine {
    pub fn set_stress(&self, stress: bool) {
        self.store.borrow_mut().set_stress(stress);
    }

    // Collection.

    /// Marks with `f`, and then whatever scripts have for what that found.
    fn mark(&self, tracer: &mut Tracer, f: impl FnOnce(&mut Store, &mut dyn FnMut(Reached))) {
        let mut found = Vec::new();
        let mut store = self.store.borrow_mut();
        f(&mut store, &mut |reached| found.push(reached));
        tracer.add_bytes(store.take_marked_bytes());
        let (mut values, mut functions) = (self.values.borrow_mut(), self.functions.borrow_mut());
        let (objects, mark) = (self.objects.borrow(), self.mark.get());
        for reached in found {
            match reached {
                Reached::Extern(index) => {
                    if values.mark(index, mark) {
                        tracer.value(values[index]);
                    }
                }
                Reached::Host(id) => {
                    let id = id as u32;
                    if functions.mark(id, mark)
                        && let HostKind::Script(function) | HostKind::Suspending(function) =
                            functions[id].kind
                    {
                        tracer.value(function);
                    }
                }
                other => objects.get(&other).into_iter().for_each(|object| tracer.object(*object)),
            }
        }
    }

    fn trace(&self, reached: Reached, tracer: &mut Tracer) {
        self.mark(tracer, |store, visit| store.mark(reached, visit));
    }

    /// Marks what running code needs.
    pub fn trace_roots(&self, tracer: &mut Tracer) {
        self.mark(tracer, |store, visit| {
            store.mark_stack(visit);
            for reached in self.held.borrow().iter() {
                store.mark(*reached, visit);
            }
            if let Some(tag) = self.script_tag.get() {
                store.mark(Reached::Tag(tag), visit);
            }
        });
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.prototypes.borrow_mut().retain(|_, prototype| is_live(*prototype));
        let mut store = self.store.borrow_mut();
        self.objects.borrow_mut().retain(|reached, _| store.is_marked(*reached));
        store.sweep();
        let mark = self.mark.get();
        self.mark.set(mark.wrapping_add(1).max(1));
        self.values.borrow_mut().sweep(mark, |_| {});
        self.functions.borrow_mut().sweep(mark, |_| {});
    }

    /// Runs `f`. Whatever it holds is needed until it returns.
    fn scope<T>(&self, f: impl FnOnce() -> T) -> T {
        let count = self.held.borrow().len();
        let result = f();
        self.held.borrow_mut().truncate(count);
        result
    }

    fn hold(&self, reached: Reached) {
        self.held.borrow_mut().push(reached);
    }

    // Objects.

    fn object(&self, vm: &mut Vm, reached: Reached) -> Option<Value> {
        let object = self.objects.borrow().get(&reached).copied()?;
        Some(vm.keep(object.into()))
    }

    fn set_object(&self, reached: Reached, object: Value) {
        if let Value::Object(object) = object {
            self.objects.borrow_mut().insert(reached, object);
        }
    }

    fn add_function(&self, vm: &mut Vm, kind: HostKind, ty: FuncType, index: u32) -> u64 {
        count(vm, 128);
        self.functions.borrow_mut().add(Rc::new(HostFunction { kind, ty: Rc::new(ty), index })).into()
    }

    /// <https://webassembly.github.io/spec/js-api/#get-the-javascript-exception-tag>
    fn script_tag(&self) -> Tag {
        self.script_tag.get().unwrap_or_else(|| {
            let tag = self.store.borrow_mut().new_tag(&[ValType::EXTERN]);
            self.script_tag.set(Some(tag));
            tag
        })
    }
}

/// What a function that scripts got from WebAssembly keeps. See [`call`].
struct Exported {
    machine: Rc<Machine>,
    func: Func,
}

impl HostData for Exported {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Func(self.func), tracer);
    }
}

/// Things in the store that something needs before a script gets them.
struct Kept {
    machine: Rc<Machine>,
    things: Vec<Reached>,
}

impl HostData for Kept {
    fn trace(&self, tracer: &mut Tracer) {
        self.things.iter().for_each(|reached| self.machine.trace(*reached, tracer));
    }
}

/// The state of an object of one of the interfaces here, whatever the world.
fn state_of<T: State>(vm: &Vm, value: Value) -> Option<Rc<T>> {
    let state: Rc<dyn Any> = vm.host_object_data::<Platform>(value)?.state.clone();
    state.downcast().ok()
}

fn error(vm: &mut Vm, name: &str, message: &str) -> Error {
    Error::Exception(vm.new_error_named(name, message).into())
}

fn throw<T>(vm: &mut Vm, name: &str, message: &str) -> JsResult<T> {
    Err(error(vm, name, message))
}

/// Whether a call has an argument, even if that is undefined.
fn is_given(cx: &Cx, index: usize) -> bool {
    cx.call.is_some_and(|call| call.len() > index)
}

/// The state of an argument that has to be of an interface.
fn argument<T: State>(cx: &mut Cx, index: usize, interface: &str) -> JsResult<Rc<T>> {
    match state_of(cx.vm, cx.arg(index)) {
        Some(state) => Ok(state),
        None => cx.type_error(&format!("The argument is not a WebAssembly.{interface}")),
    }
}
