//! Promises and the job queue.

use super::*;
use crate::heap::{Capability, Completion, Promise, PromiseState, Reaction};
use crate::syntax::ast::Phase;

/// Work for when the running script is finished.
#[derive(Clone, Debug)]
pub(crate) enum Job {
    Reaction {
        reaction: Reaction,
        state: PromiseState,
        argument: Value,
    },
    ResolveThenable {
        promise: ObjectId,
        thenable: Value,
        then: Value,
    },
    /// A callback from `queueMicrotask` or the host.
    Call {
        function: Value,
        arguments: Vec<Value>,
    },
    /// Run the callbacks of a `FinalizationRegistry`.
    Finalize(ObjectId),
    /// Link and evaluate a module whose dependencies have loaded.
    Import {
        module: ModuleId,
        phase: Phase,
        capability: Capability,
        error: Option<Value>,
    },
    /// One that belongs to something the host wants to know then.
    From(Value, Box<Job>),
}

impl Trace for Job {
    fn trace(&self, m: &mut Marker<'_>) {
        match self {
            Self::Reaction { reaction, argument, .. } => {
                reaction.trace(m);
                m.value(*argument);
            }
            Self::ResolveThenable { promise, thenable, then } => {
                m.object(*promise);
                m.values(&[*thenable, *then]);
            }
            Self::Call { function, arguments } => {
                m.value(*function);
                m.values(arguments);
            }
            Self::Finalize(registry) => m.object(*registry),
            Self::Import { capability, error, .. } => {
                capability.trace(m);
                error.iter().for_each(|e| m.value(*e));
            }
            Self::From(origin, job) => {
                m.value(*origin);
                job.trace(m);
            }
        }
    }
}

impl Vm {
    pub(crate) fn new_promise(&mut self) -> ObjectId {
        let prototype = self.intrinsics().promise_prototype;
        self.heap.new_object(Some(prototype), Self::pending_promise())
    }

    pub(crate) fn pending_promise() -> Kind {
        Kind::Promise(Box::new(Promise {
            state: PromiseState::Pending,
            result: Value::Undefined,
            reactions: Vec::new(),
            is_handled: false,
        }))
    }

    pub(crate) fn promise(&mut self, id: ObjectId) -> Option<&mut Promise> {
        match &mut self.heap[id].kind {
            Kind::Promise(promise) => Some(promise),
            _ => None,
        }
    }

    fn settle(&mut self, id: ObjectId, state: PromiseState, value: Value) {
        let Some(promise) = self.promise(id) else { return };
        if promise.state != PromiseState::Pending {
            return;
        }
        promise.state = state;
        promise.result = value;
        let reactions = std::mem::take(&mut promise.reactions);
        let is_unhandled = state == PromiseState::Rejected && !promise.is_handled;
        let is_muted = self.frames.last().map_or(self.was_muted, |frame| frame.code.source.is_muted());
        if is_unhandled && !is_muted {
            self.rejections.push(id);
        }
        for reaction in reactions {
            self.jobs.push_back(Job::Reaction { reaction, state, argument: value });
        }
    }

    pub(crate) fn reject_promise(&mut self, id: ObjectId, reason: Value) {
        self.settle(id, PromiseState::Rejected, reason);
    }

    /// What a promise's resolve function does.
    pub(crate) fn resolve_promise(&mut self, id: ObjectId, value: Value) {
        let Value::Object(object) = value else { return self.settle(id, PromiseState::Fulfilled, value) };
        if object == id {
            let error = self.new_error(ErrorKind::Type, "Chaining cycle detected for promise #<Promise>");
            return self.reject_promise(id, error.into());
        }
        match self.get(object, self.names.then) {
            Ok(then) if self.is_callable(then) => {
                self.queue(Job::ResolveThenable { promise: id, thenable: value, then });
            }
            Ok(_) => self.settle(id, PromiseState::Fulfilled, value),
            Err(Error::Exception(error)) => self.reject_promise(id, error),
            Err(Error::Terminated) => {}
        }
    }

    /// `CreateResolvingFunctions`
    pub(crate) fn resolving_functions(&mut self, promise: ObjectId) -> (Value, Value) {
        // Both share a flag that says whether either was called.
        let flag = Kind::Accessor { get: Packed::FALSE, set: Packed::UNDEFINED };
        let flag = self.heap.new_object(None, flag);
        let captures = vec![promise.into(), flag.into()];
        let resolve = self.new_closure(resolve_function, 1, captures.clone());
        let reject = self.new_closure(reject_function, 1, captures);
        (resolve, reject)
    }

