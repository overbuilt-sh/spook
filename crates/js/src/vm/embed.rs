//! What a host uses besides running code: its own functions and objects,
//! handles that keep values alive, jobs and errors nobody caught.

use super::*;
use crate::heap::{Host, PropertyKey};
use crate::host::HostClass;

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
        let text = JsString::from(name);
        match text.as_index() {
            Some(index) => PropertyKey::Index(index),
            None => self.heap.intern(&text).into(),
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
            _ => ErrorKind::Error,
        };
        self.new_error(kind, message)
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

    /// An object that stands for something of the host's, found again by `id` and `data`.
    pub fn new_host_object(
        &mut self,
        class: Rc<dyn HostClass>,
        id: u64,
        data: Option<Rc<dyn Any>>,
        prototype: Option<ObjectId>,
    ) -> ObjectId {
        let prototype = prototype.unwrap_or(self.intrinsics().object_prototype);
        self.heap.new_object(Some(prototype), Kind::Host(Host { class, id, data }))
    }

    /// The id of a host object, or `None` for any other value.
    pub fn host_id(&self, value: Value) -> Option<u64> {
        self.host(value).map(|host| host.id)
    }

    pub fn host_object_data(&self, value: Value) -> Option<Rc<dyn Any>> {
        self.host(value)?.data.clone()
    }

    fn host(&self, value: Value) -> Option<&Host> {
        match &self.heap[value.as_object()?].kind {
            Kind::Host(host) => Some(host),
            _ => None,
        }
    }

    /// The memory of an `ArrayBuffer`, shared with scripts.
    pub fn array_buffer_bytes(&self, value: Value) -> Option<crate::heap::SharedBytes> {
        match &self.heap[value.as_object()?].kind {
            Kind::ArrayBuffer(buffer) => buffer.bytes.clone(),
            _ => None,
        }
    }

    /// Makes an `ArrayBuffer` over memory that the host keeps using. Scripts cannot detach it.
    pub fn new_array_buffer_over(&mut self, bytes: crate::heap::SharedBytes) -> ObjectId {
        let prototype = self.intrinsics().array_buffer_prototype;
        let buffer = crate::heap::Buffer {
            bytes: Some(bytes),
            max_length: None,
            is_shared: false,
            is_immutable: false,
            is_pinned: true,
        };
        self.heap.new_object(Some(prototype), Kind::ArrayBuffer(Box::new(buffer)))
    }

    /// Takes the memory away from an `ArrayBuffer`, as transferring it does.
    pub fn detach_array_buffer(&mut self, buffer: ObjectId) {
        self.detach(buffer);
    }

    // Realms.

    /// Runs `f` with another realm as the current one.
    pub fn in_realm<T>(&mut self, realm: u32, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.realm, realm);
        let result = f(self);
        self.realm = outer;
        result
    }

    /// Makes scripts see `this` as `object` at the top level, as `window` proxies need.
    pub fn set_global_this(&mut self, object: ObjectId) {
        let realm = self.realm as usize;
        self.realms[realm].global_this = object;
        let key = self.key("globalThis");
        let global = self.global();
        self.heap.put(global, key, object.into(), Flags::HIDDEN);
    }

    // The host's own state.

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

    /// Calls a function once the running script is finished, like `queueMicrotask`.
    pub fn queue_job(&mut self, function: Value, arguments: Vec<Value>) {
        self.jobs.push_back(Job::Call { function, arguments });
    }

    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// A pending promise for the host to settle with `settle_promise`.
    pub fn new_host_promise(&mut self) -> ObjectId {
        self.new_promise()
    }

    pub fn settle_promise(&mut self, promise: ObjectId, result: Result<Value, Value>) {
        match result {
            Ok(value) => self.resolve_promise(promise, value),
            Err(reason) => self.reject_promise(promise, reason),
        }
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

    /// The reasons of rejected promises that nothing has handled since the last
    /// call. Hosts report these after running jobs.
    pub fn take_unhandled_rejections(&mut self) -> Vec<Value> {
        let rejections = std::mem::take(&mut self.rejections);
        rejections.into_iter().filter_map(|id| self.promise(id).map(|p| p.result)).collect()
    }
}
