//! Calling functions of all kinds.

use super::*;
use crate::compiler::{NESTED_TOO_DEEPLY, compile_function};
use crate::heap::{
    Coroutine, CoroutineKind, CoroutineState, Forwards, Layout, MappedArguments, Native, Slots,
};
use crate::syntax::ast::FunctionKind;
use crate::value::unpack;

/// The most arguments one call can have.
pub(crate) const MAX_ARGUMENTS: usize = 1 << 18;

/// A host function that can hold state of its own.
pub type HostFunction = dyn Fn(&mut Vm, &Call) -> JsResult;

/// A function implemented by the engine or the host.
#[derive(Clone)]
pub enum NativeFunction {
    Pointer(fn(&mut Vm, &Call) -> JsResult),
    Shared(Rc<HostFunction>),
}

/// What a native function was called with. The arguments stay on the VM's
/// stack, so they are safe from collection.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    this: Packed,
    new_target: Packed,
    pub callee: ObjectId,
    first: usize,
    count: usize,
}

impl Call {
    #[inline(always)]
    pub fn this(&self) -> Value {
        self.this.get()
    }

    /// Undefined unless called with `new`.
    #[inline(always)]
    pub fn new_target(&self) -> Value {
        self.new_target.get()
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn is_construct(&self) -> bool {
        !self.new_target.is_undefined()
    }

    /// The argument at `index`, or undefined.
    #[inline]
    pub fn arg(&self, vm: &Vm, index: usize) -> Value {
        if index < self.count { vm.stack[self.first + index].get() } else { Value::Undefined }
    }

    pub fn args(&self, vm: &Vm) -> Vec<Value> {
        unpack(&vm.stack[self.first..self.first + self.count])
    }

    /// The arguments from `start` on.
    pub fn args_from(&self, vm: &Vm, start: usize) -> Vec<Value> {
        unpack(&vm.stack[self.first + start.min(self.count)..self.first + self.count])
    }

    /// A value the native function closes over.
    pub(crate) fn capture(&self, vm: &Vm, index: usize) -> Value {
        match &vm.heap[self.callee].kind {
            Kind::Native(native) => native.captures.get(index).copied().unwrap_or_default(),
            _ => Value::Undefined,
        }
    }

    pub(crate) fn set_capture(&self, vm: &mut Vm, index: usize, value: Value) {
        if let Kind::Native(native) = &mut vm.heap[self.callee].kind
            && let Some(capture) = native.captures.get_mut(index)
        {
            *capture = value;
        }
    }
}

impl Vm {
    /// Calls `function` with the given `this` and arguments.
    pub fn call(&mut self, function: Value, this: Value, arguments: &[Value]) -> JsResult {
        if self.entries == 0 {
            return self.enter(|vm| vm.call(function, this, arguments));
        }
        self.check_native_stack()?;
        self.push(function);
        self.push(this);
        self.stack.extend(arguments.iter().map(|v| Packed::new(*v)));
        let result = self.call_on_stack(arguments.len(), Packed::UNDEFINED)?;
        Ok(self.keep_packed(result).get())
    }

    /// The same for values as they are kept.
    pub(crate) fn call_packed(
        &mut self,
        function: Packed,
        this: Packed,
        arguments: &[Packed],
    ) -> JsResult<Packed> {
        self.check_native_stack()?;
        self.stack.push(function);
        self.stack.push(this);
        self.stack.extend_from_slice(arguments);
        let result = self.call_on_stack(arguments.len(), Packed::UNDEFINED)?;
        Ok(self.keep_packed(result))
    }

    /// `new function(...arguments)`, with a separate `new.target`.
    pub(crate) fn construct(&mut self, function: Value, arguments: &[Value], new_target: Value) -> JsResult {
        self.check_native_stack()?;
        self.push(function);
        self.push(Value::Empty);
        self.stack.extend(arguments.iter().map(|v| Packed::new(*v)));
        let result = self.call_on_stack(arguments.len(), new_target.into())?;
        Ok(self.keep_packed(result).get())
    }

