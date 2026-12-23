//! Suspending and resuming generators and async functions.

use super::*;
use crate::heap::{Capability, Completion, Coroutine, CoroutineKind, CoroutineState, Reaction};

/// Where a function stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Suspension {
    Start,
    Yield,
    Await,
}

/// A function taken off the stack: its frame, and its stack from the callee up.
#[derive(Debug)]
pub struct SavedFrame {
    pub(crate) frame: Frame,
    values: Vec<Value>,
    at: Suspension,
}

impl Trace for SavedFrame {
    fn trace(&self, m: &mut Marker<'_>) {
        self.frame.trace(m);
        m.values(&self.values);
    }
}

impl Vm {
    pub(crate) fn coroutine(&mut self, id: ObjectId) -> Option<&mut Coroutine> {
        match &mut self.heap[id].kind {
            Kind::Generator(coroutine) => Some(coroutine),
            _ => None,
        }
    }

    /// Takes the running function off the stack into its coroutine.
    pub(crate) fn suspend(&mut self, at: Suspension) {
        let Some(frame) = self.frames.pop() else { return };
        self.realm = frame.caller_realm;
        let values = self.stack.split_off(frame.base - 2);
        let Some(id) = frame.coroutine else { return };
        self.heap.allocated += values.len() * size_of::<Value>() + 256;
        let saved = Box::new(SavedFrame { frame, values, at });
        if let Some(coroutine) = self.coroutine(id) {
            coroutine.frame = Some(saved);
            match at {
                Suspension::Start => coroutine.state = CoroutineState::Start,
                Suspension::Yield => coroutine.state = CoroutineState::Suspended,
                Suspension::Await => {}
            }
        }
    }

    /// Continues a suspended function until it suspends again or ends.
    pub(crate) fn resume(&mut self, id: ObjectId, completion: Completion) -> JsResult {
        self.check_native_stack()?;
        let Some(coroutine) = self.coroutine(id) else { return Ok(Value::Undefined) };
        let Some(saved) = coroutine.frame.take() else { return Ok(Value::Undefined) };
        coroutine.state = CoroutineState::Running;
        let SavedFrame { mut frame, values, at } = *saved;
        let depth = self.frames.len();
        let height = self.stack.len();
        frame.base = height + 2;
        frame.returns_promise = false;
        frame.caller_realm = self.realm;
        if let Kind::Closure(closure) = &self.heap[match values.first() {
            Some(Value::Object(f)) => *f,
            _ => id,
        }]
        .kind
        {
            self.realm = closure.realm;
        }
        self.stack.extend(values);
        self.frames.push(frame);
        let mut error = None;
        match (at, completion) {
            (Suspension::Start, _) => {}
            (Suspension::Await, Completion::Throw(value)) => error = Some(Error::Exception(value)),
            (Suspension::Await, completion) => self.stack.push(completion.value()),
            (Suspension::Yield, completion) => self.push_resumption(completion),
        }
        let result = self.run(depth, error);
        self.stack.truncate(height);
        result
    }

    /// Pushes what a `yield` evaluates to: the value sent in, and how.
    pub(crate) fn push_resumption(&mut self, completion: Completion) {
        let (value, how) = match completion {
            Completion::Normal(value) => (value, crate::compiler::RESUME_NEXT),
            Completion::Throw(value) => (value, crate::compiler::RESUME_THROW),
            Completion::Return(value) => (value, crate::compiler::RESUME_RETURN),
        };
        self.stack.push(value);
        self.stack.push(Value::Number(how));
    }

    /// Creates the object for the generator function that is running.
    pub(crate) fn create_generator(&mut self, function: ObjectId, is_async: bool) -> JsResult<ObjectId> {
        let default: fn(&Intrinsics) -> ObjectId =
            if is_async { |i| i.async_generator_prototype } else { |i| i.generator_prototype };
        let coroutine = Coroutine {
            kind: if is_async { CoroutineKind::AsyncGenerator } else { CoroutineKind::Generator },
            state: CoroutineState::Start,
            frame: None,
            promise: None,
            queue: VecDeque::new(),
        };
        self.create_from(function.into(), default, Kind::Generator(Box::new(coroutine)))
    }

