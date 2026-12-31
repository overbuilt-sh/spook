//! What the host provides to a runtime.

use std::any::Any;
use std::rc::Rc;
use std::thread::Thread;

use crate::heap::{Flags, Marker, ObjectId, PropertyKey};
use crate::value::Value;
use crate::vm::{Call, JsResult, ModuleId, Vm};

/// What the host has for a module that is about to be loaded.
#[derive(Clone, Debug)]
pub enum ModuleSource {
    Ready(String),
    /// The text, and the address that it came from in the end. Its own imports
    /// are relative to that.
    Moved(String, String),
    /// What an import with the type "bytes" gets.
    Bytes(Vec<u8>),
    /// It arrived but is wrong: the name of an error and its message.
    Invalid(&'static str, String),
    /// A module in another language, and the address it came from.
    Host(Rc<dyn HostModule>, String),
    /// The object that it exports, such as a style sheet.
    Value(Value),
    Failed(String),
    /// The host will call `Vm::provide_module` later.
    Pending,
}

/// Tells the collector what the host still needs. See [`HostData`].
pub struct Tracer<'a, 'h>(pub(crate) &'a mut Marker<'h>);

impl Tracer<'_, '_> {
    pub fn value(&mut self, value: Value) {
        self.0.value(value);
    }

    pub fn object(&mut self, object: ObjectId) {
        self.0.object(object);
    }

    /// Whether this collection only frees objects that came since the last one.
    /// The host then only has to mark such, and may leave out what is older.
    pub fn is_partial(&self) -> bool {
        self.0.is_partial
    }

    /// Counts memory of the host's that scripts keep in use.
    pub fn add_bytes(&mut self, bytes: usize) {
        self.0.add_bytes(bytes);
    }
}

/// The host's side of an object. Values in here do not need persistent
/// handles, and must not have them: a cycle through a persistent handle is
/// never freed, one through `trace` is.
pub trait HostData: Any {
    /// Marks every value this holds. Called once per collection if a script or
    /// the host can still reach the object.
    fn trace(&self, _tracer: &mut Tracer) {}

    /// Whether the host marks every value itself that comes into this after the
    /// object was made, in [`Hooks::trace_roots`] of the next collection.
    /// Collections of what is new then need not ask old objects what they hold.
    fn reports_values(&self) -> bool {
        false
    }

    /// Set if the object is the source of a module: what kind of source.
    /// <https://tc39.es/proposal-source-phase-imports/#sec-hostgetmodulesourcename>
    fn module_source_name(&self) -> Option<&'static str> {
        None
    }

    /// Set if the object counts as an error: its name and message.
    fn error(&self) -> Option<(&str, &str)> {
        None
    }
}

/// What a module of the host's gets for one of its imports.
#[derive(Clone, Debug)]
pub enum HostImport {
    Value(Value),
    /// The variable has no value yet, as modules import each other.
    Uninitialized,
    /// The export with this number of another module of the host's.
    Module(Rc<dyn HostModule>, usize),
}

/// A module that is not made of JavaScript.
pub trait HostModule: HostData + std::fmt::Debug {
    /// Specifiers and names of what it imports.
    fn imports(&self) -> Vec<(String, String)>;

    fn exports(&self) -> Vec<String>;

    /// The object that `import source` gets.
    fn source(&self, vm: &mut Vm) -> JsResult;

    /// Runs the module, which gives its exports their values with
    /// `Vm::set_module_export`.
    fn evaluate(self: Rc<Self>, vm: &mut Vm, id: ModuleId, imports: Vec<HostImport>) -> JsResult<()>;
}

/// Services a runtime needs from outside. Every method has a usable default.
pub trait Hooks {
    /// Asked now and then while a script runs. Returning true stops it.
    fn should_interrupt(&mut self) -> bool {
        false
    }

    /// A script is about to block this thread, or no longer does if that is
    /// `None`. Returns whether the host unparks the thread as soon as
    /// `should_interrupt` returns true. Otherwise it is asked again and again.
    fn will_block(&mut self, _thread: Option<Thread>) -> bool {
        false
    }

    /// Turns a specifier into the module's address, which also identifies it in
    /// its realm.
    fn resolve_module(&mut self, _realm: u32, specifier: &str, _referrer: &str) -> Result<String, String> {
        Ok(specifier.to_owned())
    }

