//! What a host uses besides running code: its own functions and objects,
//! handles that keep values alive, jobs and errors nobody caught.

use super::*;
use crate::heap::{Elements, Host, Memory, PropertyKey};
use crate::host::{HostClass, HostData};

/// What an object is besides its properties, for copying it.
#[derive(Clone, Debug)]
pub enum Shape {
    Ordinary,
    Array(u32),
    Boolean(bool),
    Number(f64),
    String(Value),
    BigInt(Value),
    Date(f64),
    /// With its source and flags.
    RegExp(JsString, JsString),
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
    Error,
    ArrayBuffer,
    /// A typed array or `DataView`: the name of its constructor, its buffer,
    /// offset in bytes, and length in its own units if it does not follow the buffer.
    View(&'static str, ObjectId, usize, Option<usize>),
    Host,
    /// Functions, promises and others that cannot be copied.
    Other,
}

/// Keeps a value alive until it is given to [`Vm::release`].
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Persistent(u32);

impl Vm {
    // Values. Whatever the runtime returns stays valid until the next time the
    // host runs jobs or collects garbage; longer with a persistent handle.

    pub fn persist(&mut self, value: Value) -> Persistent {
        if let Some(index) = self.free_persistent.pop() {
            self.persistent[index as usize] = Some(value);
            return Persistent(index);
        }
        self.persistent.push(Some(value));
        Persistent(self.persistent.len() as u32 - 1)
    }

    pub fn persistent_value(&self, handle: &Persistent) -> Value {
        self.persistent[handle.0 as usize].unwrap_or_default()
    }

    pub fn release(&mut self, handle: Persistent) {
        self.persistent[handle.0 as usize] = None;
        self.free_persistent.push(handle.0);
    }

    /// The key for a property name.
    pub fn key(&mut self, name: &str) -> PropertyKey {
        self.js_key(&JsString::from(name))
    }

    pub fn js_key(&mut self, name: &JsString) -> PropertyKey {
        match name.as_index() {
            Some(index) => PropertyKey::Index(index),
            None => self.heap.intern(name).into(),
        }
    }

    /// The name of a property, or a symbol's description.
    pub fn key_name(&self, key: PropertyKey) -> JsString {
        self.heap.key_text(key)
    }

    pub fn is_symbol(&self, key: PropertyKey) -> bool {
        self.heap.is_symbol(key)
    }

    pub fn is_function(&self, value: Value) -> bool {
        self.is_callable(value)
    }

    /// Creates an error object, as `new TypeError(message)` does for "TypeError".
    /// Unknown names give a plain `Error`.
    pub fn new_error_named(&mut self, name: &str, message: &str) -> ObjectId {
        let kind = match name {
            "TypeError" => ErrorKind::Type,
            "RangeError" => ErrorKind::Range,
            "SyntaxError" => ErrorKind::Syntax,
            "ReferenceError" => ErrorKind::Reference,
            "EvalError" => ErrorKind::Eval,
            "URIError" => ErrorKind::Uri,
            "CompileError" => ErrorKind::Compile,
            "LinkError" => ErrorKind::Link,
            "RuntimeError" => ErrorKind::Runtime,
            "SuspendError" => ErrorKind::Suspend,
            _ => ErrorKind::Error,
        };
        self.new_error(kind, message)
    }

    /// The constructors of the errors that only WebAssembly has.
    pub fn wasm_errors(&self) -> [(&'static str, ObjectId); 4] {
        let intrinsics = self.intrinsics();
        [
            ("CompileError", intrinsics.compile_error),
            ("LinkError", intrinsics.link_error),
            ("RuntimeError", intrinsics.runtime_error),
            ("SuspendError", intrinsics.suspend_error),
        ]
    }

    // The host's side of running scripts.

    /// Runs `f`, which may call into scripts any number of times. Values it
    /// gets stay valid until it returns.
    pub fn task<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let recent = self.heap.recent.len();
        let mut result = None;
        let _ = self.enter(|vm| {
            result = Some(f(vm));
            Ok(())
        });
        self.heap.recent.truncate(recent);
        match result {
            Some(result) => result,
            None => unreachable!("enter always calls its argument"),
        }
    }

    /// How many values the running task got so far, for `forget_values`.
    pub fn value_count(&self) -> usize {
        self.heap.recent.len()
    }