    /// `NewPromiseCapability`
    pub(crate) fn new_capability(&mut self, constructor: Value) -> JsResult<Capability> {
        if constructor == Value::Object(self.intrinsics().promise) {
            let promise = self.new_promise();
            let (resolve, reject) = self.resolving_functions(promise);
            return Ok(Capability { promise: promise.into(), resolve, reject });
        }
        if !self.is_constructor(constructor) {
            return self.throw_type("Promise resolve or reject function is not callable");
        }
        let executor = self.new_closure(capability_executor, 2, vec![Value::Undefined, Value::Undefined]);
        let promise = self.construct(constructor, &[executor], constructor)?;
        let Value::Object(executor) = executor else { return self.throw_type("Not a function") };
        let Kind::Native(native) = &self.heap[executor].kind else {
            return self.throw_type("Not a function");
        };
        let (resolve, reject) = (native.captures[0], native.captures[1]);
        if !self.is_callable(resolve) || !self.is_callable(reject) {
            return self.throw_type("Promise resolve or reject function is not callable");
        }
        Ok(Capability { promise, resolve, reject })
    }

    /// `PromiseResolve`: `value` itself if it is a promise of the constructor.
    pub(crate) fn promise_resolve(&mut self, constructor: ObjectId, value: Value) -> JsResult<ObjectId> {
        if let Value::Object(object) = value
            && self.promise(object).is_some()
            && self.get(object, self.names.constructor)? == Value::Object(constructor)
        {
            return Ok(object);
        }
        if constructor == self.intrinsics().promise {
            let promise = self.new_promise();
            self.resolve_promise(promise, value);
            return Ok(promise);
        }
        let capability = self.new_capability(constructor.into())?;
        self.call(capability.resolve, Value::Undefined, &[value])?;
        self.to_object(capability.promise)
    }

    /// Queues a job that belongs to what the running script belongs to.
    pub(crate) fn queue(&mut self, job: Job) {
        let origin = self.origin;
        self.jobs.push_back(if origin.is_undefined() { job } else { Job::From(origin, Box::new(job)) });
    }

    /// `PerformPromiseThen`
    pub(crate) fn add_reaction(&mut self, id: ObjectId, reaction: Reaction) {
        let origin = self.origin;
        let reaction =
            if origin.is_undefined() { reaction } else { Reaction::From(Box::new((origin, reaction))) };
        let Some(promise) = self.promise(id) else { return };
        let (state, argument) = (promise.state, promise.result);
        let was_handled = std::mem::replace(&mut promise.is_handled, true);
        if state == PromiseState::Pending {
            promise.reactions.push(reaction);
            return;
        }
        if !was_handled {
            self.rejections.retain(|r| *r != id);
        }
        self.jobs.push_back(Job::Reaction { reaction, state, argument });
    }

    /// `IfAbruptRejectPromise`: turns an exception into a rejection.
    pub(crate) fn or_reject(&mut self, capability: &Capability, result: JsResult) -> JsResult {
        match result {
            Err(Error::Exception(error)) => {
                self.keep(error);
                self.call(capability.reject, Value::Undefined, &[error])?;
                Ok(capability.promise)
            }
            other => other,
        }
    }

    /// Runs queued jobs until there are none left. Exceptions that nothing
    /// catches are returned.
    pub fn run_jobs(&mut self) -> Vec<Value> {
        let mut uncaught = Vec::new();
        if self.entries == 0 {
            self.heap.recent.clear();
        }
        let recent = self.heap.recent.len();
        while !self.jobs.is_empty() {
            self.heap.recent.truncate(recent);
            self.heap.recent.extend(uncaught.iter().map(|v| Packed::new(*v)));
            match self.enter(Self::run_job) {
                Ok(()) => {}
                Err(Error::Exception(value)) => uncaught.push(value),
                Err(Error::Terminated) => {
                    self.jobs.clear();
                    break;
                }
            }
        }
        uncaught
    }

    fn run_job(&mut self) -> JsResult<()> {
        // Jobs can go on for ever without any script running.
        self.tick()?;
        if self.should_collect() {
            self.safe_point()?;
        }
        let Some(job) = self.jobs.pop_front() else { return Ok(()) };
        let (origin, job) = match job {
            Job::From(origin, job) => (origin, *job),
            Job::Reaction { reaction: Reaction::From(inner), state, argument } => {
                let (origin, reaction) = *inner;
                (origin, Job::Reaction { reaction, state, argument })
            }
            job => (Value::Undefined, job),
        };
        self.origin = origin;
        let result = self.do_job(job);
        self.origin = Value::Undefined;
        result
    }