    /// Fetches a module. `kind` is its `type` import attribute, such as "json".
    fn load_module(&mut self, _realm: u32, address: &str, _kind: Option<&str>) -> ModuleSource {
        ModuleSource::Failed(format!("Cannot find module '{address}'"))
    }

    /// Marks what the host needs whether or not scripts can reach it, such as
    /// the callbacks of timers. Every collection starts with this, before it
    /// traces any object of the host's.
    fn trace_roots(&self, _tracer: &mut Tracer) {}

    /// Called after a collection, to forget objects that are gone. Their
    /// handles must not be used again.
    fn collected(&mut self, _is_live: &dyn Fn(ObjectId) -> bool) {}

    /// Something handles a rejected promise after [`Vm::note_reported`]:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#the-hostpromiserejectiontracker-implementation>
    fn handled_late(&mut self, _promise: ObjectId, _reason: Value, _realm: u32) {}

    /// Milliseconds since the Unix epoch.
    fn now(&mut self) -> f64 {
        let elapsed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        elapsed.map_or(0.0, |d| d.as_millis() as f64)
    }

    /// The user's time zone: a name of the IANA database, such as
    /// "Europe/Berlin", or an offset, such as "+01:00". Asked once.
    fn time_zone(&mut self) -> String {
        "UTC".to_owned()
    }

    /// The language and region of the user, such as "en-GB". Asked once.
    fn locale(&mut self) -> String {
        "en-US".to_owned()
    }

    /// A number in `0..1` for `Math.random`.
    fn random(&mut self) -> f64 {
        use std::hash::{BuildHasher, Hasher};
        let bits = std::hash::RandomState::new().build_hasher().finish();
        (bits >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Decides whether text may become code, before `eval` or a constructor of
/// functions reads it. It gets the arguments of those, and may change them or
/// throw. <https://tc39.es/ecma262/#sec-hostensurecancompilestrings>
pub type CodeGuard = fn(&mut Vm, &mut [Value], CodeFrom) -> JsResult<()>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeFrom {
    Eval,
    /// With what comes before the parameters, such as "async function".
    Function(&'static str),
}

/// Hooks with nothing but the defaults.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHooks;

impl Hooks for NoHooks {}

/// The behaviour of host objects: a chance to answer property operations
/// before the object's ordinary properties are looked at.
pub trait HostClass {
    /// Another object that this one stands for at the moment, like a window's
    /// proxy does. It then answers everything instead.
    fn stands_for(&self, _vm: &mut Vm, _object: ObjectId) -> Option<ObjectId> {
        None
    }

    /// Whether nobody can change its prototype, or keep it from getting more
    /// properties.
    fn is_fixed(&self) -> bool {
        false
    }

    /// Whether all of this is about index keys only, like the items of a list.
    /// Properties with names are then found as fast as those of other objects.
    fn only_indexes(&self) -> bool {
        false
    }

    /// Whether the elements that the host gave to an object are all there is by
    /// index, so that nobody has to ask for those. See `Vm::set_host_elements`.
    fn holds_elements(&self) -> bool {
        false
    }

    /// Whether the host only answers for names that neither the object nor its
    /// prototypes have. All others are then found as fast as those of other
    /// objects.
    fn only_missing(&self) -> bool {
        false
    }

    /// The value and flags of a property the host provides, or `None` for all others.
    fn get(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        Ok(None)
    }

    /// The functions behind a property from `get`, if scripts that ask for its
    /// descriptor are to see those instead of the value.
    fn accessors(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey) -> Option<[Value; 2]> {
        None
    }

    /// Assigns or defines a property. Returns whether that worked, or `None` if
    /// the property is not the host's.
    fn set(
        &self,
        _vm: &mut Vm,
        _object: ObjectId,
        _key: PropertyKey,
        _value: Value,
    ) -> JsResult<Option<bool>> {
        Ok(None)
    }

    /// Whether the property could be deleted, or `None` if it is not the host's.
    fn delete(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(None)
    }

    /// Whether objects of this class can be called like functions.
    fn is_callable(&self) -> bool {
        false
    }

    /// Calls `call.callee`, an object of this class.
    fn call(&self, _vm: &mut Vm, _call: &Call) -> JsResult {
        Ok(Value::Undefined)
    }

    /// The enumerable properties the host provides.
    fn keys(&self, _vm: &mut Vm, _object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        Ok(Vec::new())
    }
}