    /// Lets go of the values a task got since it had `count` of them, as long
    /// tasks have to.
    pub fn forget_values(&mut self, count: usize) {
        self.heap.recent.truncate(count);
    }

    /// Collects garbage if it is time. Natives that run for long have to call
    /// this when the collector knows all values they need.
    #[inline]
    pub fn give_way(&mut self) -> JsResult<()> {
        if self.should_collect() { self.safe_point() } else { Ok(()) }
    }

    /// Asks the host whether to go on. For natives that run for long.
    pub fn check_budget(&mut self) -> JsResult<()> {
        self.check_interrupt()
    }

    /// Counts memory the host allocated for scripts, so that the collector runs
    /// often enough to free it.
    pub fn add_external_bytes(&mut self, bytes: usize) {
        self.heap.allocated += bytes;
    }

    /// The realm of the running function.
    pub fn current_realm(&self) -> u32 {
        self.realm
    }

    /// The realm of whoever called the native function that is running.
    pub fn caller_realm(&self) -> u32 {
        self.caller
    }

    /// The realm of what the host runs, which can have called functions of other
    /// realms since: <https://html.spec.whatwg.org/multipage/webappapis.html#entry>
    pub fn entry_realm(&self) -> u32 {
        // A job is of the function that it starts with.
        let first = || {
            let function = self.stack.get(self.frames.first()?.base.checked_sub(2)?)?.as_object()?;
            self.realm_of(function.into())
        };
        self.entry.or_else(first).unwrap_or(self.caller)
    }

    /// Runs `f` as something that the host starts in a realm.
    pub fn as_entry<T>(&mut self, realm: Option<u32>, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.entry, realm);
        let result = f(self);
        self.entry = outer;
        result
    }

    /// The running functions, innermost first, one per line.
    pub fn trace_stack(&self) -> String {
        self.stack_trace()
    }

    /// Gives an object another prototype, whatever scripts did to it.
    pub fn set_prototype(&mut self, object: ObjectId, prototype: Option<ObjectId>) {
        self.heap.set_prototype(object, prototype);
    }

    pub fn prototype(&self, object: ObjectId) -> Option<ObjectId> {
        self.heap.prototype(object)
    }

    /// A property's value and flags, without asking the host or running any
    /// script. Accessors have an undefined value.
    pub fn plain_property(&mut self, object: ObjectId, key: PropertyKey) -> Option<(Value, Flags)> {
        let property = self.ordinary_own_property(object, key)?;
        Some(match property.slot {
            property::Slot::Data(value) => (value, property.flags),
            property::Slot::Accessor { .. } => (Value::Undefined, property.flags),
        })
    }

    /// Whether an object has such a property itself, and shows it.
    pub fn has_enumerable(&mut self, object: ObjectId, key: PropertyKey) -> JsResult<bool> {
        let property = self.get_own_property(object, key)?;
        Ok(property.is_some_and(|property| property.flags.0 & Flags::ENUMERABLE.0 != 0))
    }

    /// The prototype for an object made by `new new_target()`.
    pub fn prototype_from(&mut self, new_target: Value, default: ObjectId) -> JsResult<ObjectId> {
        let Value::Object(target) = new_target else { return Ok(default) };
        let prototype = self.get(target, self.names.prototype)?;
        Ok(prototype.as_object().unwrap_or(default))
    }

    /// The realm a function belongs to.
    pub fn realm_of(&self, function: Value) -> Option<u32> {
        match &self.heap[function.as_object()?].kind {
            Kind::Closure { realm, .. } | Kind::Method { realm, .. } => Some(*realm),
            Kind::Native(native) => Some(native.realm),
            Kind::Bound(bound) => self.realm_of(bound.target.into()),
            Kind::Proxy(proxy) => self.realm_of(proxy.parts?.0.into()),
            _ => None,
        }
    }

    /// The values of anything that `for (const value of object)` takes.
    pub fn values_of(&mut self, iterable: Value) -> JsResult<Vec<Value>> {
        self.collect_iterable(iterable)
    }

    /// The method that makes an object iterable, or undefined.
    pub fn iterator_method(&mut self, value: Value) -> JsResult {
        self.get_method(value, self.names.sym_iterator)
    }

    pub fn symbol_iterator(&self) -> PropertyKey {
        self.names.sym_iterator.into()
    }

