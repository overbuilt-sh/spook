//! Instructions that are not worth a place in the loop.

use super::coroutine::Suspension;
use super::interpreter::Flow;
use super::*;
use crate::compiler::{ErrorCode, FINALLY_THROW, Op, RESUME_NEXT, RESUME_THROW};
use crate::heap::{AtomKind, Completion, CoroutineKind};

/// Calls what is on the stack below `count` arguments, which is in this register.
fn call_or_tail_call(code: &Code, pc: usize, count: usize, register: usize) -> Flow {
    if code.is_tail_call(pc, register) {
        Flow::TailCall(count)
    } else {
        Flow::Call { count, new_target: Packed::UNDEFINED }
    }
}

impl Vm {
    /// Runs the instruction before `pc` of the topmost frame, which works on the real stack.
    #[inline(never)]
    pub(super) fn run_on_stack(
        &mut self,
        op: Op,
        code: &Rc<Code>,
        pc: usize,
        base: usize,
        environment: Option<EnvironmentId>,
    ) -> JsResult<Flow> {
        macro_rules! frame {
            () => {
                match self.frames.last_mut() {
                    Some(frame) => frame,
                    None => return Ok(Flow::Stop),
                }
            };
        }
        macro_rules! push {
            ($e:expr) => {{
                let value = $e;
                self.push(value);
            }};
        }
        match op {
            // Variables.
            Op::LoadEnv { depth, slot } => {
                let id = self.environment_at(environment, depth);
                push!(self.heap.environments[id].slots[slot as usize].get());
            }
            Op::StoreEnv { depth, slot } => {
                let value = self.pop();
                let id = self.environment_at(environment, depth);
                self.heap.environments[id].slots[slot as usize] = value.into();
            }
            Op::LoadReference { depth, slot } => {
                let id = self.environment_at(environment, depth);
                let value = self.heap.environments[id].slots[slot as usize].get();
                push!(self.dereference(value));
            }
            Op::ThrowConstant(name) => {
                let _ = name;
                return self.throw_type("Assignment to constant variable.");
            }
            // Globals and names in objects.
            Op::LoadGlobalOrUndefined(site) => {
                let value = self.load_global(&code.sites[site as usize])?;
                self.push(value.unwrap_or_default());
            }
            Op::InitGlobalLexical(name) => {
                let value = self.pop();
                let realm = &mut self.realms[self.realm as usize];
                if let Some(index) = realm.lexical_names.get(&code.names[name as usize]) {
                    realm.lexicals[*index as usize].value = value;
                }
            }
            Op::DeclareGlobalVar(_) => {}
            Op::DeclareGlobalFunction(name) => {
                let value = self.pop();
                let deletable = code.kind == crate::syntax::ast::FunctionKind::Eval;
                self.declare_global_function(code.names[name as usize], value, deletable)?;
            }
            Op::DeclareEvalVar { depth, name } => {
                let id = self.environment_at(environment, depth);
                if let Value::Object(vars) = self.heap.environments[id].slots[0].get() {
                    let key = code.names[name as usize];
                    if self.heap.find_property(vars, key).is_none() {
                        self.heap.put(vars, key, Value::Undefined, Flags::ALL);
                    }
                }
            }
            Op::ResolveDynamic(index) => {
                push!(self.resolve_dynamic(code, index as usize, environment)?);
            }
            Op::LoadDynamic(index) => {
                let object = self.pop();
                let name = code.dynamic[index as usize].name;
                push!(self.load_dynamic(object, name, code.is_strict_at(pc))?);
            }
            Op::LoadDynamicCallee(index) => {
                let object = self.peek();
                let dynamic = &code.dynamic[index as usize];
                let function = self.load_dynamic(object, dynamic.name, code.is_strict_at(pc))?;
                self.pop();
                self.push(function);
                // Variables of an `eval` are not properties to the callee.
                let is_with = !matches!(object, Value::Object(o)
                    if self.is_eval_vars(o, environment, dynamic));
                self.push(if is_with { object } else { Value::Undefined });
            }
            Op::StoreDynamic(index) => {
                let value = self.pop();
                let object = self.pop();
                let name = code.dynamic[index as usize].name;
                self.store_dynamic(object, name, value, code.is_strict_at(pc))?;
            }
            Op::DeleteDynamic(index) => {
                let object = self.pop();
                let name = code.dynamic[index as usize].name;
                if let Value::Object(object) = object {
                    push!(self.delete(object, name.into())?.into());
                }
            }
            Op::DeleteGlobal(name) => {
                let name = code.names[name as usize];
                let realm = &self.realms[self.realm as usize];
                let deleted = !realm.lexical_names.contains_key(&name) && {
                    let global = realm.global;
                    self.delete(global, name.into())?
                };
                push!(deleted.into());
            }
            Op::LoadNewTarget => push!(frame!().new_target.get()),
            Op::LoadGlobalThis => {
                push!(self.realms[self.realm as usize].global_this.into());
            }

            // Properties.
            Op::GetProperty(site) => {
                let site = &code.sites[site as usize];
                let object = self.peek();
                let value = match self.cached_get(object.into(), site) {
                    Some(value) => value.get(),
                    None => self.get_at_site(object, site)?,
                };
                if let Some(top) = self.stack.last_mut() {
                    *top = value.into();
                }
            }
            Op::GetMethod(site) => {
                let site = &code.sites[site as usize];
                let object = self.peek();
                let value = match self.cached_get(object.into(), site) {
                    Some(value) => value.get(),
                    None => self.get_at_site(object, site)?,
                };
                let len = self.stack.len();
                self.stack[len - 1] = Packed::new(value);
                self.push(object);
            }
            Op::SetProperty(site) => {
                let site = &code.sites[site as usize];
                let object = self.peek_at(1);
                let value = self.peek();
                if !self.cached_set(object.into(), site, value.into()) {
                    self.set_at_site(object, site, value, code.is_strict_at(pc))?;
                }
                self.pop();
                self.pop();
                self.push(value);
            }
            Op::PrepareIndex => {
                let (object, key) = (self.peek_at(1), self.peek());
                if object.is_nullish() {
                    self.get_index(object, key)?;
                }
                if !matches!(key, Value::Number(_) | Value::String(_) | Value::Symbol(_)) {
                    let key = self.to_property_key(key)?;
                    let key = self.heap.key_value(key);
                    self.pop();
                    self.push(key);
                }
            }
            Op::DeleteIndex => {
                let (object, key) = (self.peek_at(1), self.peek());
                let target = self.to_object(object)?;
                let key = self.to_property_key(key)?;
                let deleted = self.delete(target, key)?;
                if !deleted && code.is_strict_at(pc) {
                    let name = self.heap.key_text(key);
                    return self.throw_type(&format!("Cannot delete property '{name}'"));
                }
                self.pop();
                self.pop();
                self.push(deleted.into());
            }
            Op::SuperBase => {
                let function = self.peek();
                let base = self.home_prototype(function)?;
                self.pop();
                self.push(base.into());
            }
            Op::GetSuper => {
                let (this, key, base) = (self.peek_at(2), self.peek_at(1), self.peek());
                let value = self.get_super(this, key, base)?;
                let len = self.stack.len();
                self.stack.truncate(len - 3);
                self.push(value);
            }
            Op::SetSuper => {
                let (this, key) = (self.peek_at(3), self.peek_at(2));
                let (base, value) = (self.peek_at(1), self.peek());
                self.set_super(this, key, base, value, code.is_strict_at(pc))?;
                let len = self.stack.len();
                self.stack.truncate(len - 4);
                self.push(value);
            }
            Op::HasPrivate => {
                let name = self.pop();
                let object = self.pop();
                let (Value::Object(object), Value::Symbol(name)) = (object, name) else {
                    return self.throw_type(
                        "Cannot use 'in' operator to search for a private field in a non-object",
                    );
                };
                push!(self.heap.find_property(object, name).is_some().into());
            }
            Op::DefinePrivate => {
                let value = self.pop();
                let name = self.pop();
                self.add_private(self.peek(), name, value, Flags::WRITABLE)?;
            }
            Op::DefinePrivateMethod(kind) => {
                let function = self.pop();
                let name = self.pop();
                self.add_private_method(self.peek(), name, function, kind)?;
            }
            Op::NewPrivateName(name) => {
                let text = self.heap[code.names[name as usize]].text.clone();
                push!(Value::Symbol(self.heap.new_symbol(Some(text), AtomKind::Private)));
            }

            // Object, array and class literals.
            Op::DefineField(site) => {
                let value = self.pop();
                self.define_field(self.peek().into(), &code.sites[site as usize], value.into());
            }
            Op::DefineIndex => {
                let (key, value) = (self.peek_at(1), self.peek());
                if let Value::Object(object) = self.peek_at(2) {
                    let key = self.to_property_key(key)?;
                    self.create_property_or_throw(object, key, value)?;
                }
                self.pop();
                self.pop();
            }
            Op::DefineMethod { kind, enumerable } => {
                let (key, function) = (self.peek_at(1), self.peek());
                self.define_method(self.peek_at(2), key, function, kind, enumerable)?;
                self.pop();
                self.pop();
            }
            Op::DefineAccessorField => {
                let (key, name) = (self.peek_at(1), self.peek());
                self.define_accessor_field(self.peek_at(2), key, name)?;
                self.pop();
                self.pop();
            }
            Op::SetPrototype => {
                let prototype = self.pop();
                if let Value::Object(object) = self.peek()
                    && (prototype.is_object() || prototype == Value::Null)
                {
                    self.heap.set_prototype(object, prototype.as_object());
                }
            }
            Op::CopyProperties => {
                let source = self.peek();
                if let Value::Object(object) = self.peek_at(1) {
                    self.copy_properties(object, source, &[])?;
                }
                self.pop();
            }
            Op::ObjectRest(count) => {
                let first = self.stack.len() - count as usize;
                let mut keys = Vec::with_capacity(count as usize);
                for index in first..self.stack.len() {
                    keys.push(self.to_property_key(self.at(index))?);
                }
                let rest = self.new_object();
                self.copy_properties(rest, self.at(first - 1), &keys)?;
                self.stack.truncate(first - 1);
                self.push(rest.into());
            }
            Op::ArrayHole => self.push_element(self.peek().into(), Packed::EMPTY),
            Op::ArraySpread => {
                let iterable = self.peek();
                let values = self.spread(iterable)?;
                self.pop();
                for value in values {
                    self.push_element(self.peek().into(), value.into());
                }
            }
            Op::AccessorPair => {
                let (key, name) = (self.peek_at(1), self.peek());
                let (get, set) = self.accessor_functions(key, name)?;
                self.pop();
                self.pop();
                push!(self.heap.new_object(None, Kind::Accessor { get: get.into(), set: set.into() }).into());
            }
            Op::InstallPrivate(kind) => {
                let value = self.pop();
                let name = self.pop();
                self.install_private(self.peek(), name, value, kind)?;
            }
            Op::NewDecorations(count) => self.new_decorations(count as usize),
            Op::AddClassElement { kind, is_static, count } => {
                self.add_class_element(kind, is_static, count.into())?;
            }
            Op::DecorateElements => self.decorate_elements()?,
            Op::DecoratedElement(index) => self.decorated_element(index),
            Op::DecorateClass => self.decorate_class()?,
            Op::InitializeElement(index) => self.initialize_element(index)?,
            Op::RunInitializers(which) => self.run_initializers(which)?,
            Op::ToPropertyKey => {
                let key = self.peek();
                if !matches!(key, Value::String(_) | Value::Symbol(_)) {
                    let key = self.to_property_key(key)?;
                    self.pop();
                    push!(self.heap.key_value(key));
                }
            }
            Op::NameFromKey { under } => {
                let (key, function) =
                    if under { (self.peek_at(2), self.peek_at(1)) } else { (self.peek_at(1), self.peek()) };
                self.name_function(function, key, "")?;
            }
            Op::ClassHeritage => {
                let parent = self.peek();
                let prototype = self.class_parent(parent)?;
                self.pop();
                self.push(prototype);
                self.push(match parent {
                    Value::Null => self.intrinsics().function_prototype.into(),
                    parent => parent,
                });
            }
            Op::ClassDefaults => {
                let intrinsics = self.intrinsics();
                let values: [Value; 2] =
                    [intrinsics.object_prototype.into(), intrinsics.function_prototype.into()];
                self.stack.extend(values.map(Packed::new));
            }
            Op::CreateClass(index) => {
                let parent = self.pop();
                let prototype_parent = self.pop();
                let function = Rc::clone(&code.functions[index as usize]);
                let class = self.new_class(function, environment, parent, prototype_parent);
                self.stack.extend(class.map(Packed::new));
            }
            Op::SetInstanceInit => {
                let init = self.pop();
                let (class, prototype) = (self.peek_at(1), self.peek());
                self.set_home(init, prototype);
                if let Value::Object(class) = class {
                    self.heap[class].kind.set_method(|method| method.instance_init = init.as_object());
                }
            }
            Op::SetHome => {
                let (object, function) = (self.peek_at(1), self.peek());
                self.set_home(function, object);
            }

            // Calls.
            Op::CallSpread => {
                let count = self.unpack_arguments()?;
                let callee = self.stack.len() - count - 2;
                return Ok(call_or_tail_call(code, pc, count, callee + 2 - base));
            }
            Op::CallSpreadLast(before) => {
                let count = before as usize + self.spread_in_place()?;
                let callee = self.stack.len() - count - 2;
                return Ok(call_or_tail_call(code, pc, count, callee + 2 - base));
            }
            Op::NewSpreadLast(before) => {
                let count = before as usize + self.spread_in_place()?;
                let at = self.stack.len() - count;
                let function = self.at(at - 1);
                if !self.is_constructor(function) {
                    let what = self.describe(function);
                    return self.throw_type(&format!("{what} is not a constructor"));
                }
                self.stack.insert(at, Packed::EMPTY);
                return Ok(Flow::Call { count, new_target: function.into() });
            }
            Op::NewSpread => {
                let function = self.peek_at(1);
                if !self.is_constructor(function) {
                    let what = self.describe(function);
                    return self.throw_type(&format!("{what} is not a constructor"));
                }
                let count = self.unpack_arguments()?;
                let at = self.stack.len() - count;
                self.stack.insert(at, Packed::EMPTY);
                return Ok(Flow::Call { count, new_target: function.into() });
            }
            Op::SuperConstructor => {
                let function = self.peek();
                let parent = self.super_constructor(function)?;
                self.pop();
                self.push(parent);
            }
            Op::SuperCall => {
                let (parent, new_target) = (self.peek_at(2), Packed::new(self.peek_at(1)));
                self.check_super_constructor(parent)?;
                let len = self.stack.len();
                self.stack[len - 2] = Packed::new(Value::Empty);
                let count = self.unpack_arguments()?;
                return Ok(Flow::Call { count, new_target });
            }
            Op::DefaultSuperCall => {
                let frame = frame!();
                let (arguments, new_target) = (frame.arguments.clone(), frame.new_target);
                let function = self.at(base - 2);
                let parent = self.super_constructor(function)?;
                self.check_super_constructor(parent)?;
                self.push(parent);
                self.push(Value::Empty);
                let count = arguments.len();
                self.stack.extend(arguments);
                return Ok(Flow::Call { count, new_target });
            }
            Op::CheckSuperOnce => {
                if !self.pop().is_empty() {
                    return self.throw_reference("Super constructor may only be called once");
                }
            }
            Op::LoadFieldInit(target) => {
                let function = self.pop();
                let init = match function {
                    Value::Object(f) => self.heap[f].kind.closure().and_then(|c| c.method.instance_init),
                    _ => None,
                };
                match init {
                    Some(init) => {
                        let this = self.peek();
                        self.push(init.into());
                        self.push(this);
                    }
                    None => return Ok(Flow::Jump(target)),
                }
            }
            Op::CallEval { count, scope } => {
                let count = count as usize;
                let at = self.stack.len() - count - 2;
                if self.at(at) == Value::Object(self.intrinsics().eval) {
                    let source = if count > 0 { self.at(at + 2) } else { Value::Undefined };
                    let context = &code.evals[scope as usize];
                    let value = self.direct_eval(source, context)?;
                    self.stack.truncate(at);
                    self.push(value);
                    return Ok(Flow::Resume);
                }
                return Ok(call_or_tail_call(code, pc, count, at + 2 - base));
            }
            Op::CallEvalSpread(scope) => {
                let count = self.unpack_arguments()?;
                let at = self.stack.len() - count - 2;
                if self.at(at) == Value::Object(self.intrinsics().eval) {
                    let source = if count > 0 { self.at(at + 2) } else { Value::Undefined };
                    let context = &code.evals[scope as usize];
                    let value = self.direct_eval(source, context)?;
                    self.stack.truncate(at);
                    self.push(value);
                    return Ok(Flow::Resume);
                }
                return Ok(call_or_tail_call(code, pc, count, at + 2 - base));
            }

            Op::JumpIfBaseEmpty(target) => {
                if self.peek_at(1).is_empty() {
                    let value = self.pop();
                    self.pop();
                    self.push(value);
                    return Ok(Flow::Jump(target));
                }
            }
            // Leaving.
            Op::ReturnDerived => {
                let this = self.pop();
                let value = self.pop();
                // What is wrong with the result is an error of the caller.
                self.realm = frame!().caller_realm as u32;
                self.stack.truncate(base - 2);
                self.frames.leave();
                let result = if value.is_object() {
                    Ok(value)
                } else if !value.is_undefined() {
                    self.throw_type("Derived constructors may only return object or undefined")
                } else if this.is_empty() {
                    self.throw_no_this()
                } else {
                    Ok(this)
                };
                return result.map(Flow::Deliver);
            }
            Op::Throw => {
                let value = self.pop();
                return Err(Error::Exception(value));
            }
            Op::ThrowError(code) => {
                return self.throw_reference(match code {
                    ErrorCode::DeleteSuper => "Unsupported reference to 'super'",
                    ErrorCode::AssignToCall => "Invalid left-hand side in assignment",
                });
            }
            Op::PushTry(target) => {
                let height = (self.stack.len() - base) as u32;
                frame!().handlers.push(Handler { target, height, environment });
            }
            Op::PopTry => {
                frame!().handlers.pop();
            }
            Op::EndFinally(slot) => {
                let at = base + slot as usize;
                if self.at(at) == Value::Number(f64::from(FINALLY_THROW)) {
                    return Err(Error::Exception(self.at(at + 1)));
                }
            }
            // Iteration.
            Op::GetIterator(slot) => {
                let value = self.peek();
                let record = self.get_iterator(value)?;
                self.pop();
                self.store_iterator(base + slot as usize, record);
            }
            Op::GetAsyncIterator(slot) => {
                let value = self.peek();
                let record = self.get_async_iterator(value)?;
                self.pop();
                self.store_iterator(base + slot as usize, record);
            }
            Op::IteratorValue(slot) => {
                let value = self.step_iterator(base + slot as usize)?;
                self.push(value.unwrap_or_default());
            }
            Op::IteratorRest(slot) => {
                push!(self.new_array(Vec::new()).into());
                while let Some(value) = self.step_iterator(base + slot as usize)? {
                    self.tick()?;
                    self.push_element(self.peek().into(), value.into());
                }
            }
            Op::IteratorClose(slot) => {
                let at = base + slot as usize;
                if self.at(at + 2) == Value::FALSE {
                    self.stack[at + 2] = Packed::new(Value::TRUE);
                    self.iterator_close(self.at(at))?;
                }
            }
            Op::IteratorCloseThrow(slot) => {
                let at = base + slot as usize;
                let error = Error::Exception(self.pop());
                if self.at(at + 2) == Value::FALSE {
                    self.stack[at + 2] = Packed::new(Value::TRUE);
                    self.close_after_error::<()>(self.at(at), error)?;
                }
                return Err(error);
            }
            Op::IteratorNext(slot) => {
                let at = base + slot as usize;
                self.stack[at + 2] = Packed::new(Value::TRUE);
                push!(self.call(self.at(at + 1), self.at(at), &[])?);
            }
            Op::IteratorReturn(slot) => {
                let at = base + slot as usize;
                let mut result = Value::Empty;
                if self.at(at + 2) == Value::FALSE {
                    self.stack[at + 2] = Packed::new(Value::TRUE);
                    let iterator = self.at(at);
                    let method = self.get_method(iterator, self.names.return_)?;
                    if !method.is_undefined() {
                        result = self.call(method, iterator, &[])?;
                    }
                }
                self.push(result);
            }
            Op::IteratorResult { slot, target } => {
                let result = self.peek();
                let Value::Object(result) = result else {
                    return self.throw_type("Iterator result is not an object");
                };
                let value = self.iterator_result(result)?;
                self.pop();
                match value {
                    Some(value) => {
                        self.stack[base + slot as usize + 2] = Packed::new(Value::FALSE);
                        self.push(value);
                    }
                    None => return Ok(Flow::Jump(target)),
                }
            }
            Op::CheckObject => {
                if !self.peek().is_object() {
                    let what = self.describe(self.peek());
                    return self.throw_type(&format!("Iterator result {what} is not an object"));
                }
            }
            Op::ToObject => {
                let object = self.to_object(self.peek())?;
                self.pop();
                self.push(object.into());
            }
            Op::GetForIn(slot) => {
                let value = self.peek();
                let iterator = self.new_for_in(value)?;
                self.pop();
                self.stack[base + slot as usize] = Packed::new(iterator);
            }
            Op::ForInStep { slot, target } => match self.step_for_in(self.at(base + slot as usize))? {
                Some(key) => self.push(key),
                None => return Ok(Flow::Jump(target)),
            },

            // Suspension.
            Op::InitialYield => {
                let function = self.at(base - 2);
                // Modules stop here too, and their loader wants the coroutine.
                let mut result = frame!().coroutine.map_or(Value::Undefined, Value::Object);
                if code.is_generator
                    && let Value::Object(function) = function
                {
                    let generator = self.create_generator(function, code.is_async)?;
                    frame!().coroutine = Some(generator);
                    result = generator.into();
                }
                self.suspend(Suspension::Start);
                return Ok(Flow::Deliver(result));
            }
            Op::Yield | Op::YieldResult => {
                let value = self.pop();
                let Some(id) = frame!().coroutine else { return Ok(Flow::Stop) };
                let kind = self.coroutine(id).map(|c| c.kind);
                if kind == Some(CoroutineKind::AsyncGenerator) {
                    self.complete_step(id, Completion::Normal(value), false)?;
                    if let Some(next) = self.next_request(id) {
                        self.push_resumption(next);
                        return Ok(Flow::Resume);
                    }
                    self.suspend(Suspension::Yield);
                    return Ok(Flow::Deliver(Value::Undefined));
                }
                let result = if matches!(op, Op::Yield) { self.iterator_object(value, false) } else { value };
                self.suspend(Suspension::Yield);
                return Ok(Flow::Deliver(result));
            }
            Op::AfterYield(target) => {
                let how = self.pop();
                if how == Value::Number(RESUME_NEXT) {
                    return Ok(Flow::Jump(target));
                } else if how == Value::Number(RESUME_THROW) {
                    let value = self.pop();
                    return Err(Error::Exception(value));
                }
            }
            Op::Await => {
                let value = self.peek();
                // Fails only before suspending.
                return self.await_awaited(value).map(Flow::Deliver);
            }
            Op::DelegateCall(slot) => {
                let result = self.delegate_call(base + slot as usize, code.is_async)?;
                self.push(result);
            }
            Op::DelegateDone(target) => {
                let Value::Object(result) = self.peek() else { return Ok(Flow::Next) };
                let done = self.get(result, self.names.done)?;
                if self.to_boolean(done) {
                    let value = self.get(result, self.names.value)?;
                    self.pop();
                    self.push(value);
                    return Ok(Flow::Jump(target));
                }
            }
            Op::IteratorResultValue => {
                let Value::Object(result) = self.peek() else { return Ok(Flow::Next) };
                let value = self.get(result, self.names.value)?;
                self.pop();
                self.push(value);
            }

            // The rest.
            Op::CreateArguments => push!(self.create_arguments()),
            Op::CreateRest(from) => {
                let arguments = &frame!().arguments;
                let rest = arguments.get(from as usize..).unwrap_or_default().to_vec();
                push!(self.new_packed_array(rest).into());
            }
            Op::ApplyArguments(local) => {
                let local = base + local as usize;
                let known = if self.at(local).is_undefined() { self.apply_own_arguments() } else { None };
                let count = match known {
                    Some(count) => count,
                    None => {
                        let object = self.late_arguments(local);
                        self.push(object);
                        2
                    }
                };
                let callee = self.stack.len() - count - 2;
                return Ok(call_or_tail_call(code, pc, count, callee + 2 - base));
            }
            Op::TemplateObject(index) => push!(self.template_object(code, index as usize)),
            Op::RegExp(index) => {
                let (source, flags, program) = &code.regexps[index as usize];
                let regexp = self.new_regexp(source.clone(), flags.clone(), Rc::clone(program));
                self.push(regexp.into());
            }
            Op::ImportCall(phase) => {
                let options = self.pop();
                let specifier = self.pop();
                push!(self.import_call(specifier, options, phase)?);
            }
            Op::ImportMeta => push!(self.import_meta()?),
            Op::NewDisposableStack => push!(self.new_disposable_stack()),
            Op::AddDisposable { slot, is_async } => {
                let value = self.pop();
                let stack = self.at(base + slot as usize);
                self.add_disposable(stack, value, is_async)?;
            }
            Op::DisposeStep(slot) => {
                push!(self.dispose_step(base + slot as usize)?);
            }
            Op::DisposeError(slot) => {
                let error = self.pop();
                self.dispose_error(base + slot as usize, error);
            }
            op => debug_assert!(false, "{op:?} should have been lowered"),
        }
        Ok(Flow::Next)
    }
}
