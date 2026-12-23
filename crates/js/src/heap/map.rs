use crate::hash::FastMap;
use crate::heap::{Atom, ObjectId};
use crate::string::JsString;
use crate::value::Value;

/// A value as `SameValueZero` sees it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MapKey {
    Undefined,
    Null,
    Bool(bool),
    Number(u64),
    String(JsString),
    Symbol(Atom),
    BigInt(num_bigint::BigInt),
    Object(ObjectId),
}

/// The entries of a `Map` or `Set` in insertion order.
///
/// Deleted entries stay as gaps until there are many, so that iterators can
/// simply remember a position. Compacting moves the known iterators along.
#[derive(Debug, Default)]
pub struct MapData {
    pub entries: Vec<Option<(Value, Value)>>,
    index: FastMap<MapKey, u32>,
    /// Iterators that may still be running.
    pub iterators: Vec<ObjectId>,
}

impl MapData {
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn contains(&self, key: &MapKey) -> bool {
        self.index.contains_key(key)
    }

    pub fn get(&self, key: &MapKey) -> Option<Value> {
        let index = *self.index.get(key)?;
        self.entries[index as usize].map(|(_, value)| value)
    }

    pub fn set(&mut self, key: MapKey, key_value: Value, value: Value) {
        if let Some(index) = self.index.get(&key) {
            if let Some(entry) = &mut self.entries[*index as usize] {
                entry.1 = value;
            }
            return;
        }
        self.index.insert(key, self.entries.len() as u32);
        self.entries.push(Some((key_value, value)));
    }

    pub fn delete(&mut self, key: &MapKey) -> bool {
        let Some(index) = self.index.remove(key) else { return false };
        self.entries[index as usize] = None;
        true
    }

    /// Forgets everything. Iterators must be moved to the start.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
    }

    pub fn should_compact(&self) -> bool {
        self.entries.len() > 32 && self.index.len() * 2 < self.entries.len()
    }

    /// Removes the gaps. Returns how many there were before each position.
    pub fn compact(&mut self) -> Vec<u32> {
        let mut gaps = 0;
        let mut before = Vec::with_capacity(self.entries.len() + 1);
        for entry in &self.entries {
            before.push(gaps);
            gaps += u32::from(entry.is_none());
        }
        before.push(gaps);
        self.entries.retain(Option::is_some);
        for index in self.index.values_mut() {
            *index -= before[*index as usize];
        }
        before
    }
}