    pub fn symbol_async_iterator(&self) -> PropertyKey {
        self.names.sym_async_iterator.into()
    }

    /// What asynchronous iterators inherit from.
    pub fn async_iterator_prototype(&self) -> ObjectId {
        self.intrinsics().async_iterator_prototype
    }

    /// The iterator that `for await (const value of object)` uses, and its `next` method.
    pub fn async_iterator(&mut self, value: Value) -> JsResult<(Value, Value)> {
        let record = self.get_async_iterator(value)?;
        Ok((record.iterator, record.next))
    }

    pub fn symbol_to_string_tag(&self) -> PropertyKey {
        self.names.sym_to_string_tag.into()
    }

    pub fn symbol_has_instance(&self) -> PropertyKey {
        self.names.sym_has_instance.into()
    }

    pub fn symbol_is_concat_spreadable(&self) -> PropertyKey {
        self.names.sym_is_concat_spreadable.into()
    }

    pub fn symbol_to_primitive(&self) -> PropertyKey {
        self.names.sym_to_primitive.into()
    }

    pub fn symbol_unscopables(&self) -> PropertyKey {
        self.names.sym_unscopables.into()
    }

    /// The built-in object at a path such as "Array.prototype.values", as it is now.
    pub fn builtin(&mut self, path: &str) -> JsResult {
        let mut value = Value::Object(self.global());
        for name in path.split('.') {
            let key = self.key(name);
            value = self.get_value(value, key)?;
        }
        Ok(value)
    }

    /// What `Object.freeze` does at first, whatever scripts made of that.
    pub fn freeze(&mut self, object: ObjectId) -> JsResult<()> {
        self.set_integrity(object, true).map(|_| ())
    }

    /// The bytes that a typed array, `DataView` or `ArrayBuffer` shows, or
    /// `None` for other values.
    pub fn buffer_source_bytes(&self, value: Value) -> Option<Vec<u8>> {
        let (buffer, start, length) = self.buffer_source_range(value)?;
        let bytes = buffer.borrow();
        Some(bytes.get(start..start + length).unwrap_or_default().to_vec())
    }

    /// The memory behind a typed array, `DataView` or `ArrayBuffer`, and the
    /// start and length in bytes of the part it shows.
    pub fn buffer_source_range(&self, value: Value) -> Option<(Memory, usize, usize)> {
        let empty = || (Memory::default(), 0, 0);
        match &self.heap[value.as_object()?].kind {
            Kind::ArrayBuffer(buffer) => {
                let Some(bytes) = buffer.bytes.clone() else { return Some(empty()) };
                let length = buffer.length();
                Some((bytes, 0, length))
            }
            Kind::TypedArray(view) | Kind::DataView(view) => {
                let Kind::ArrayBuffer(buffer) = &self.heap[view.buffer].kind else { return None };
                let Some(bytes) = buffer.bytes.clone() else { return Some(empty()) };
                let size = view.element.size();
                let available = bytes.borrow().len().saturating_sub(view.offset);
                let length = view.length.map_or(available / size * size, |length| length * size);
                Some((bytes, view.offset, length.min(available)))
            }
            _ => None,
        }
    }

    pub fn shape(&self, object: ObjectId) -> Shape {
        match &self.heap[object].kind {
            Kind::Ordinary | Kind::Arguments(_) => Shape::Ordinary,
            Kind::Array { length, .. } => Shape::Array(*length),
            Kind::Boolean(value) => Shape::Boolean(*value),
            Kind::Number(value) => Shape::Number(*value),
            Kind::String(value) => Shape::String(Value::String(*value)),
            Kind::BigInt(value) => Shape::BigInt(Value::BigInt(*value)),
            Kind::Date(time) => Shape::Date(*time),
            Kind::RegExp(regexp) => Shape::RegExp(regexp.source.clone(), regexp.flags.clone()),
            Kind::Map(map) => Shape::Map(map.entries.iter().flatten().copied().collect()),
            Kind::Set(set) => Shape::Set(set.entries.iter().flatten().map(|(key, _)| *key).collect()),
            Kind::Error(_) => Shape::Error,
            Kind::ArrayBuffer(_) => Shape::ArrayBuffer,
            Kind::TypedArray(view) => {
                Shape::View(view.element.constructor_name(), view.buffer, view.offset, view.length)
            }
            Kind::DataView(view) => Shape::View("DataView", view.buffer, view.offset, view.length),
            Kind::Host(_) => Shape::Host,
            _ => Shape::Other,
        }
    }

