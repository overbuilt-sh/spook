//! The bytecode loop.

use super::coroutine::Suspension;
use super::*;
use crate::compiler::{Cache, ErrorCode, FINALLY_THROW, Op, RESUME_NEXT, RESUME_THROW, Site};
use crate::heap::{AtomKind, CoroutineKind, Elements, PropertyKey};
use crate::numeric::to_int32;
use crate::syntax::ast::{BinaryOp, MethodKind};

/// What happened to an exception.
enum Unwound {
    /// A handler of the now topmost frame has it.
    Caught,
    /// It ended an async function, which gives its caller this value instead.
    Value(Value),
}

impl Vm {
    #[inline(always)]
    fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or_default()
    }

    #[inline(always)]
    pub(super) fn peek(&self) -> Value {
        self.stack.last().copied().unwrap_or_default()
    }

    #[inline(always)]
    pub(super) fn peek_at(&self, below: usize) -> Value {
        self.stack[self.stack.len() - 1 - below]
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
                    let height = frame.base + handler.height as usize;
                    self.stack.truncate(height);
                    self.stack.push(value);
                    return Ok(Unwound::Caught);
                }
                self.heap.recent.push(value);
            }
            let (coroutine, returns_promise) = (frame.coroutine, frame.returns_promise);
            self.was_muted = frame.code.source.is_muted();
            self.stack.truncate(frame.base - 2);
            self.realm = frame.caller_realm;
            self.frames.pop();
            if let Some(coroutine) = coroutine {
                match self.finish_coroutine(coroutine, Err(error), returns_promise) {
                    Ok(value) => return Ok(Unwound::Value(value)),
                    Err(next) => error = next,
                }
            }
        }
    }

    /// Runs the topmost frame until the number of frames is back at `depth`.
    /// With `pending`, it starts by throwing that.
    pub(crate) fn run(&mut self, depth: usize, mut pending: Option<Error>) -> JsResult {
        let recent = self.heap.recent.len();
        self.was_muted &= depth > 0;
        'frame: loop {
            if let Some(error) = pending.take() {
                match self.unwind(error, depth)? {
                    Unwound::Caught => {}
                    Unwound::Value(value) => {
                        if self.frames.len() <= depth {
                            return Ok(value);
                        }
                        self.stack.push(value);
                    }
                }
            }
            let Some(frame) = self.frames.last() else { return Ok(Value::Undefined) };
            let code = Rc::clone(&frame.code);
            let mut pc = frame.pc;
            let base = frame.base;
            let mut environment = frame.environment;

            macro_rules! frame {
                () => {
                    match self.frames.last_mut() {
                        Some(frame) => frame,
                        None => return Ok(Value::Undefined),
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
            macro_rules! push {
                ($e:expr) => {{
                    let value = $e;
                    self.stack.push(value);
                }};
            }
            // Gives the result of a finished or suspended frame to whoever called it.
            macro_rules! deliver {
                ($value:expr) => {{
                    let value = $value;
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
            macro_rules! arithmetic {
                ($op:tt, $kind:expr) => {{
                    let right = self.pop();
                    let left = self.pop();
                    if let (Value::Number(a), Value::Number(b)) = (left, right) {
                        self.stack.push(Value::Number(a $op b));
                    } else {
                        push!(check!(self.binary($kind, left, right)));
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
                        match self.begin_call(count, Value::Undefined) {
                            Ok(Some(value)) => deliver!(value),
                            Ok(None) => {}
                            Err(error) => pending = Some(error),
                        }
                        continue 'frame;
                    }
                    begin_call!(count, Value::Undefined);
                }};
            }

            loop {
                let op = code.ops[pc];
                pc += 1;
                match op {
                    Op::Const(index) => push!(code.constants[index as usize]),
                    Op::Int(value) => push!(Value::Number(f64::from(value))),
                    Op::Undefined => push!(Value::Undefined),
                    Op::Null => push!(Value::Null),
                    Op::True => push!(Value::TRUE),
                    Op::False => push!(Value::FALSE),
                    Op::Empty => push!(Value::Empty),
                    Op::Pop => {
                        self.stack.pop();
                    }
                    Op::Dup => push!(self.peek()),
                    Op::Dup2 => {
                        let (a, b) = (self.peek_at(1), self.peek_at(0));
                        self.stack.extend_from_slice(&[a, b]);
                    }
                    Op::Swap => {
                        let len = self.stack.len();
                        self.stack.swap(len - 1, len - 2);
                    }
                    Op::Rot3 => {
                        let len = self.stack.len();
                        self.stack[len - 3..].rotate_right(1);
                    }
                    Op::Rot4 => {
                        let len = self.stack.len();
                        self.stack[len - 4..].rotate_right(1);
                    }
                    Op::Nip => {
                        let top = self.pop();
                        self.pop();
                        self.stack.push(top);
                    }

                    // Variables.
                    Op::LoadLocal(slot) => push!(self.stack[base + slot as usize]),
                    Op::StoreLocal(slot) => {
                        let value = self.pop();
                        self.stack[base + slot as usize] = value;
                    }
                    Op::LoadEnv { depth, slot } => {
                        let id = self.environment_at(environment, depth);
                        push!(self.heap.environments[id].slots[slot as usize]);
                    }
                    Op::StoreEnv { depth, slot } => {
                        let value = self.pop();
                        let id = self.environment_at(environment, depth);
                        self.heap.environments[id].slots[slot as usize] = value;
                    }
                    Op::LoadReference { depth, slot } => {
                        let id = self.environment_at(environment, depth);
                        let value = self.heap.environments[id].slots[slot as usize];
                        push!(self.dereference(value));
                    }
                    Op::CheckInitialized(name) => {
                        if self.peek().is_empty() {
                            check!(self.throw_uninitialized(code.names[name as usize]));
                        }
                    }
                    Op::CheckThis => {
                        if self.peek().is_empty() {
                            check!(self.throw_no_this());
                        }
                    }
                    Op::ThrowConstant(name) => {
                        let _ = name;
                        check!(self.throw_type::<()>("Assignment to constant variable."));
                    }
                    Op::PushEnv(template) => {
                        let slots = code.environments[template as usize].clone();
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

                    // Globals and names in objects.
                    Op::LoadGlobal(site) => {
                        let site = &code.sites[site as usize];
                        let value = match self.cached_global(site) {
                            Some(value) => value,
                            None => match check!(self.load_global(site)) {
                                Some(value) => value,
                                None => {
                                    let name = self.heap[site.key].text.to_string();
                                    check!(self.throw_reference(&format!("{name} is not defined")))
                                }
                            },
                        };
                        self.stack.push(value);
                    }
                    Op::LoadGlobalOrUndefined(site) => {
                        let value = check!(self.load_global(&code.sites[site as usize]));
                        self.stack.push(value.unwrap_or_default());
                    }
                    Op::StoreGlobal(site) => {
                        let value = self.pop();
                        check!(self.store_global(
                            code.sites[site as usize].key,
                            value,
                            code.is_strict_at(pc)
                        ));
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
                        check!(self.declare_global_function(code.names[name as usize], value, deletable));
                    }
                    Op::DeclareEvalVar { depth, name } => {
                        let id = self.environment_at(environment, depth);
                        if let Value::Object(vars) = self.heap.environments[id].slots[0] {
                            let key = code.names[name as usize];
                            if self.heap.find_property(vars, key).is_none() {
                                self.heap.put(vars, key, Value::Undefined, Flags::ALL);
                            }
                        }
                    }
                    Op::ResolveDynamic(index) => {
                        push!(check!(self.resolve_dynamic(&code, index as usize, environment)));
                    }
                    Op::LoadDynamic(index) => {
                        let object = self.pop();
                        let name = code.dynamic[index as usize].name;
                        push!(check!(self.load_dynamic(object, name, code.is_strict_at(pc))));
                    }
                    Op::LoadDynamicCallee(index) => {
                        let object = self.peek();
                        let dynamic = &code.dynamic[index as usize];
                        let function = check!(self.load_dynamic(object, dynamic.name, code.is_strict_at(pc)));
                        self.pop();
                        self.stack.push(function);
                        // Variables of an `eval` are not properties to the callee.
                        let is_with = !matches!(object, Value::Object(o)
                            if self.is_eval_vars(o, environment, dynamic));
                        self.stack.push(if is_with { object } else { Value::Undefined });
                    }
                    Op::StoreDynamic(index) => {
                        let value = self.pop();
                        let object = self.pop();
                        let name = code.dynamic[index as usize].name;
                        check!(self.store_dynamic(object, name, value, code.is_strict_at(pc)));
                    }
                    Op::DeleteDynamic(index) => {
                        let object = self.pop();
                        let name = code.dynamic[index as usize].name;
                        if let Value::Object(object) = object {
                            push!(check!(self.delete(object, name.into())).into());
                        }
                    }
                    Op::DeleteGlobal(name) => {
                        let name = code.names[name as usize];
                        let realm = &self.realms[self.realm as usize];
                        let deleted = !realm.lexical_names.contains_key(&name) && {
                            let global = realm.global;
                            check!(self.delete(global, name.into()))
                        };
                        push!(deleted.into());
                    }
                    Op::LoadThis => push!(self.stack[base - 1]),
                    Op::LoadCallee => push!(self.stack[base - 2]),
                    Op::LoadNewTarget => push!(frame!().new_target),
                    Op::LoadGlobalThis => {
                        push!(self.realms[self.realm as usize].global_this.into());
                    }

                    // Properties.
                    Op::GetProperty(site) => {
                        let site = &code.sites[site as usize];
                        let object = self.peek();
                        let value = match self.cached_get(object, site) {
                            Some(value) => value,
                            None => check!(self.get_at_site(object, site)),
                        };
                        if let Some(top) = self.stack.last_mut() {
                            *top = value;
                        }
                    }
                    Op::GetMethod(site) => {
                        let site = &code.sites[site as usize];
                        let object = self.peek();
                        let value = match self.cached_get(object, site) {
                            Some(value) => value,
                            None => check!(self.get_at_site(object, site)),
                        };
                        let len = self.stack.len();
                        self.stack[len - 1] = value;
                        self.stack.push(object);
                    }
                    Op::SetProperty(site) => {
                        let site = &code.sites[site as usize];
                        let object = self.peek_at(1);
                        let value = self.peek();
                        if !self.cached_set(object, site, value) {
                            check!(self.set_at_site(object, site, value, code.is_strict_at(pc)));
                        }
                        self.pop();
                        self.pop();
                        self.stack.push(value);
                    }
                    Op::GetIndex => {
                        let (object, key) = (self.peek_at(1), self.peek());
                        let value = match self.fast_index(object, key) {
                            Some(value) => value,
                            None => check!(self.get_index(object, key)),
                        };
                        self.pop();
                        self.pop();
                        self.stack.push(value);
                    }
                    Op::GetIndexMethod => {
                        let (object, key) = (self.peek_at(1), self.peek());
                        let value = check!(self.get_index(object, key));
                        self.pop();
                        self.pop();
                        self.stack.push(value);
                        self.stack.push(object);
                    }
                    Op::SetIndex => {
                        let (object, key, value) = (self.peek_at(2), self.peek_at(1), self.peek());
                        if !self.fast_set_index(object, key, value) {
                            check!(self.set_index(object, key, value, code.is_strict_at(pc)));
                        }
                        let len = self.stack.len();
                        self.stack.truncate(len - 3);
                        self.stack.push(value);
                    }
                    Op::PrepareIndex => {
                        let (object, key) = (self.peek_at(1), self.peek());
                        if object.is_nullish() {
                            check!(self.get_index(object, key));
                        }
                        if !matches!(key, Value::Number(_) | Value::String(_) | Value::Symbol(_)) {
                            let key = check!(self.to_property_key(key));
                            let key = self.heap.key_value(key);
                            self.pop();
                            self.stack.push(key);
                        }
                    }
                    Op::DeleteIndex => {
                        let (object, key) = (self.peek_at(1), self.peek());
                        let target = check!(self.to_object(object));
                        let key = check!(self.to_property_key(key));
                        let deleted = check!(self.delete(target, key));
                        if !deleted && code.is_strict_at(pc) {
                            let name = self.heap.key_text(key);
                            check!(self.throw_type::<()>(&format!("Cannot delete property '{name}'")));
                        }
                        self.pop();
                        self.pop();
                        self.stack.push(deleted.into());
                    }
                    Op::SuperBase => {
                        let function = self.peek();
                        let base = check!(self.home_prototype(function));
                        self.pop();
                        self.stack.push(base.into());
                    }
                    Op::GetSuper => {
                        let (this, key, base) = (self.peek_at(2), self.peek_at(1), self.peek());
                        let value = check!(self.get_super(this, key, base));
                        let len = self.stack.len();
                        self.stack.truncate(len - 3);
                        self.stack.push(value);
                    }
                    Op::SetSuper => {
                        let (this, key) = (self.peek_at(3), self.peek_at(2));
                        let (base, value) = (self.peek_at(1), self.peek());
                        check!(self.set_super(this, key, base, value, code.is_strict_at(pc)));
                        let len = self.stack.len();
                        self.stack.truncate(len - 4);
                        self.stack.push(value);
                    }
                    Op::GetPrivate => {
                        let (object, name) = (self.peek_at(1), self.peek());
                        let value = check!(self.get_private(object, name));
                        self.pop();
                        self.pop();
                        self.stack.push(value);
                    }
                    Op::SetPrivate => {
                        let (object, name, value) = (self.peek_at(2), self.peek_at(1), self.peek());
                        check!(self.set_private(object, name, value));
                        let len = self.stack.len();
                        self.stack.truncate(len - 3);
                        self.stack.push(value);
                    }
                    Op::HasPrivate => {
                        let name = self.pop();
                        let object = self.pop();
                        let (Value::Object(object), Value::Symbol(name)) = (object, name) else {
                            check!(self.throw_type::<()>(
                                "Cannot use 'in' operator to search for a private field in a non-object"
                            ));
                            continue;
                        };
                        push!(self.heap.find_property(object, name).is_some().into());
                    }
                    Op::DefinePrivate => {
                        let value = self.pop();
                        let name = self.pop();
                        check!(self.add_private(self.peek(), name, value, Flags::WRITABLE));
                    }
                    Op::DefinePrivateMethod(kind) => {
                        let function = self.pop();
                        let name = self.pop();
                        check!(self.add_private_method(self.peek(), name, function, kind));
                    }
                    Op::NewPrivateName(name) => {
                        let text = self.heap[code.names[name as usize]].text.clone();
                        push!(Value::Symbol(self.heap.new_symbol(Some(text), AtomKind::Private)));
                    }

                    // Object, array and class literals.
                    Op::NewObject => push!(self.new_object().into()),
                    Op::NewArray => push!(self.new_array(Vec::new()).into()),
                    Op::DefineField(site) => {
                        let value = self.pop();
                        self.define_field(&code.sites[site as usize], value);
                    }
                    Op::DefineIndex => {
                        let (key, value) = (self.peek_at(1), self.peek());
                        if let Value::Object(object) = self.peek_at(2) {
                            let key = check!(self.to_property_key(key));
                            check!(self.create_property_or_throw(object, key, value));
                        }
                        self.pop();
                        self.pop();
                    }
                    Op::DefineMethod { kind, enumerable } => {
                        let (key, function) = (self.peek_at(1), self.peek());
                        check!(self.define_method(self.peek_at(2), key, function, kind, enumerable));
                        self.pop();
                        self.pop();
                    }
                    Op::DefineAccessorField => {
                        let (key, name) = (self.peek_at(1), self.peek());
                        check!(self.define_accessor_field(self.peek_at(2), key, name));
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
                            check!(self.copy_properties(object, source, &[]));
                        }
                        self.pop();
                    }
                    Op::ObjectRest(count) => {
                        let first = self.stack.len() - count as usize;
                        let mut keys = Vec::with_capacity(count as usize);
                        for index in first..self.stack.len() {
                            keys.push(check!(self.to_property_key(self.stack[index])));
                        }
                        let rest = self.new_object();
                        check!(self.copy_properties(rest, self.stack[first - 1], &keys));
                        self.stack.truncate(first - 1);
                        self.stack.push(rest.into());
                    }
                    Op::ArrayPush => {
                        let value = self.pop();
                        self.push_element(value);
                    }
                    Op::ArrayHole => self.push_element(Value::Empty),
                    Op::ArraySpread => {
                        let iterable = self.peek();
                        let values = check!(self.spread(iterable));
                        self.pop();
                        for value in values {
                            self.push_element(value);
                        }
                    }
                    Op::AccessorPair => {
                        let (key, name) = (self.peek_at(1), self.peek());
                        let (get, set) = check!(self.accessor_functions(key, name));
                        self.pop();
                        self.pop();
                        push!(self.heap.new_object(None, Kind::Accessor { get, set }).into());
                    }
                    Op::InstallPrivate(kind) => {
                        let value = self.pop();
                        let name = self.pop();
                        check!(self.install_private(self.peek(), name, value, kind));
                    }
                    Op::NewDecorations(count) => self.new_decorations(count as usize),
                    Op::AddClassElement { kind, is_static, count } => {
                        check!(self.add_class_element(kind, is_static, count.into()));
                    }
                    Op::DecorateElements => check!(self.decorate_elements()),
                    Op::DecoratedElement(index) => self.decorated_element(index),
                    Op::DecorateClass => check!(self.decorate_class()),
                    Op::InitializeElement(index) => check!(self.initialize_element(index)),
                    Op::RunInitializers(which) => check!(self.run_initializers(which)),
                    Op::ToPropertyKey => {
                        let key = self.peek();
                        if !matches!(key, Value::String(_) | Value::Symbol(_)) {
                            let key = check!(self.to_property_key(key));
                            self.pop();
                            push!(self.heap.key_value(key));
                        }
                    }
                    Op::Closure(index) => {
                        let function = Rc::clone(&code.functions[index as usize]);
                        push!(self.new_function(function, environment).into());
                    }
                    Op::NameFromKey { under } => {
                        let (key, function) = if under {
                            (self.peek_at(2), self.peek_at(1))
                        } else {
                            (self.peek_at(1), self.peek())
                        };
                        check!(self.name_function(function, key, ""));
                    }
                    Op::ClassHeritage => {
                        let parent = self.peek();
                        let prototype = check!(self.class_parent(parent));
                        self.pop();
                        self.stack.push(prototype);
                        self.stack.push(match parent {
                            Value::Null => self.intrinsics().function_prototype.into(),
                            parent => parent,
                        });
                    }
                    Op::ClassDefaults => {
                        let intrinsics = self.intrinsics();
                        let values: [Value; 2] =
                            [intrinsics.object_prototype.into(), intrinsics.function_prototype.into()];
                        self.stack.extend(values);
                    }
                    Op::CreateClass(index) => {
                        let parent = self.pop();
                        let prototype_parent = self.pop();
                        let function = Rc::clone(&code.functions[index as usize]);
                        let class = self.new_class(function, environment, parent, prototype_parent);
                        self.stack.extend(class);
                    }
                    Op::SetInstanceInit => {
                        let init = self.pop();
                        let (class, prototype) = (self.peek_at(1), self.peek());
                        self.set_home(init, prototype);
                        if let Value::Object(class) = class
                            && let Kind::Closure(closure) = &mut self.heap[class].kind
                        {
                            closure.instance_init = init.as_object();
                        }
                    }
                    Op::SetHome => {
                        let (object, function) = (self.peek_at(1), self.peek());
                        self.set_home(function, object);
                    }

                    // Calls.
                    Op::Call(count) => {
                        safe_point!();
                        begin_call!(count as usize, Value::Undefined);
                    }
                    Op::TailCall(count) => {
                        safe_point!();
                        tail_call!(count as usize);
                    }
                    Op::CallSpread => {
                        safe_point!();
                        let count = check!(self.unpack_arguments());
                        if code.is_tail_call(pc) {
                            tail_call!(count);
                        } else {
                            begin_call!(count, Value::Undefined);
                        }
                    }
                    Op::New(count) => {
                        safe_point!();
                        let at = self.stack.len() - count as usize;
                        let function = self.stack[at - 1];
                        if !self.is_constructor(function) {
                            let what = self.describe(function);
                            check!(self.throw_type::<()>(&format!("{what} is not a constructor")));
                        }
                        self.stack.insert(at, Value::Empty);
                        begin_call!(count as usize, function);
                    }
                    Op::NewSpread => {
                        safe_point!();
                        let function = self.peek_at(1);
                        if !self.is_constructor(function) {
                            let what = self.describe(function);
                            check!(self.throw_type::<()>(&format!("{what} is not a constructor")));
                        }
                        let count = check!(self.unpack_arguments());
                        let at = self.stack.len() - count;
                        self.stack.insert(at, Value::Empty);
                        begin_call!(count, function);
                    }
                    Op::SuperConstructor => {
                        let function = self.peek();
                        let parent = check!(self.super_constructor(function));
                        self.pop();
                        self.stack.push(parent);
                    }
                    Op::SuperCall => {
                        safe_point!();
                        let (parent, new_target) = (self.peek_at(2), self.peek_at(1));
                        check!(self.check_super_constructor(parent));
                        let len = self.stack.len();
                        self.stack[len - 2] = Value::Empty;
                        let count = check!(self.unpack_arguments());
                        begin_call!(count, new_target);
                    }
                    Op::DefaultSuperCall => {
                        let frame = frame!();
                        let (arguments, new_target) = (frame.arguments.clone(), frame.new_target);
                        let function = self.stack[base - 2];
                        let parent = check!(self.super_constructor(function));
                        check!(self.check_super_constructor(parent));
                        self.stack.push(parent);
                        self.stack.push(Value::Empty);
                        let count = arguments.len();
                        self.stack.extend(arguments);
                        begin_call!(count, new_target);
                    }
                    Op::CheckSuperOnce => {
                        if !self.pop().is_empty() {
                            check!(self.throw_reference::<()>("Super constructor may only be called once"));
                        }
                    }
                    Op::LoadFieldInit(target) => {
                        let function = self.pop();
                        let init = match function {
                            Value::Object(f) => match &self.heap[f].kind {
                                Kind::Closure(closure) => closure.instance_init,
                                _ => None,
                            },
                            _ => None,
                        };
                        match init {
                            Some(init) => {
                                let this = self.peek();
                                self.stack.push(init.into());
                                self.stack.push(this);
                            }
                            None => pc = target as usize,
                        }
                    }
                    Op::CallEval { count, scope } => {
                        safe_point!();
                        let count = count as usize;
                        let at = self.stack.len() - count - 2;
                        if self.stack[at] == Value::Object(self.intrinsics().eval) {
                            let source = if count > 0 { self.stack[at + 2] } else { Value::Undefined };
                            let context = &code.evals[scope as usize];
                            let value = check!(self.direct_eval(source, context));
                            self.stack.truncate(at);
                            self.stack.push(value);
                        } else {
                            if code.is_tail_call(pc) {
                                tail_call!(count);
                            } else {
                                begin_call!(count, Value::Undefined);
                            }
                        }
                    }
                    Op::CallEvalSpread(scope) => {
                        safe_point!();
                        let count = check!(self.unpack_arguments());
                        let at = self.stack.len() - count - 2;
                        if self.stack[at] == Value::Object(self.intrinsics().eval) {
                            let source = if count > 0 { self.stack[at + 2] } else { Value::Undefined };
                            let context = &code.evals[scope as usize];
                            let value = check!(self.direct_eval(source, context));
                            self.stack.truncate(at);
                            self.stack.push(value);
                        } else {
                            if code.is_tail_call(pc) {
                                tail_call!(count);
                            } else {
                                begin_call!(count, Value::Undefined);
                            }
                        }
                    }

                    // Operators.
                    Op::Not => {
                        let value = self.pop();
                        push!((!self.to_boolean(value)).into());
                    }
                    Op::Negate => match self.pop() {
                        Value::Number(n) => self.stack.push(Value::Number(-n)),
                        value => push!(check!(self.negate(value))),
                    },
                    Op::ToNumber => {
                        let value = self.pop();
                        push!(Value::Number(check!(self.to_number(value))));
                    }
                    Op::ToNumeric => {
                        let value = self.peek();
                        if !matches!(value, Value::Number(_)) {
                            let value = match check!(self.to_numeric(value)) {
                                super::convert::Numeric::Number(n) => Value::Number(n),
                                super::convert::Numeric::BigInt(b) => Value::BigInt(b),
                            };
                            self.pop();
                            self.stack.push(value);
                        }
                    }
                    Op::BitNot => match self.pop() {
                        Value::Number(n) => self.stack.push(Value::from(!to_int32(n))),
                        value => push!(check!(self.bit_not(value))),
                    },
                    Op::Typeof => {
                        let value = self.pop();
                        let name = self.typeof_value(value);
                        push!(self.typeof_string(name));
                    }
                    Op::Increment => match self.pop() {
                        Value::Number(n) => self.stack.push(Value::Number(n + 1.0)),
                        value => push!(check!(self.step(value, 1))),
                    },
                    Op::Decrement => match self.pop() {
                        Value::Number(n) => self.stack.push(Value::Number(n - 1.0)),
                        value => push!(check!(self.step(value, -1))),
                    },
                    Op::IncrementLocal(slot) => {
                        let at = base + slot as usize;
                        if let Value::Number(n) = &mut self.stack[at] {
                            *n += 1.0;
                        } else {
                            let value = self.stack[at];
                            self.stack[at] = check!(self.step(value, 1));
                        }
                    }
                    Op::ToString => {
                        let value = self.peek();
                        if !matches!(value, Value::String(_)) {
                            let string = check!(self.to_string_id(value));
                            self.pop();
                            self.stack.push(string.into());
                        }
                    }
                    Op::Add => {
                        let right = self.pop();
                        let left = self.pop();
                        let result = match (left, right) {
                            (Value::Number(a), Value::Number(b)) => Value::Number(a + b),
                            (Value::String(a), Value::String(b)) => check!(self.concat(a, b)),
                            _ => check!(self.add(left, right)),
                        };
                        self.stack.push(result);
                    }
                    Op::Sub => arithmetic!(-, BinaryOp::Sub),
                    Op::Mul => arithmetic!(*, BinaryOp::Mul),
                    Op::Div => arithmetic!(/, BinaryOp::Div),
                    Op::Binary(op) => {
                        let right = self.pop();
                        let left = self.pop();
                        push!(check!(self.binary(op, left, right)));
                    }
                    Op::Lt => {
                        let right = self.pop();
                        let left = self.pop();
                        let result = match (left, right) {
                            (Value::Number(a), Value::Number(b)) => (a < b).into(),
                            _ => check!(self.binary(BinaryOp::Lt, left, right)),
                        };
                        self.stack.push(result);
                    }
                    Op::StrictEq => {
                        let right = self.pop();
                        let left = self.pop();
                        push!(self.strict_equals(left, right).into());
                    }

                    // Jumps.
                    Op::Jump(target) => pc = target as usize,
                    Op::Loop(target) => {
                        pc = target as usize;
                        safe_point!();
                    }
                    Op::JumpIfFalse(target) => {
                        let value = self.pop();
                        if !self.to_boolean(value) {
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfTrue(target) => {
                        let value = self.pop();
                        if self.to_boolean(value) {
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfFalseKeep(target) => {
                        if self.to_boolean(self.peek()) {
                            self.stack.pop();
                        } else {
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfTrueKeep(target) => {
                        if self.to_boolean(self.peek()) {
                            pc = target as usize;
                        } else {
                            self.stack.pop();
                        }
                    }
                    Op::JumpUnlessNullishKeep(target) => {
                        if self.peek().is_nullish() {
                            self.stack.pop();
                        } else {
                            pc = target as usize;
                        }
                    }
                    Op::JumpUnlessUndefinedKeep(target) => {
                        if self.peek().is_undefined() {
                            self.stack.pop();
                        } else {
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfNullishPop(target) => {
                        if self.peek().is_nullish() {
                            self.stack.pop();
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfCalleeNullish(target) => {
                        if self.peek_at(1).is_nullish() {
                            self.pop();
                            self.pop();
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfEmptyPop(target) => {
                        if self.peek().is_empty() {
                            self.stack.pop();
                            pc = target as usize;
                        }
                    }
                    Op::JumpIfBaseEmpty(target) => {
                        if self.peek_at(1).is_empty() {
                            let value = self.pop();
                            self.pop();
                            self.stack.push(value);
                            pc = target as usize;
                        }
                    }
                    Op::JumpUnless { op, target } => {
                        let right = self.pop();
                        let left = self.pop();
                        let holds = match (op, left, right) {
                            (BinaryOp::Lt, Value::Number(a), Value::Number(b)) => a < b,
                            (BinaryOp::Gt, Value::Number(a), Value::Number(b)) => a > b,
                            (BinaryOp::Le, Value::Number(a), Value::Number(b)) => a <= b,
                            (BinaryOp::Ge, Value::Number(a), Value::Number(b)) => a >= b,
                            (BinaryOp::StrictEq, _, _) => self.strict_equals(left, right),
                            (BinaryOp::StrictNe, _, _) => !self.strict_equals(left, right),
                            _ => check!(self.binary(op, left, right)) == Value::TRUE,
                        };
                        if !holds {
                            pc = target as usize;
                        }
                    }

                    // Leaving.
                    Op::Return => {
                        let mut value = self.pop();
                        let frame = frame!();
                        let (coroutine, returns_promise) = (frame.coroutine, frame.returns_promise);
                        if frame.is_construct && !value.is_object() {
                            value = self.stack[base - 1];
                        }
                        self.realm = frame!().caller_realm;
                        self.stack.truncate(base - 2);
                        self.frames.pop();
                        if let Some(coroutine) = coroutine {
                            self.heap.recent.push(value);
                            match self.finish_coroutine(coroutine, Ok(value), returns_promise) {
                                Ok(value) => deliver!(value),
                                Err(error) => {
                                    pending = Some(error);
                                    continue 'frame;
                                }
                            }
                        }
                        deliver!(value);
                    }
                    Op::ReturnDerived => {
                        let this = self.pop();
                        let value = self.pop();
                        // What is wrong with the result is an error of the caller.
                        self.realm = frame!().caller_realm;
                        self.stack.truncate(base - 2);
                        self.frames.pop();
                        let result = if value.is_object() {
                            Ok(value)
                        } else if !value.is_undefined() {
                            self.throw_type("Derived constructors may only return object or undefined")
                        } else if this.is_empty() {
                            self.throw_no_this()
                        } else {
                            Ok(this)
                        };
                        match result {
                            Ok(value) => deliver!(value),
                            Err(error) => {
                                pending = Some(error);
                                continue 'frame;
                            }
                        }
                    }
                    Op::Throw => {
                        let value = self.pop();
                        check!(Err(Error::Exception(value)));
                    }
                    Op::ThrowError(code) => {
                        check!(self.throw_reference::<()>(match code {
                            ErrorCode::DeleteSuper => "Unsupported reference to 'super'",
                            ErrorCode::AssignToCall => "Invalid left-hand side in assignment",
                        }));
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
                        if self.stack[at] == Value::Number(f64::from(FINALLY_THROW)) {
                            check!(Err(Error::Exception(self.stack[at + 1])));
                        }
                    }
                    Op::CheckCoercible => {
                        if self.peek().is_nullish() {
                            let what = self.describe(self.peek());
                            check!(
                                self.throw_type::<()>(&format!(
                                    "Cannot destructure '{what}' as it is {what}."
                                ))
                            );
                        }
                    }

                    // Iteration.
                    Op::GetIterator(slot) => {
                        let value = self.peek();
                        let record = check!(self.get_iterator(value));
                        self.pop();
                        self.store_iterator(base + slot as usize, record);
                    }
                    Op::GetAsyncIterator(slot) => {
                        let value = self.peek();
                        let record = check!(self.get_async_iterator(value));
                        self.pop();
                        self.store_iterator(base + slot as usize, record);
                    }
                    Op::IteratorStep { slot, target } => {
                        match check!(self.step_iterator(base + slot as usize)) {
                            Some(value) => self.stack.push(value),
                            None => pc = target as usize,
                        }
                    }
                    Op::IteratorValue(slot) => {
                        let value = check!(self.step_iterator(base + slot as usize));
                        self.stack.push(value.unwrap_or_default());
                    }
                    Op::IteratorRest(slot) => {
                        push!(self.new_array(Vec::new()).into());
                        while let Some(value) = check!(self.step_iterator(base + slot as usize)) {
                            check!(self.tick());
                            self.push_element(value);
                        }
                    }
                    Op::IteratorClose(slot) => {
                        let at = base + slot as usize;
                        if self.stack[at + 2] == Value::FALSE {
                            self.stack[at + 2] = Value::TRUE;
                            check!(self.iterator_close(self.stack[at]));
                        }
                    }
                    Op::IteratorCloseThrow(slot) => {
                        let at = base + slot as usize;
                        let error = Error::Exception(self.pop());
                        if self.stack[at + 2] == Value::FALSE {
                            self.stack[at + 2] = Value::TRUE;
                            check!(self.close_after_error::<()>(self.stack[at], error));
                        }
                        check!(Err(error));
                    }
                    Op::IteratorNext(slot) => {
                        let at = base + slot as usize;
                        self.stack[at + 2] = Value::TRUE;
                        push!(check!(self.call(self.stack[at + 1], self.stack[at], &[])));
                    }
                    Op::IteratorReturn(slot) => {
                        let at = base + slot as usize;
                        let mut result = Value::Empty;
                        if self.stack[at + 2] == Value::FALSE {
                            self.stack[at + 2] = Value::TRUE;
                            let iterator = self.stack[at];
                            let method = check!(self.get_method(iterator, self.names.return_));
                            if !method.is_undefined() {
                                result = check!(self.call(method, iterator, &[]));
                            }
                        }
                        self.stack.push(result);
                    }
                    Op::IteratorResult { slot, target } => {
                        let result = self.peek();
                        let Value::Object(result) = result else {
                            check!(self.throw_type::<()>("Iterator result is not an object"));
                            continue;
                        };
                        let value = check!(self.iterator_result(result));
                        self.pop();
                        match value {
                            Some(value) => {
                                self.stack[base + slot as usize + 2] = Value::FALSE;
                                self.stack.push(value);
                            }
                            None => pc = target as usize,
                        }
                    }
                    Op::CheckObject => {
                        if !self.peek().is_object() {
                            let what = self.describe(self.peek());
                            check!(
                                self.throw_type::<()>(&format!("Iterator result {what} is not an object"))
                            );
                        }
                    }
                    Op::ToObject => {
                        let object = check!(self.to_object(self.peek()));
                        self.pop();
                        self.stack.push(object.into());
                    }
                    Op::GetForIn(slot) => {
                        let value = self.peek();
                        let iterator = check!(self.new_for_in(value));
                        self.pop();
                        self.stack[base + slot as usize] = iterator;
                    }
                    Op::ForInStep { slot, target } => {
                        match check!(self.step_for_in(self.stack[base + slot as usize])) {
                            Some(key) => self.stack.push(key),
                            None => pc = target as usize,
                        }
                    }

                    // Suspension.
                    Op::InitialYield => {
                        frame!().pc = pc;
                        let function = self.stack[base - 2];
                        // Modules stop here too, and their loader wants the coroutine.
                        let mut result = frame!().coroutine.map_or(Value::Undefined, Value::Object);
                        if code.is_generator
                            && let Value::Object(function) = function
                        {
                            let generator = check!(self.create_generator(function, code.is_async));
                            frame!().coroutine = Some(generator);
                            result = generator.into();
                        }
                        self.suspend(Suspension::Start);
                        deliver!(result);
                    }
                    Op::Yield | Op::YieldResult => {
                        let value = self.pop();
                        frame!().pc = pc;
                        let Some(id) = frame!().coroutine else { return Ok(Value::Undefined) };
                        let kind = self.coroutine(id).map(|c| c.kind);
                        if kind == Some(CoroutineKind::AsyncGenerator) {
                            use crate::heap::Completion;
                            check!(self.complete_step(id, Completion::Normal(value), false));
                            if let Some(next) = self.next_request(id) {
                                self.push_resumption(next);
                                continue;
                            }
                            self.suspend(Suspension::Yield);
                            deliver!(Value::Undefined);
                        }
                        let result =
                            if matches!(op, Op::Yield) { self.iterator_object(value, false) } else { value };
                        self.suspend(Suspension::Yield);
                        deliver!(result);
                    }
                    Op::AfterYield(target) => {
                        let how = self.pop();
                        if how == Value::Number(RESUME_NEXT) {
                            pc = target as usize;
                        } else if how == Value::Number(RESUME_THROW) {
                            let value = self.pop();
                            check!(Err(Error::Exception(value)));
                        }
                    }
                    Op::Await => {
                        let value = self.peek();
                        frame!().pc = pc;
                        // Fails only before suspending.
                        let before = self.frames.len();
                        match self.await_awaited(value) {
                            Ok(result) => {
                                debug_assert!(self.frames.len() < before);
                                deliver!(result);
                            }
                            Err(error) => {
                                pending = Some(error);
                                continue 'frame;
                            }
                        }
                    }
                    Op::DelegateCall(slot) => {
                        let result = check!(self.delegate_call(base + slot as usize, code.is_async));
                        self.stack.push(result);
                    }
                    Op::DelegateDone(target) => {
                        let Value::Object(result) = self.peek() else { continue };
                        let done = check!(self.get(result, self.names.done));
                        if self.to_boolean(done) {
                            let value = check!(self.get(result, self.names.value));
                            self.pop();
                            self.stack.push(value);
                            pc = target as usize;
                        }
                    }
                    Op::IteratorResultValue => {
                        let Value::Object(result) = self.peek() else { continue };
                        let value = check!(self.get(result, self.names.value));
                        self.pop();
                        self.stack.push(value);
                    }

                    // The rest.
                    Op::CreateArguments => push!(self.create_arguments()),
                    Op::CreateRest(from) => {
                        let arguments = &frame!().arguments;
                        let rest = arguments.get(from as usize..).unwrap_or_default().to_vec();
                        push!(self.new_array(rest).into());
                    }
                    Op::TemplateObject(index) => push!(self.template_object(&code, index as usize)),
                    Op::RegExp(index) => {
                        let (source, flags, program) = &code.regexps[index as usize];
                        let regexp = self.new_regexp(source.clone(), flags.clone(), Rc::clone(program));
                        self.stack.push(regexp.into());
                    }
                    Op::ImportCall(phase) => {
                        let options = self.pop();
                        let specifier = self.pop();
                        push!(check!(self.import_call(specifier, options, phase)));
                    }
                    Op::ImportMeta => push!(check!(self.import_meta())),
                    Op::NewDisposableStack => push!(self.new_disposable_stack()),
                    Op::AddDisposable { slot, is_async } => {
                        let value = self.pop();
                        let stack = self.stack[base + slot as usize];
                        check!(self.add_disposable(stack, value, is_async));
                    }
                    Op::DisposeStep(slot) => {
                        push!(check!(self.dispose_step(base + slot as usize)));
                    }
                    Op::DisposeError(slot) => {
                        let error = self.pop();
                        self.dispose_error(base + slot as usize, error);
                    }
                }
            }
        }
    }

    fn await_awaited(&mut self, value: Value) -> JsResult {
        let promise_constructor = self.intrinsics().promise;
        // Resolve first, while a failure can still be thrown into the frame.
        let promise = self.promise_resolve(promise_constructor, value)?;
        self.pop();
        self.await_promise(promise)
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
    fn throw_no_this<T>(&mut self) -> JsResult<T> {
        self.throw_reference(
            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
        )
    }

    fn typeof_string(&mut self, name: &'static str) -> Value {
        let atom = self.heap.intern(&JsString::from_latin1(name.as_bytes()));
        self.heap.key_value(atom.into())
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
    fn cached_get(&self, value: Value, site: &Site) -> Option<Value> {
        let start = match value {
            Value::Object(id) => id,
            value => self.lookup_start(value)?,
        };
        let object = &self.heap.objects[start];
        let cache = site.cache.get();
        if object.shape != cache.shape {
            return match object.kind {
                Kind::Array { length, .. } if site.key == self.names.length && value.is_object() => {
                    Some(Value::from(length))
                }
                _ => None,
            };
        }
        let found = match cache.holder {
            None if cache.slot != Cache::MISSING => object.slots[cache.slot as usize],
            _ if cache.epoch != self.heap.prototype_epoch => return None,
            None => Value::Undefined,
            Some(holder) => self.heap.objects[holder].slots[cache.slot as usize],
        };
        if found.is_empty() { None } else { Some(found) }
    }

    fn get_at_site(&mut self, value: Value, site: &Site) -> JsResult {
        let key = site.key;
        if let Value::String(string) = value
            && key == self.names.length
        {
            return Ok(Value::from(self.heap.string_len(string)));
        }
        let Some(start) = self.lookup_start(value) else { return self.get_value(value, key) };
        let mut next = Some(start);
        while let Some(object) = next {
            let data = &self.heap[object];
            if data.is_exotic() || (key == self.names.length && !matches!(data.kind, Kind::Ordinary)) {
                return self.get_with(start, key.into(), value);
            }
            if let Some((slot, flags)) = self.heap.find_property(object, key) {
                let mut found = self.heap[object].slots[slot];
                if flags.is_accessor() {
                    return self.get_with(start, key.into(), value);
                }
                if found.is_empty() {
                    found = self.materialize(object, slot);
                }
                site.cache.set(Cache {
                    shape: self.heap[start].shape,
                    holder: (object != start).then_some(object),
                    slot: slot as u32,
                    epoch: self.heap.prototype_epoch,
                    ..Cache::EMPTY
                });
                return Ok(found);
            }
            next = self.heap.prototype(object);
        }
        site.cache.set(Cache {
            shape: self.heap[start].shape,
            slot: Cache::MISSING,
            epoch: self.heap.prototype_epoch,
            ..Cache::EMPTY
        });
        Ok(Value::Undefined)
    }

    #[inline(always)]
    fn cached_set(&mut self, target: Value, site: &Site, value: Value) -> bool {
        let Value::Object(id) = target else { return false };
        let cache = site.cache.get();
        let object = &mut self.heap.objects[id];
        if object.shape != cache.shape {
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
        self.heap.allocated += size_of::<Value>();
        true
    }

    fn set_at_site(&mut self, target: Value, site: &Site, value: Value, strict: bool) -> JsResult<()> {
        let key = PropertyKey::Atom(site.key);
        let Value::Object(object) = target else { return self.set_on_value(target, key, value, strict) };
        let before = self.heap[object].shape;
        if !self.set_with(object, key, value, target)? {
            if strict {
                return self.throw_read_only(key, target);
            }
            return Ok(());
        }
        if !self.heap[object].is_exotic()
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
        if after == before {
            site.cache.set(Cache { shape: after, slot: slot as u32, epoch, ..Cache::EMPTY });
        } else if self.heap.shapes.contains(before)
            && self.heap.shapes[before].is_shared
            && self.heap.shapes[before].transitions.get(&(site.key, flags)) == Some(&after)
        {
            site.cache.set(Cache { shape: before, next: after, slot: slot as u32, epoch, holder: None });
        }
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

    fn define_field(&mut self, site: &Site, value: Value) {
        let Value::Object(id) = self.peek() else { return };
        let cache = site.cache.get();
        let object = &mut self.heap.objects[id];
        if object.shape == cache.shape && self.heap.shapes.contains(cache.next) {
            object.shape = cache.next;
            object.slots.push(value);
            self.heap.allocated += size_of::<Value>();
            return;
        }
        let before = object.shape;
        self.heap.put(id, site.key, value, Flags::ALL);
        let after = self.heap[id].shape;
        if after != before
            && self.heap.shapes.contains(before)
            && self.heap.shapes[before].transitions.get(&(site.key, Flags::ALL)) == Some(&after)
        {
            site.cache.set(Cache { shape: before, next: after, ..Cache::EMPTY });
        }
    }

    #[inline(always)]
    fn fast_index(&mut self, object: Value, key: Value) -> Option<Value> {
        let (Value::Object(id), Value::Number(n)) = (object, key) else { return None };
        let index = n as u32;
        if f64::from(index) != n {
            return None;
        }
        let object = &self.heap.objects[id];
        match (&object.kind, &object.elements) {
            (Kind::TypedArray(_), _) => {
                Some(self.typed_array_get(id, Some(index as usize)).unwrap_or_default())
            }
            (Kind::Array { .. } | Kind::Ordinary, Elements::Dense(values, _)) => {
                values.get(index as usize).copied().filter(|v| !v.is_empty())
            }
            _ => None,
        }
    }

    fn get_index(&mut self, object: Value, key: Value) -> JsResult {
        if object.is_nullish() {
            let what = self.describe(object);
            let name = match key {
                Value::Object(_) => "[object]".to_owned(),
                key => self.describe(key).trim_matches('"').to_owned(),
            };
            return self.throw_type(&format!("Cannot read properties of {what} (reading '{name}')"));
        }
        let key = self.to_property_key(key)?;
        self.get_value(object, key)
    }

    #[inline(always)]
    fn fast_set_index(&mut self, object: Value, key: Value, value: Value) -> bool {
        let (Value::Object(id), Value::Number(n)) = (object, key) else { return false };
        let index = n as u32;
        if f64::from(index) != n || index == u32::MAX {
            return false;
        }
        let object = &mut self.heap.objects[id];
        let is_array = match object.kind {
            Kind::Array { .. } => true,
            Kind::Ordinary => false,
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
            self.heap.allocated += size_of::<Value>();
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

    /// Appends to the array on top of the stack.
    fn push_element(&mut self, value: Value) {
        let Value::Object(array) = self.peek() else { return };
        self.heap.allocated += size_of::<Value>();
        let object = &mut self.heap[array];
        if let Kind::Array { length, .. } = &mut object.kind {
            if let Elements::Dense(values, _) = &mut object.elements {
                // Trailing holes are only part of the length.
                values.resize(*length as usize, Value::Empty);
                values.push(value);
            }
            *length += 1;
        }
    }

    fn spread(&mut self, iterable: Value) -> JsResult<Vec<Value>> {
        // An ordinary array with the built-in iterator can be copied.
        if let Value::Object(id) = iterable
            && let Kind::Array { length, .. } = self.heap[id].kind
            && let Elements::Dense(values, _) = &self.heap[id].elements
            && values.len() == length as usize
            && !values.iter().any(|v| v.is_empty())
        {
            let values = values.clone();
            if self.array_iteration_is_untouched(id) {
                return Ok(values);
            }
        }
        self.collect_iterable(iterable)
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
    fn unpack_arguments(&mut self) -> JsResult<usize> {
        let Value::Object(array) = self.pop() else { return Ok(0) };
        let Elements::Dense(values, _) = &self.heap[array].elements else { return Ok(0) };
        let count = values.len();
        if count > super::call::MAX_ARGUMENTS {
            return self.throw_range("Too many arguments");
        }
        self.stack.extend(values.iter().map(|v| v.or_undefined()));
        Ok(count)
    }

    fn store_iterator(&mut self, at: usize, record: IteratorRecord) {
        self.stack[at] = record.iterator;
        self.stack[at + 1] = record.next;
        self.stack[at + 2] = Value::FALSE;
    }

    /// Advances the iterator in the three stack slots from `at`.
    #[inline]
    fn step_iterator(&mut self, at: usize) -> JsResult<Option<Value>> {
        if self.stack[at + 2] == Value::TRUE {
            return Ok(None);
        }
        // While `next` runs, and after it fails, the iterator must not be closed.
        self.stack[at + 2] = Value::TRUE;
        let record = IteratorRecord { iterator: self.stack[at], next: self.stack[at + 1] };
        let value = self.iterator_step(record)?;
        if value.is_some() {
            self.stack[at + 2] = Value::FALSE;
        }
        Ok(value)
    }

    /// One step of `yield*`: passes the last resumption on to the inner iterator.
    fn delegate_call(&mut self, at: usize, is_async: bool) -> JsResult {
        let (iterator, next) = (self.stack[at], self.stack[at + 1]);
        let (how, received) = (self.stack[at + 3], self.stack[at + 4]);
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

    fn define_method(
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