    fn do_job(&mut self, job: Job) -> JsResult<()> {
        // The job is no longer in the queue, so keep what it needs.
        match job {
            // These were opened.
            Job::From(..) | Job::Reaction { reaction: Reaction::From(_), .. } => {}
            Job::Reaction { reaction: Reaction::Await(coroutine), state, argument } => {
                self.keep(coroutine.into());
                self.keep(argument);
                let completion = match state {
                    PromiseState::Rejected => Completion::Throw(argument),
                    _ => Completion::Normal(argument),
                };
                self.resume(coroutine, completion)?;
            }
            Job::Reaction {
                reaction: Reaction::Then { capability, on_fulfilled, on_rejected },
                state,
                argument,
            } => {
                self.keep(argument);
                if let Some(c) = &capability {
                    self.heap.recent.extend([c.promise, c.resolve, c.reject].map(Packed::new));
                }
                let handler = if state == PromiseState::Rejected { on_rejected } else { on_fulfilled };
                let result = if self.is_callable(handler) {
                    self.keep(handler);
                    self.call(handler, Value::Undefined, &[argument])
                } else if state == PromiseState::Rejected {
                    Err(Error::Exception(argument))
                } else {
                    Ok(argument)
                };
                let Some(capability) = capability else {
                    return result.map(|_| ());
                };
                match result {
                    Ok(value) => self.call(capability.resolve, Value::Undefined, &[value])?,
                    Err(Error::Exception(value)) => {
                        self.keep(value);
                        self.call(capability.reject, Value::Undefined, &[value])?
                    }
                    Err(error) => return Err(error),
                };
            }
            Job::Reaction { reaction: Reaction::Host { function, derived }, state, argument } => {
                self.keep(derived.into());
                self.keep(function.into());
                let is_rejected = state == PromiseState::Rejected;
                match self.call(function.into(), Value::Undefined, &[argument, is_rejected.into()]) {
                    Ok(value) => self.resolve_promise(derived, value),
                    Err(Error::Exception(value)) => self.reject_promise(derived, value),
                    Err(error) => return Err(error),
                }
            }
            Job::ResolveThenable { promise, thenable, then } => {
                self.keep(thenable);
                self.keep(then);
                self.keep(promise.into());
                let (resolve, reject) = self.resolving_functions(promise);
                match self.call(then, thenable, &[resolve, reject]) {
                    Err(Error::Exception(value)) => {
                        self.keep(value);
                        self.call(reject, Value::Undefined, &[value])?;
                    }
                    result => {
                        result?;
                    }
                }
            }
            Job::Call { function, arguments } => {
                self.keep(function);
                self.heap.recent.extend(arguments.iter().map(|v| Packed::new(*v)));
                self.call(function, Value::Undefined, &arguments)?;
            }
            Job::Import { module, phase, capability, error } => {
                self.heap
                    .recent
                    .extend([capability.promise, capability.resolve, capability.reject].map(Packed::new));
                self.finish_import(module, phase, capability, error)?;
            }
            Job::Finalize(registry) => {
                self.keep(registry.into());
                while let Kind::FinalizationRegistry(data) = &mut self.heap[registry].kind
                    && let Some(held) = data.ready.pop()
                {
                    let cleanup = data.cleanup;
                    self.keep(held);
                    self.call(cleanup, Value::Undefined, &[held])?;
                }
            }
        }
        Ok(())
    }
}

/// Marks a pair of resolving functions as used. Returns the promise the first time.
fn take_promise(vm: &mut Vm, call: &Call) -> Option<ObjectId> {
    let (Value::Object(promise), Value::Object(flag)) = (call.capture(vm, 0), call.capture(vm, 1)) else {
        return None;
    };
    let Kind::Accessor { get, .. } = &mut vm.heap[flag].kind else { return None };
    (std::mem::replace(get, Packed::TRUE) == Packed::FALSE).then_some(promise)
}

fn resolve_function(vm: &mut Vm, call: &Call) -> JsResult {
    if let Some(promise) = take_promise(vm, call) {
        let value = call.arg(vm, 0);
        vm.resolve_promise(promise, value);
    }
    Ok(Value::Undefined)
}

fn reject_function(vm: &mut Vm, call: &Call) -> JsResult {
    if let Some(promise) = take_promise(vm, call) {
        let value = call.arg(vm, 0);
        vm.reject_promise(promise, value);
    }
    Ok(Value::Undefined)
}

fn capability_executor(vm: &mut Vm, call: &Call) -> JsResult {
    if !call.capture(vm, 0).is_undefined() || !call.capture(vm, 1).is_undefined() {
        return vm.throw_type("Promise executor has already been invoked");
    }
    let (resolve, reject) = (call.arg(vm, 0), call.arg(vm, 1));
    call.set_capture(vm, 0, resolve);
    call.set_capture(vm, 1, reject);
    Ok(Value::Undefined)
}