    // Functions.

    /// A function that scripts can call. `length` is how many arguments it says it expects.
    pub fn new_function_from(
        &mut self,
        name: &str,
        length: u32,
        function: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
    ) -> ObjectId {
        let name = self.new_string(name);
        self.new_native(NativeFunction::Shared(Rc::new(function)), name, length, false, Vec::new())
    }

    /// Like `new_function_from`, with a value that `function_data` finds.
    pub fn new_function_with(
        &mut self,
        name: &str,
        length: u32,
        data: Value,
        function: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
    ) -> ObjectId {
        let name = self.new_string(name);
        self.new_native(NativeFunction::Shared(Rc::new(function)), name, length, false, vec![data])
    }

    /// The value that a function was made with by `new_function_with`.
    pub fn function_data(&self, function: Value) -> Option<Value> {
        match &self.heap[function.as_object()?].kind {
            Kind::Native(native) => native.captures.first().copied(),
            _ => None,
        }
    }

    /// Like `new_function_from`, for functions that `new` works on. Its
    /// `prototype` property is `prototype`.
    pub fn new_constructor(
        &mut self,
        name: &str,
        length: u32,
        prototype: ObjectId,
        function: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
    ) -> ObjectId {
        let name = self.new_string(name);
        let function = NativeFunction::Shared(Rc::new(function));
        let constructor = self.new_native(function, name, length, true, Vec::new());
        self.heap.put(constructor, self.names.prototype, prototype.into(), Flags::NONE);
        self.heap.put(prototype, self.names.constructor, constructor.into(), Flags::HIDDEN);
        constructor
    }

    /// Defines a method that loops over properties do not show, as built-ins do.
    pub fn define_function(
        &mut self,
        object: ObjectId,
        name: &str,
        length: u32,
        function: impl Fn(&mut Vm, &Call) -> JsResult + 'static,
    ) {
        let function = self.new_function_from(name, length, function);
        let key = self.key(name);
        self.heap.put(object, key, function.into(), Flags::HIDDEN);
    }

    /// Defines a property with exactly these flags, without running any script.
    pub fn define_value(&mut self, object: ObjectId, key: PropertyKey, value: Value, flags: Flags) {
        self.heap.put(object, key, value, flags);
    }

    /// Defines an accessor property. Either function may be undefined.
    pub fn define_accessor(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        get: Value,
        set: Value,
        flags: Flags,
    ) {
        self.put_accessor(object, key, get, set, flags);
    }

    pub fn construct_object(&mut self, constructor: Value, arguments: &[Value]) -> JsResult {
        self.enter(|vm| vm.construct(constructor, arguments, constructor))
    }

    // Objects.

    pub fn new_object_with_prototype(&mut self, prototype: Option<ObjectId>) -> ObjectId {
        self.heap.new_object(prototype, Kind::Ordinary)
    }

    /// Construct a fresh Date in this realm even when script replaced globalThis.Date.
    pub fn new_date(&mut self, millis: f64) -> JsResult {
        self.construct_object(self.intrinsics().date.into(), &[millis.into()])
    }

    /// Read [[DateValue]] without invoking any of the object's methods.
    pub fn date_value(&self, value: Value) -> Option<f64> {
        match self.heap[value.as_object()?].kind {
            Kind::Date(millis) => Some(millis),
            _ => None,
        }
    }

    /// An object that stands for something of the host's, found again by `id` and `data`.
    pub fn new_host_object(
        &mut self,
        class: Option<Rc<dyn HostClass>>,
        id: u64,
        data: Option<Rc<dyn HostData>>,
        prototype: Option<ObjectId>,
    ) -> ObjectId {
        let prototype = prototype.unwrap_or(self.intrinsics().object_prototype);
        self.heap.new_object(Some(prototype), Kind::Host(Box::new(Host::new(class, id, data))))
    }

    /// Has the host decide about the indexes of the global object, which gets its
    /// prototype after this.
    pub fn set_global_class(&mut self, class: Rc<dyn HostClass>) {
        assert!(class.only_indexes(), "scripts read its names all the time");
        let global = self.global();
        self.heap[global].kind = Kind::Host(Box::new(Host::new(Some(class), 0, None)));
        // What was remembered about it does not hold anymore.
        self.heap.own_shape(global);
    }