    /// `next`, `throw` and `return` of synchronous generators.
    pub(crate) fn resume_generator(&mut self, id: ObjectId, completion: Completion) -> JsResult {
        let Some(coroutine) = self.coroutine(id) else { return Ok(Value::Undefined) };
        match (coroutine.state, completion) {
            (CoroutineState::Running, _) => return self.throw_type("Generator is already running"),
            (CoroutineState::Start, Completion::Throw(_) | Completion::Return(_)) => {
                coroutine.state = CoroutineState::Done;
                coroutine.frame = None;
            }
            (CoroutineState::Start | CoroutineState::Suspended, _) => return self.resume(id, completion),
            _ => {}
        }
        match completion {
            Completion::Normal(_) => Ok(self.iterator_object(Value::Undefined, true)),
            Completion::Throw(value) => Err(Error::Exception(value)),
            Completion::Return(value) => Ok(self.iterator_object(value, true)),
        }
    }

    /// Deals with the end of a coroutine's function. Returns what its caller or resumer gets.
    pub(crate) fn finish_coroutine(
        &mut self,
        id: ObjectId,
        result: JsResult,
        returns_promise: bool,
    ) -> JsResult {
        let Some(coroutine) = self.coroutine(id) else { return result };
        coroutine.state = CoroutineState::Done;
        coroutine.frame = None;
        let (kind, promise) = (coroutine.kind, coroutine.promise);
        if let Err(Error::Terminated) = result {
            return result;
        }
        match (kind, promise) {
            (CoroutineKind::Generator, _) => {
                let value = result?;
                Ok(self.iterator_object(value, true))
            }
            (CoroutineKind::Async, Some(promise)) => {
                match result {
                    Ok(value) => self.resolve_promise(promise, value),
                    Err(Error::Exception(value)) => self.reject_promise(promise, value),
                    Err(Error::Terminated) => {}
                }
                Ok(if returns_promise { promise.into() } else { Value::Undefined })
            }
            _ => {
                let completion = match result {
                    Ok(value) => Completion::Normal(value),
                    Err(Error::Exception(value)) => Completion::Throw(value),
                    Err(error) => return Err(error),
                };
                self.complete_step(id, completion, true)?;
                self.drain_queue(id)?;
                Ok(Value::Undefined)
            }
        }
    }

    // Async functions.

    /// Suspends the running function until `promise` settles. Returns what its
    /// caller gets in the meantime.
    pub(crate) fn await_promise(&mut self, promise: ObjectId) -> JsResult {
        let Some(frame) = self.frames.last() else { return Ok(Value::Undefined) };
        let (id, returns_promise) = (frame.coroutine, frame.returns_promise);
        let Some(id) = id else { return Ok(Value::Undefined) };
        self.suspend(Suspension::Await);
        self.add_reaction(promise, Reaction::Await(id));
        let result = self.coroutine(id).and_then(|c| c.promise);
        Ok(match (returns_promise, result) {
            (true, Some(promise)) => promise.into(),
            _ => Value::Undefined,
        })
    }

    // Async generators.

