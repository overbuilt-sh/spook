//! What the host provides to a runtime.

use crate::heap::{ObjectId, PropertyKey};
use crate::value::Value;
use crate::vm::{JsResult, Vm};

/// What the host has for a module that is about to be loaded.
#[derive(Clone, Debug)]
pub enum ModuleSource {
    Ready(String),
    Failed(String),
    /// The host will call `Vm::provide_module` later.
    Pending,
}

/// Services a runtime needs from outside. Every method has a usable default.
pub trait Hooks {
    /// Asked now and then while a script runs. Returning true stops it.
    fn should_interrupt(&mut self) -> bool {
        false
    }

    /// Turns a specifier into the module's address, which also identifies it.
    fn resolve_module(&mut self, specifier: &str, _referrer: &str) -> Result<String, String> {
        Ok(specifier.to_owned())
    }

    /// Fetches a module. `kind` is its `type` import attribute, such as "json".
    fn load_module(&mut self, address: &str, _kind: Option<&str>) -> ModuleSource {
        ModuleSource::Failed(format!("Cannot find module '{address}'"))
    }

    /// Milliseconds since the Unix epoch.
    fn now(&mut self) -> f64 {
        let elapsed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        elapsed.map_or(0.0, |d| d.as_millis() as f64)
    }

    /// How far local time is ahead of UTC at a time, in milliseconds.
    fn local_time_offset(&mut self, _utc: f64) -> f64 {
        0.0
    }

    /// A number in `0..1` for `Math.random`.
    fn random(&mut self) -> f64 {
        use std::hash::{BuildHasher, Hasher};
        let bits = std::hash::RandomState::new().build_hasher().finish();
        (bits >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Hooks with nothing but the defaults.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHooks;

impl Hooks for NoHooks {}

/// The behaviour of host objects: a chance to answer property operations
/// before the object's ordinary properties are looked at.
pub trait HostClass {
    /// The value of a property the host provides, or `None` for all others.
    fn get(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey) -> JsResult<Option<Value>> {
        Ok(None)
    }

    /// Whether the host took care of the assignment.
    fn set(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey, _value: Value) -> JsResult<bool> {
        Ok(false)
    }

    /// Whether the property could be deleted, or `None` if it is not the host's.
    fn delete(&self, _vm: &mut Vm, _object: ObjectId, _key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(None)
    }

    /// The enumerable properties the host provides.
    fn keys(&self, _vm: &mut Vm, _object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        Ok(Vec::new())
    }
}