    fn call_on_stack(&mut self, count: usize, new_target: Packed) -> JsResult<Packed> {
        let depth = self.frames.len();
        let height = self.stack.len() - count - 2;
        let result = match self.begin_call(count, new_target) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => self.run(depth, None),
            Err(error) => Err(error),
        };
        self.stack.truncate(height);
        result
    }

    /// Starts the call whose function, `this` and `count` arguments are on the
    /// stack. Returns the result of a native function and removes them, or
    /// pushes a frame for the interpreter to run.
    pub(crate) fn begin_call(&mut self, mut count: usize, new_target: Packed) -> JsResult<Option<Packed>> {
        loop {
            let first = self.stack.len() - count;
            let Some(function) = self.stack[first - 2].as_object() else {
                return self.begin_other_call(count, new_target);
            };
            match &self.heap[function].kind {
                Kind::Closure { .. } | Kind::Method { .. } => {
                    if !new_target.is_undefined() || !self.enter_directly(function, first) {
                        self.push_frame(function, count, new_target)?;
                    }
                    return Ok(None);
                }
                Kind::Native(native) if new_target.is_undefined() || native.is_constructor => {
                    if native.forwards != Forwards::No
                        && let Some(forwarded) = self.forward(native.forwards, first, count)
                    {
                        count = forwarded;
                        continue;
                    }
                    let Kind::Native(native) = &self.heap[function].kind else { continue };
                    let call =
                        Call { this: self.stack[first - 1], new_target, callee: function, first, count };
                    let outer = std::mem::replace(&mut self.realm, native.realm);
                    let outer_caller = std::mem::replace(&mut self.caller, outer);
                    let result = match &native.function {
                        NativeFunction::Pointer(f) => f(self, &call),
                        NativeFunction::Shared(f) => {
                            let f = Rc::clone(f);
                            f(self, &call)
                        }
                    };
                    self.realm = outer;
                    self.caller = outer_caller;
                    let result = Packed::new(result?);
                    self.stack.truncate(first - 2);
                    return Ok(Some(result));
                }
                _ => return self.begin_other_call(count, new_target),
            }
        }
    }

    /// Takes a frame for the function whose arguments begin at `base`, if there is
    /// nothing else to make or to refuse first. The interpreter gives the frame
    /// its size. Says whether it did, otherwise [`Self::push_frame`] sees to it.
    #[inline(always)]
    pub(super) fn enter_directly(&mut self, function: ObjectId, base: usize) -> bool {
        let (code, environment, realm) = match &self.heap[function].kind {
            Kind::Closure { realm, code, environment } => (code, *environment, *realm),
            Kind::Method { realm, code, rest } => (code, rest.0, *realm),
            _ => return false,
        };
        let Some(code) = code.get() else { return false };
        if !code.is_simple || self.frames.len() >= self.limits.frames || base > MAX_STACK {
            return false;
        }
        if !code.strict && self.stack[base - 1].as_object().is_none() {
            if !self.stack[base - 1].is_nullish() {
                return false;
            }
            self.stack[base - 1] = Packed::object(self.realms[realm as usize].global_this);
        }
        let caller_realm = std::mem::replace(&mut self.realm, realm);
        self.stack.truncate(base + code.param_count as usize);
        self.frames.enter(Rc::clone(code), base, environment, Packed::UNDEFINED, None, caller_realm);
        true
    }

    /// Turns a call of `call` or `apply` into one of the function they are to
    /// call, without another interpreter. Returns the number of its arguments,
    /// or `None` if they have to see to it themselves.
    fn forward(&mut self, how: Forwards, first: usize, count: usize) -> Option<usize> {
        let target = self.stack[first - 1].as_object()?;
        if !matches!(self.heap[target].kind, Kind::Closure { .. } | Kind::Method { .. } | Kind::Native(_)) {
            return None;
        }
        if how == Forwards::Apply && count > 1 {
            let list = self.stack[first + 1];
            let height = self.stack.len();
            if let Some(list) = list.as_object() {
                let Self { heap, stack, names, .. } = self;
                if !heap.append_list(list, names.length, stack, MAX_ARGUMENTS) {
                    return None;
                }
            } else if !list.is_nullish() {
                return None;
            }
            let given = self.stack.len() - height;
            self.stack.drain(first + 1..height);
            self.stack.remove(first - 2);
            return Some(given);
        }
        if count == 0 {
            self.stack.push(Packed::UNDEFINED);
        }
        self.stack.remove(first - 2);
        Some(count.saturating_sub(1))
    }