    /// Gives a new host object all that it will ever have by index. Its class
    /// has to say so, and to keep scripts from changing any of it.
    pub fn set_host_elements(&mut self, object: ObjectId, values: Vec<Value>) {
        let flags = Flags::NONE.with(Flags::ENUMERABLE, true).with(Flags::CONFIGURABLE, true);
        self.heap.allocated += values.len() * size_of::<Packed>();
        self.heap[object].elements = Elements::Dense(values.into_iter().map(Packed::new).collect(), flags);
    }

    /// Gives an object the internal slot `[[IsHTMLDDA]]`: `typeof` says that it is
    /// undefined, and conditions take it for that.
    pub fn make_undetectable(&mut self, object: ObjectId) {
        self.heap.undetectable.push(object);
    }

    /// The id of a host object, or `None` for any other value.
    pub fn host_id(&self, value: Value) -> Option<u64> {
        self.host(value).map(|host| host.id)
    }

    /// The data of a host object, if it is of this type.
    pub fn host_object_data<T: HostData>(&self, value: Value) -> Option<Rc<T>> {
        let data: Rc<dyn Any> = self.host(value)?.data.clone()?;
        data.downcast().ok()
    }

    /// The same without taking part in owning it, for a look at it.
    pub fn host_object<T: HostData>(&self, value: Value) -> Option<&T> {
        let data: &dyn Any = self.host(value)?.data.as_deref()?;
        data.downcast_ref()
    }

    fn host(&self, value: Value) -> Option<&Host> {
        match &self.heap[value.as_object()?].kind {
            Kind::Host(host) => Some(host),
            _ => None,
        }
    }

    /// The memory of an `ArrayBuffer`, shared with scripts.
    pub fn array_buffer_bytes(&self, value: Value) -> Option<Memory> {
        match &self.heap[value.as_object()?].kind {
            Kind::ArrayBuffer(buffer) => buffer.bytes.clone(),
            _ => None,
        }
    }

    /// Makes an `ArrayBuffer` or `SharedArrayBuffer` over memory that the host
    /// keeps using. Scripts cannot detach it. With a maximum they can resize it,
    /// for which the host has to `set_resizer`.
    pub fn new_buffer_over(
        &mut self,
        bytes: crate::heap::SharedBytes,
        max_length: Option<usize>,
        is_shared: bool,
    ) -> ObjectId {
        let intrinsics = self.intrinsics();
        let prototype = if is_shared {
            intrinsics.shared_array_buffer_prototype
        } else {
            intrinsics.array_buffer_prototype
        };
        // The memory may grow without this.
        let fixed_length = (is_shared && max_length.is_none()).then(|| bytes.borrow().len());
        let buffer = crate::heap::Buffer {
            bytes: Some(Memory::Local(bytes)),
            max_length,
            fixed_length,
            is_shared,
            is_immutable: false,
            is_pinned: true,
        };
        self.heap.new_object(Some(prototype), Kind::ArrayBuffer(Box::new(buffer)))
    }

    /// Sets what resizes buffers over memory of the host's.
    pub fn set_resizer(&mut self, resize: fn(&mut Vm, ObjectId, usize) -> JsResult<()>) {
        self.resizer = Some(resize);
    }

    /// `ToBigInt64`
    pub fn to_big_int64(&mut self, value: Value) -> JsResult<i64> {
        let value = self.to_bigint(value)?;
        Ok(i64::try_from(&value).unwrap_or_else(|_| {
            i64::try_from(wrap_bigint(&value, 64, true)).expect("this is how it was wrapped")
        }))
    }

    /// A value as a BigInt of 64 bits without a sign, or `None` if it is none.
    pub fn to_big_uint64(&mut self, value: Value) -> JsResult<Option<u64>> {
        Ok(u64::try_from(self.to_bigint(value)?).ok())
    }

    pub fn new_big_int(&mut self, value: impl Into<num_bigint::BigInt>) -> Value {
        self.heap.new_bigint(value.into())
    }

    /// Whether scripts can take the memory away from an `ArrayBuffer`.
    pub fn is_detachable_buffer(&self, buffer: ObjectId) -> bool {
        matches!(&self.heap[buffer].kind, Kind::ArrayBuffer(b) if !(b.is_shared || b.is_immutable || b.is_pinned))
    }

