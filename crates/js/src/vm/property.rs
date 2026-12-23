use crate::heap::Flags;
use crate::value::Value;

/// What a property holds.
#[derive(Clone, Copy, Debug)]
pub enum Slot {
    Data(Value),
    /// Undefined where there is no getter or setter.
    Accessor {
        get: Value,
        set: Value,
    },
}

/// An existing property.
#[derive(Clone, Copy, Debug)]
pub struct Property {
    pub slot: Slot,
    pub flags: Flags,
}

impl Property {
    pub fn data(value: Value, flags: Flags) -> Self {
        Self { slot: Slot::Data(value), flags }
    }
}
