//! Calling functions of all kinds.

use super::*;
use crate::compiler::{NESTED_TOO_DEEPLY, compile_function};
use crate::heap::{Coroutine, CoroutineKind, CoroutineState, MappedArguments, Native, Slots};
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
    pub this: Value,
    /// Undefined unless called with `new`.
    pub new_target: Value,
    pub callee: ObjectId,
    first: usize,
    count: usize,
}

impl Call {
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
        let result = self.call_on_stack(arguments.len(), Value::Undefined)?;
        Ok(self.keep(result))
    }

    /// `new function(...arguments)`, with a separate `new.target`.
    pub(crate) fn construct(&mut self, function: Value, arguments: &[Value], new_target: Value) -> JsResult {
        self.check_native_stack()?;
        self.push(function);
        self.push(Value::Empty);
        self.stack.extend(arguments.iter().map(|v| Packed::new(*v)));
        let result = self.call_on_stack(arguments.len(), new_target)?;
        Ok(self.keep(result))
    }

    fn call_on_stack(&mut self, count: usize, new_target: Value) -> JsResult {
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
    pub(crate) fn begin_call(&mut self, mut count: usize, new_target: Value) -> JsResult<Option<Value>> {
        loop {
            let first = self.stack.len() - count;
            let callee = self.stack[first - 2].get();
            let Value::Object(function) = callee else { return self.not_callable(callee, new_target) };
            match &self.heap[function].kind {
                Kind::Closure(_) => {
                    self.push_frame(function, count, new_target)?;
                    return Ok(None);
                }
                Kind::Native(native) => {
                    let Native { function: native_function, is_constructor, realm, .. } = &**native;
                    if !new_target.is_undefined() && !is_constructor {
                        return self.not_callable(callee, new_target);
                    }
                    let call = Call {
                        this: self.stack[first - 1].get(),
                        new_target,
                        callee: function,
                        first,
                        count,
                    };
                    let outer = std::mem::replace(&mut self.realm, *realm);
                    let outer_caller = std::mem::replace(&mut self.caller, outer);
                    let result = match native_function {
                        NativeFunction::Pointer(f) => f(self, &call),
                        NativeFunction::Shared(f) => {
                            let f = Rc::clone(f);
                            f(self, &call)
                        }
                    };
                    self.realm = outer;
                    self.caller = outer_caller;
                    let result = result?;
                    self.stack.truncate(first - 2);
                    return Ok(Some(result));
                }
                Kind::Bound(bound) => {
                    let target = Value::Object(bound.target);
                    self.stack[first - 2] = target.into();
                    if new_target.is_undefined() {
                        self.stack[first - 1] = bound.this.into();
                    }
                    let arguments = pack(&bound.arguments);
                    count += arguments.len();
                    self.stack.splice(first..first, arguments);
                    // `new` on the bound function itself means `new` on the target.
                    if new_target == callee {
                        return self.begin_call(count, target);
                    }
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
                        self.proxy_construct(function, &arguments, new_target)?
                    };
                    self.stack.truncate(first - 2);
                    return Ok(Some(result));
                }
                Kind::Host(host)
                    if let Some(class) = &host.class
                        && class.is_callable()
                        && new_target.is_undefined() =>
                {
                    let class = Rc::clone(class);
                    let call = Call {
                        this: self.stack[first - 1].get(),
                        new_target,
                        callee: function,
                        first,
                        count,
                    };
                    let result = class.call(self, &call)?;
                    self.stack.truncate(first - 2);
                    return Ok(Some(result));
                }
                _ => return self.not_callable(callee, new_target),
            }
        }
    }

    #[cold]
    fn not_callable<T>(&mut self, callee: Value, new_target: Value) -> JsResult<T> {
        let what = self.describe(callee);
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
                Kind::Closure(_) => break,
                Kind::Bound(bound) => callee = bound.target.into(),
                _ => return false,
            }
        }
        let Some(frame) = self.frames.last() else { return false };
        if frame.is_construct || frame.coroutine.is_some() || !frame.handlers.is_empty() {
            return false;
        }
        self.stack.drain(frame.base - 2..from);
        self.realm = frame.caller_realm;
        self.frames.pop();
        true
    }

    fn push_frame(&mut self, function: ObjectId, count: usize, new_target: Value) -> JsResult<()> {
        let Kind::Closure(closure) = &self.heap[function].kind else { return Ok(()) };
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
                return self.not_callable(function.into(), new_target);
            }
            if code.kind != FunctionKind::DerivedConstructor {
                let slots = Slots::with_capacity(code.instance_slots.get() as usize);
                let prototype = self.prototype_for(new_target, |i| i.object_prototype);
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
            match self.stack[base - 1].get() {
                Value::Object(_) => {}
                this if this.is_nullish() => {
                    self.stack[base - 1] = Packed::object(self.realms[realm as usize].global_this);
                }
                this => self.stack[base - 1] = Packed::object(self.to_object(this)?),
            }
        }

        let mut arguments = Vec::new();
        if code.keeps_arguments {
            arguments = self.stack[base..].to_vec();
        }
        self.stack.truncate(base + code.param_count as usize);
        self.stack.resize(base + code.local_count as usize, Packed::UNDEFINED);
        let coroutine = (code.is_async && !code.is_generator).then(|| self.new_async_coroutine());
        self.frames.push(Frame {
            code,
            pc: 0,
            base,
            environment,
            new_target,
            arguments,
            handlers: Vec::new(),
            coroutine,
            returns_promise: coroutine.is_some(),
            is_construct,
            caller_realm,
        });
        Ok(())
    }

    #[cold]
    fn compile_function(&mut self, function: ObjectId) -> JsResult<Rc<Code>> {
        self.check_native_stack()?;
        let Kind::Closure(closure) = &self.heap[function].kind else {
            unreachable!("only closures have code")
        };
        let function = Rc::clone(&closure.code);
        match compile_function(&function, &mut self.heap, self.native_stack) {
            Ok(code) => Ok(code),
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
        let native = Native { function, is_constructor, captures, realm: self.realm };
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
        let callee = self.stack[frame.base - 2].get();
        let count = arguments.len();
        let mapped = match (&code.mapped_params, environment) {
            (Some(slots), Some(environment)) => {
                let slots: Vec<_> = slots.iter().copied().take(count).collect();
                slots.iter().any(Option::is_some).then(|| Box::new(MappedArguments { environment, slots }))
            }
            _ => None,
        };
        let prototype = self.intrinsics().object_prototype;
        let object = self.heap.new_object(Some(prototype), Kind::Arguments(mapped));
        self.heap[object].elements = crate::heap::Elements::from_vec(arguments);
        self.heap.put(object, self.names.length, Value::from(count), Flags::HIDDEN);
        let values = self.intrinsics().array_values;
        self.heap.put(object, self.names.sym_iterator, values.into(), Flags::HIDDEN);
        if code.mapped_params.is_some() {
            self.heap.put(object, self.names.callee, callee, Flags::HIDDEN);
        } else {
            let thrower = self.intrinsics().throw_type_error.into();
            self.put_accessor(object, self.names.callee, thrower, thrower, Flags::NONE);
        }
        object.into()
    }
}