    /// Takes the memory away from an `ArrayBuffer`, as transferring it does.
    pub fn detach_array_buffer(&mut self, buffer: ObjectId) {
        self.detach(buffer);
    }

    /// Moves the memory of an `ArrayBuffer` to a new one of fixed length, if it
    /// may be taken away.
    pub fn transfer_array_buffer(&mut self, buffer: ObjectId) -> JsResult<ObjectId> {
        let bytes = match &mut self.heap[buffer].kind {
            Kind::ArrayBuffer(b) if !(b.is_shared || b.is_immutable || b.is_pinned) => b.bytes.take(),
            _ => None,
        };
        let Some(bytes) = bytes else { return self.throw_type("The ArrayBuffer cannot be detached") };
        let new = self.new_array_buffer(Vec::new());
        if let Kind::ArrayBuffer(buffer) = &mut self.heap[new].kind {
            buffer.bytes = Some(bytes);
        }
        Ok(new)
    }

    /// Whether the memory of an `ArrayBuffer`, or of what shows one, was taken away.
    pub fn is_detached(&self, value: Value) -> bool {
        let kind = |object: ObjectId| &self.heap[object].kind;
        let kind = match value.as_object().map(kind) {
            Some(Kind::TypedArray(view) | Kind::DataView(view)) => &self.heap[view.buffer].kind,
            Some(kind) => kind,
            None => return false,
        };
        matches!(kind, Kind::ArrayBuffer(buffer) if buffer.bytes.is_none())
    }

    /// Whether this is an `ArrayBuffer` that is neither shared nor resizable.
    pub fn is_plain_buffer(&self, buffer: ObjectId) -> bool {
        matches!(&self.heap[buffer].kind, Kind::ArrayBuffer(b) if !b.is_shared && b.max_length.is_none())
    }

    /// Whether other threads may have the memory of a buffer or a view.
    pub fn is_shared_buffer(&self, object: ObjectId) -> bool {
        match &self.heap[object].kind {
            Kind::ArrayBuffer(buffer) => buffer.is_shared,
            Kind::TypedArray(view) | Kind::DataView(view) => self.is_shared_buffer(view.buffer),
            _ => false,
        }
    }

    /// Whether scripts can resize an `ArrayBuffer` or `SharedArrayBuffer`.
    pub fn is_resizable_buffer(&self, buffer: ObjectId) -> bool {
        matches!(&self.heap[buffer].kind, Kind::ArrayBuffer(b) if b.max_length.is_some())
    }

    // Realms.