    /// Turns a call of `apply` with the `arguments` of the running function, and
    /// with nothing on the stack in their place, into one of the function it is to
    /// call. Returns how many there are, or `None` if `apply` has to see an object.
    pub(super) fn apply_own_arguments(&mut self) -> Option<usize> {
        let at = self.stack.len() - 3;
        let (apply, target) = (self.stack[at].as_object()?, self.stack[at + 1].as_object()?);
        if !matches!(&self.heap[apply].kind, Kind::Native(native) if native.forwards == Forwards::Apply)
            || !matches!(self.heap[target].kind, Kind::Closure { .. } | Kind::Method { .. } | Kind::Native(_))
        {
            return None;
        }
        self.stack.remove(at);
        let arguments = &self.frames.last()?.arguments;
        self.stack.extend_from_slice(arguments);
        Some(arguments.len())
    }

    /// One of the `arguments` of the running function, or undefined if there is
    /// none and nothing else can say what that is.
    #[inline]
    pub(super) fn own_argument(&self, key: Packed) -> Option<Packed> {
        let index = key.as_index()?;
        if let Some(argument) = self.frames.last()?.arguments.get(index as usize) {
            return Some(*argument);
        }
        let prototype = &self.heap[self.intrinsics().object_prototype];
        let is_plain = matches!(prototype.kind, Kind::Ordinary)
            && prototype.elements.is_empty()
            && self.heap.prototype(self.intrinsics().object_prototype).is_none();
        is_plain.then_some(Packed::UNDEFINED)
    }

    /// The object for `arguments` of a function that usually needs none, which is
    /// the same from then on.
    pub(super) fn late_arguments(&mut self, local: usize) -> Value {
        if self.stack[local].is_undefined() {
            self.stack[local] = self.create_arguments().into();
        }
        self.stack[local].get()
    }

    /// The kinds of functions that are called less often.
    #[inline(never)]
    fn begin_other_call(&mut self, mut count: usize, new_target: Packed) -> JsResult<Option<Packed>> {
        let first = self.stack.len() - count;
        let callee = self.stack[first - 2];
        let Some(function) = callee.as_object() else { return self.not_callable(callee, new_target) };
        match &self.heap[function].kind {
            Kind::Bound(bound) => {
                let target = Packed::object(bound.target);
                self.stack[first - 2] = target;
                if new_target.is_undefined() {
                    self.stack[first - 1] = bound.this.into();
                }
                let bound_count = bound.arguments.len();
                if bound_count > 0 {
                    self.stack.extend(bound.arguments.iter().map(|v| Packed::new(*v)));
                    self.stack[first..].rotate_right(bound_count);
                    count += bound_count;
                }
                // `new` on the bound function itself means `new` on the target.
                self.begin_call(count, if new_target == callee { target } else { new_target })
            }
            Kind::Proxy(proxy) if proxy.callable => {
                if !new_target.is_undefined() && !proxy.constructor {
                    return self.not_callable(callee, new_target);
                }
                self.check_native_stack()?;
                let this = self.stack[first - 1].get();
                let arguments = unpack(&self.stack[first..]);
                let result = if new_target.is_undefined() {
                    self.proxy_call(function, this, &arguments)?
                } else {
                    self.proxy_construct(function, &arguments, new_target.get())?
                };
                self.stack.truncate(first - 2);
                Ok(Some(result.into()))
            }
            Kind::Host(host)
                if let Some(class) = &host.class
                    && class.is_callable()
                    && new_target.is_undefined() =>
            {
                let class = Rc::clone(class);
                let call = Call { this: self.stack[first - 1], new_target, callee: function, first, count };
                let result = class.call(self, &call)?;
                self.stack.truncate(first - 2);
                Ok(Some(result.into()))
            }
            _ => self.not_callable(callee, new_target),
        }
    }

