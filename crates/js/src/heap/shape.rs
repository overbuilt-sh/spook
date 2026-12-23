use super::{Atom, ObjectId};
use crate::hash::FastMap;
use crate::heap::arena::Handle;

pub type ShapeId = Handle<Shape>;

/// Property attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(pub u8);

impl Flags {
    pub const WRITABLE: Self = Self(1);
    pub const ENUMERABLE: Self = Self(2);
    pub const CONFIGURABLE: Self = Self(4);
    /// The slot holds an accessor pair instead of a value.
    pub const ACCESSOR: Self = Self(8);

    /// What plain assignment creates.
    pub const ALL: Self = Self(7);
    /// What built-in methods have.
    pub const HIDDEN: Self = Self(5);
    pub const NONE: Self = Self(0);

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn with(self, other: Self, on: bool) -> Self {
        if on { Self(self.0 | other.0) } else { Self(self.0 & !other.0) }
    }

    pub fn writable(self) -> bool {
        self.has(Self::WRITABLE)
    }

    pub fn enumerable(self) -> bool {
        self.has(Self::ENUMERABLE)
    }

    pub fn configurable(self) -> bool {
        self.has(Self::CONFIGURABLE)
    }

    pub fn is_accessor(self) -> bool {
        self.has(Self::ACCESSOR)
    }
}

/// The named properties an object has and where their values are, shared
/// between objects built the same way.
///
/// Objects with many properties, or whose properties were deleted or changed,
/// get a shape of their own. Changing that in place renews its handle, so a
/// handle always stands for the same layout.
#[derive(Debug, Default)]
pub struct Shape {
    pub prototype: Option<ObjectId>,
    /// In creation order; the position is the slot. `None` was deleted.
    pub entries: Vec<(Option<Atom>, Flags)>,
    index: Option<FastMap<Atom, u32>>,
    pub transitions: FastMap<(Atom, Flags), ShapeId>,
    pub is_shared: bool,
    pub deleted: u32,
}

/// Shapes with more entries are not shared.
pub const MAX_SHARED: usize = 48;
const INDEX_FROM: usize = 10;

impl Shape {
    pub fn new(prototype: Option<ObjectId>) -> Self {
        Self { prototype, is_shared: true, ..Self::default() }
    }

    /// The same layout without the sharing.
    pub fn to_unique(&self) -> Self {
        Self {
            prototype: self.prototype,
            entries: self.entries.clone(),
            index: self.index.clone(),
            transitions: FastMap::default(),
            is_shared: false,
            deleted: self.deleted,
        }
    }

    #[inline]
    pub fn find(&self, key: Atom) -> Option<(usize, Flags)> {
        let slot = match &self.index {
            Some(index) => *index.get(&key)? as usize,
            None => self.entries.iter().position(|(k, _)| *k == Some(key))?,
        };
        Some((slot, self.entries[slot].1))
    }

    pub fn push(&mut self, key: Atom, flags: Flags) {
        self.entries.push((Some(key), flags));
        let count = self.entries.len();
        match &mut self.index {
            Some(index) => {
                index.insert(key, count as u32 - 1);
            }
            None if count > INDEX_FROM => self.rebuild_index(),
            None => {}
        }
    }

    pub fn rebuild_index(&mut self) {
        self.index = (self.entries.len() > INDEX_FROM).then(|| {
            let entries = self.entries.iter().enumerate();
            entries.filter_map(|(i, (key, _))| Some(((*key)?, i as u32))).collect()
        });
    }

    pub fn delete(&mut self, slot: usize) {
        if let (Some(key), _) = std::mem::take(&mut self.entries[slot]) {
            self.deleted += 1;
            if let Some(index) = &mut self.index {
                index.remove(&key);
            }
        }
    }

    /// Keys in creation order, including symbols and private names.
    pub fn keys(&self) -> impl Iterator<Item = (Atom, usize, Flags)> + '_ {
        self.entries.iter().enumerate().filter_map(|(i, (key, flags))| Some(((*key)?, i, *flags)))
    }
}