    /// Runs `f` with another realm as the current one.
    pub fn in_realm<T>(&mut self, realm: u32, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.realm, realm);
        self.outer_realms.push(outer);
        let result = f(self);
        self.outer_realms.pop();
        self.realm = outer;
        result
    }

    /// What `this` is at the top level.
    pub fn global_this(&self) -> ObjectId {
        self.realms[self.realm as usize].global_this
    }

    /// Makes scripts see `this` as `object` at the top level, as `window` proxies need.
    pub fn set_global_this(&mut self, object: ObjectId) {
        let realm = self.realm as usize;
        self.realms[realm].global_this = object;
        let key = self.key("globalThis");
        let global = self.global();
        self.heap.put(global, key, object.into(), Flags::HIDDEN);
    }

    /// Lets no script keep the global object from getting more properties, as
    /// it is with windows.
    pub fn keep_extensible(&mut self) {
        self.realms[self.realm as usize].stays_extensible = true;
    }

    // The host's own state.

    /// Has something decide what text may become code.
    pub fn set_code_guard(&mut self, guard: CodeGuard) {
        self.code_guard = Some(guard);
    }

    pub fn set_host_data(&mut self, data: Box<dyn Any>) {
        self.host_data = Some(data);
    }

    pub fn host_data<T: 'static>(&mut self) -> Option<&mut T> {
        self.host_data.as_mut()?.downcast_mut()
    }

    pub fn hooks(&mut self) -> &mut dyn Hooks {
        &mut *self.hooks
    }

    // Jobs and promises.

    /// Host state inherited by promise reactions and microtasks, invisible to scripts.
    pub fn job_context(&self) -> Option<ObjectId> {
        self.job_contexts.last().copied().flatten()
    }

    pub fn with_job_context<T>(&mut self, context: Option<ObjectId>, run: impl FnOnce(&mut Self) -> T) -> T {
        if self.job_context() == context {
            return run(self);
        }
        self.job_contexts.push(context);
        let result = run(self);
        self.job_contexts.pop();
        result
    }

    /// Calls a function once the running script is finished, like `queueMicrotask`.
    pub fn queue_job(&mut self, function: Value, arguments: Vec<Value>) {
        self.jobs.push_back((Job::Call { function, arguments }, self.job_context()));
    }

    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// A pending promise for the host to settle with `settle_promise`.
    pub fn new_host_promise(&mut self) -> ObjectId {
        self.new_promise()
    }

    /// What `await` makes of a value: the value itself if it is a promise.
    pub fn promise_for(&mut self, value: Value) -> JsResult<ObjectId> {
        self.promise_resolve(self.intrinsics().promise, value)
    }

    pub fn settle_promise(&mut self, promise: ObjectId, result: Result<Value, Value>) {
        match result {
            Ok(value) => self.resolve_promise(promise, value),
            Err(reason) => self.reject_promise(promise, reason),
        }
    }

    /// Runs `f` as a job once a promise is settled, with values that are kept
    /// until then. Returns a promise for what comes of it.
    pub fn react(
        &mut self,
        promise: ObjectId,
        values: Vec<Value>,
        f: impl Fn(&mut Vm, &[Value], Result<Value, Value>) -> JsResult + 'static,
    ) -> ObjectId {
        let derived = self.new_promise();
        let run = move |vm: &mut Vm, call: &Call| {
            let values = match &vm.heap[call.callee].kind {
                Kind::Native(native) => native.captures.clone(),
                _ => Vec::new(),
            };
            let (value, is_rejected) = (call.arg(vm, 0), call.arg(vm, 1) == Value::TRUE);
            f(vm, &values, if is_rejected { Err(value) } else { Ok(value) })
        };
        let name = self.new_string("");
        let function = self.new_native(NativeFunction::Shared(Rc::new(run)), name, 0, false, values);
        self.add_reaction(promise, crate::heap::Reaction::Host { function, derived });
        derived
    }

    /// Says that nobody has to hear of it if a promise is rejected.
    pub fn set_handled(&mut self, promise: ObjectId) {
        if let Some(state) = self.promise(promise) {
            state.is_handled = true;
            self.rejections.retain(|(rejected, _)| *rejected != promise);
        }
    }

    /// Whether anything waits for a promise, or did.
    pub fn is_handled(&mut self, promise: ObjectId) -> bool {
        self.promise(promise).is_some_and(|promise| promise.is_handled)
    }

    /// Has the hooks hear of it when something handles a rejected promise that
    /// the page was told about.
    pub fn note_reported(&mut self, promise: ObjectId, realm: u32) {
        if !self.is_handled(promise) {
            self.reported.push((promise, realm));
        }
    }

    pub fn is_promise(&self, value: Value) -> bool {
        value.as_object().is_some_and(|object| matches!(self.heap[object].kind, Kind::Promise(_)))
    }

    /// The result of a promise, or `None` while it is pending or for anything else.
    pub fn promise_result(&mut self, promise: ObjectId) -> Option<Result<Value, Value>> {
        let promise = self.promise(promise)?;
        match promise.state {
            crate::heap::PromiseState::Pending => None,
            crate::heap::PromiseState::Fulfilled => Some(Ok(promise.result)),
            crate::heap::PromiseState::Rejected => Some(Err(promise.result)),
        }
    }

    /// The rejected promises that nothing has handled since the last call, and
    /// their reasons. Hosts report these after running jobs.
    pub fn take_unhandled_rejections(&mut self) -> Vec<(ObjectId, Value)> {
        self.take_rejections_of_realms().into_iter().map(|(id, reason, _)| (id, reason)).collect()
    }

    /// The same with the realm that each promise was rejected in.
    pub fn take_rejections_of_realms(&mut self) -> Vec<(ObjectId, Value, u32)> {
        let rejections = std::mem::take(&mut self.rejections);
        let result = |(id, realm)| Some((id, self.promise(id)?.result, realm));
        rejections.into_iter().filter_map(result).collect()
    }
}