    #[cold]
    fn not_callable<T>(&mut self, callee: Packed, new_target: Packed) -> JsResult<T> {
        let what = self.describe(callee.get());
        let kind = if new_target.is_undefined() { "function" } else { "constructor" };
        self.throw_type(&format!("{what} is not a {kind}"))
    }

    /// Removes the running frame before a call in tail position, unless there
    /// is still something to do in it after the call. The function to call and
    /// its arguments, on top of the stack, move to its place. Says whether it did.
    pub(crate) fn leave_for_tail_call(&mut self, count: usize) -> bool {
        let from = self.stack.len() - count - 2;
        let mut callee = self.stack[from].get();
        // Others return here, as they do not run in a frame.
        loop {
            let Value::Object(function) = callee else { return false };
            match &self.heap[function].kind {
                Kind::Closure { .. } | Kind::Method { .. } => break,
                Kind::Bound(bound) => callee = bound.target.into(),
                _ => return false,
            }
        }
        let Some(frame) = self.frames.last() else { return false };
        if frame.is_construct() || frame.coroutine.is_some() || !frame.handlers.is_empty() {
            return false;
        }
        let to = frame.registers;
        self.stack.copy_within(from.., to);
        self.stack.truncate(to + count + 2);
        self.realm = frame.caller_realm as u32;
        self.frames.leave();
        true
    }

    fn push_frame(&mut self, function: ObjectId, count: usize, new_target: Packed) -> JsResult<()> {
        let Some(closure) = self.heap[function].kind.closure() else { return Ok(()) };
        let (environment, realm) = (closure.environment, closure.realm);
        let code = match closure.code.get() {
            Some(code) => Rc::clone(code),
            None => self.compile_function(function)?,
        };
        let base = self.stack.len() - count;
        let is_construct = !new_target.is_undefined();
        if self.frames.len() >= self.limits.frames || self.stack.len() > MAX_STACK {
            return self.throw_range("Maximum call stack size exceeded");
        }
        let caller_realm = std::mem::replace(&mut self.realm, realm);
        if is_construct {
            if !code.is_constructor() {
                self.realm = caller_realm;
                return self.not_callable(Packed::object(function), new_target);
            }
            if code.kind != FunctionKind::DerivedConstructor {
                let slots = Slots::with_capacity(code.instance_slots.get() as usize);
                let prototype = self.prototype_for(new_target.get(), |i| i.object_prototype);
                let this = prototype.map(|p| self.heap.new_object_with(Some(p), Kind::Ordinary, slots));
                match this {
                    Ok(this) => self.stack[base - 1] = Packed::object(this),
                    Err(error) => {
                        self.realm = caller_realm;
                        return Err(error);
                    }
                }
            }
        } else if code.is_class_constructor() {
            let name = self.heap[code.name].text.to_string();
            let error = self.throw_type(&format!("Class constructor {name} cannot be invoked without 'new'"));
            self.realm = caller_realm;
            return error;
        } else if !code.strict {
            let this = self.stack[base - 1];
            if this.is_nullish() {
                self.stack[base - 1] = Packed::object(self.realms[realm as usize].global_this);
            } else if this.as_object().is_none() {
                self.stack[base - 1] = Packed::object(self.to_object(this.get())?);
            }
        }

        let coroutine = (code.is_async && !code.is_generator).then(|| self.new_async_coroutine());
        let size = (code.param_count as usize, code.frame_size as usize, code.keeps_arguments);
        let (param_count, frame_size, keeps_arguments) = size;
        self.frames.enter(code, base, environment, new_target, coroutine, caller_realm);
        if keeps_arguments && let Some(frame) = self.frames.last_mut() {
            frame.arguments.extend_from_slice(&self.stack[base..]);
        }
        self.stack.truncate(base + param_count);
        self.stack.resize(base + frame_size, Packed::UNDEFINED);
        Ok(())
    }