    /// `next`, `throw` and `return` of async generators.
    pub(crate) fn enqueue_async_generator(&mut self, this: Value, completion: Completion) -> JsResult {
        let constructor = self.intrinsics().promise.into();
        let capability = self.new_capability(constructor)?;
        let id = match this {
            Value::Object(id)
                if self.coroutine(id).is_some_and(|c| c.kind == CoroutineKind::AsyncGenerator) =>
            {
                id
            }
            _ => {
                let error = self.new_error(ErrorKind::Type, "Receiver is not an async generator");
                self.call(capability.reject, Value::Undefined, &[error.into()])?;
                return Ok(capability.promise);
            }
        };
        let Some(coroutine) = self.coroutine(id) else { return Ok(capability.promise) };
        let mut state = coroutine.state;
        if state == CoroutineState::Start && !matches!(completion, Completion::Normal(_)) {
            coroutine.state = CoroutineState::Done;
            coroutine.frame = None;
            state = CoroutineState::Done;
        }
        if state == CoroutineState::Done {
            match completion {
                Completion::Normal(_) => {
                    let result = self.iterator_object(Value::Undefined, true);
                    self.call(capability.resolve, Value::Undefined, &[result])?;
                    return Ok(capability.promise);
                }
                Completion::Throw(value) => {
                    self.call(capability.reject, Value::Undefined, &[value])?;
                    return Ok(capability.promise);
                }
                Completion::Return(_) => {}
            }
        }
        if let Some(coroutine) = self.coroutine(id) {
            coroutine.queue.push_back((completion, capability));
        }
        match state {
            CoroutineState::Done => self.await_return(id)?,
            CoroutineState::Start | CoroutineState::Suspended => {
                self.resume(id, completion)?;
            }
            CoroutineState::Running | CoroutineState::AwaitingReturn => {}
        }
        Ok(capability.promise)
    }

    /// The completion the oldest request resumes the generator with.
    pub(crate) fn next_request(&mut self, id: ObjectId) -> Option<Completion> {
        self.coroutine(id)?.queue.front().map(|(completion, _)| *completion)
    }

    /// `AsyncGeneratorCompleteStep`: answers the oldest request.
    pub(crate) fn complete_step(&mut self, id: ObjectId, completion: Completion, done: bool) -> JsResult<()> {
        let Some((_, capability)) = self.coroutine(id).and_then(|c| c.queue.pop_front()) else {
            return Ok(());
        };
        let Capability { resolve, reject, .. } = capability;
        match completion {
            Completion::Throw(value) => self.call(reject, Value::Undefined, &[value])?,
            Completion::Normal(value) | Completion::Return(value) => {
                let result = self.iterator_object(value, done);
                self.call(resolve, Value::Undefined, &[result])?
            }
        };
        Ok(())
    }

    /// `AsyncGeneratorDrainQueue`: answers what is left after the end.
    fn drain_queue(&mut self, id: ObjectId) -> JsResult<()> {
        loop {
            let Some(completion) = self.next_request(id) else {
                if let Some(coroutine) = self.coroutine(id) {
                    coroutine.state = CoroutineState::Done;
                }
                return Ok(());
            };
            match completion {
                Completion::Return(_) => return self.await_return(id),
                Completion::Normal(_) => {
                    self.complete_step(id, Completion::Normal(Value::Undefined), true)?;
                }
                throw @ Completion::Throw(_) => self.complete_step(id, throw, true)?,
            }
        }
    }

    /// `AsyncGeneratorAwaitReturn`: waits for the value of a `return` request.
    fn await_return(&mut self, id: ObjectId) -> JsResult<()> {
        let Some(completion) = self.next_request(id) else { return Ok(()) };
        if let Some(coroutine) = self.coroutine(id) {
            coroutine.state = CoroutineState::AwaitingReturn;
        }
        let constructor = self.intrinsics().promise;
        let promise = match self.promise_resolve(constructor, completion.value()) {
            Ok(promise) => promise,
            Err(Error::Exception(value)) => {
                self.complete_step(id, Completion::Throw(value), true)?;
                return self.drain_queue(id);
            }
            Err(error) => return Err(error),
        };
        let on_fulfilled = self.new_closure(return_fulfilled, 1, vec![id.into()]);
        let on_rejected = self.new_closure(return_rejected, 1, vec![id.into()]);
        self.add_reaction(promise, Reaction::Then { capability: None, on_fulfilled, on_rejected });
        Ok(())
    }

    fn finish_return_request(&mut self, call: &Call, completion: Completion) -> JsResult {
        if let Value::Object(id) = call.capture(self, 0) {
            self.complete_step(id, completion, true)?;
            self.drain_queue(id)?;
        }
        Ok(Value::Undefined)
    }
}

fn return_fulfilled(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    vm.finish_return_request(call, Completion::Normal(value))
}

fn return_rejected(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    vm.finish_return_request(call, Completion::Throw(value))
}