    #[cold]
    fn compile_function(&mut self, function: ObjectId) -> JsResult<Rc<Code>> {
        self.check_native_stack()?;
        let Some(closure) = self.heap[function].kind.closure() else {
            unreachable!("only closures have code")
        };
        let function = Rc::clone(closure.code);
        match compile_function(&function, &mut self.heap, self.native_stack) {
            Ok(code) => {
                self.new_code.push(Rc::clone(&code));
                Ok(code)
            }
            // The function itself is fine, it was only called too deep in others.
            Err(error) if error.message == NESTED_TOO_DEEPLY => {
                self.throw_range("Maximum call stack size exceeded")
            }
            Err(error) => self.throw_syntax(&error, &function.source),
        }
    }

    fn new_async_coroutine(&mut self) -> ObjectId {
        let promise = self.new_promise();
        self.heap.new_object(
            None,
            Kind::Generator(Box::new(Coroutine {
                kind: CoroutineKind::Async,
                state: CoroutineState::Running,
                frame: None,
                promise: Some(promise),
                returns_promise: true,
                queue: VecDeque::new(),
            })),
        )
    }

    // Making functions.

    pub(crate) fn new_native(
        &mut self,
        function: NativeFunction,
        name: Value,
        length: u32,
        is_constructor: bool,
        captures: Vec<Value>,
    ) -> ObjectId {
        let prototype = self.intrinsics().function_prototype;
        let native = Native { function, is_constructor, captures, realm: self.realm, forwards: Forwards::No };
        let object = self.heap.new_object(Some(prototype), Kind::Native(Box::new(native)));
        self.heap.add_property(object, self.names.length, Value::from(length), Flags::CONFIGURABLE);
        self.heap.add_property(object, self.names.name, name, Flags::CONFIGURABLE);
        object
    }

    /// An anonymous built-in function that closes over values.
    pub(crate) fn new_closure(
        &mut self,
        function: fn(&mut Vm, &Call) -> JsResult,
        length: u32,
        captures: Vec<Value>,
    ) -> Value {
        let name = self.new_string("");
        self.new_native(NativeFunction::Pointer(function), name, length, false, captures).into()
    }

    /// `CreateMappedArgumentsObject` and `CreateUnmappedArgumentsObject`
    pub(crate) fn create_arguments(&mut self) -> Value {
        let Some(frame) = self.frames.last() else { return Value::Undefined };
        let (arguments, environment) = (frame.arguments.clone(), frame.environment);
        let code = Rc::clone(&frame.code);
        let callee = self.stack[frame.registers].get();
        let count = arguments.len();
        let mapped = match (&code.mapped_params, environment) {
            (Some(slots), Some(environment)) => {
                let slots: Vec<_> = slots.iter().copied().take(count).collect();
                slots.iter().any(Option::is_some).then(|| Box::new(MappedArguments { environment, slots }))
            }
            _ => None,
        };
        let intrinsics = self.intrinsics();
        let (layout, callee, callee_flags) = if code.mapped_params.is_some() {
            (Layout::SloppyArguments, callee, Flags::HIDDEN)
        } else {
            (Layout::StrictArguments, intrinsics.no_callee.into(), Flags::ACCESSOR)
        };
        let properties = [
            (self.names.length, Value::from(count), Flags::HIDDEN),
            (self.names.sym_iterator, intrinsics.array_values.into(), Flags::HIDDEN),
            (self.names.callee, callee, callee_flags),
        ];
        let (prototype, kind) = (intrinsics.object_prototype, Kind::Arguments(mapped));
        let object = self.heap.new_object_of(layout, prototype, kind, &properties);
        self.heap[object].elements = crate::heap::Elements::from_vec(arguments);
        object.into()
    }
}
