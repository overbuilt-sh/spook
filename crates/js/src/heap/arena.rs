use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ops::{Index, IndexMut};

/// A generational handle into an [`Arena`].
///
/// A handle to something collected goes stale: it reads as an empty `T`
/// instead of whatever reused the slot.
pub struct Handle<T> {
    index: u32,
    generation: NonZeroU32,
    kind: PhantomData<fn() -> T>,
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Handle<T> {}
impl<T> PartialEq for Handle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}
impl<T> Eq for Handle<T> {}
impl<T> Hash for Handle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(u64::from(self.index) << 32 | u64::from(self.generation.get()));
    }
}
impl<T> PartialOrd for Handle<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Handle<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.index, self.generation).cmp(&(other.index, other.generation))
    }
}
impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}.{}", self.index, self.generation)
    }
}

const FIRST: NonZeroU32 = NonZeroU32::MIN;

impl<T> Handle<T> {
    /// Refers to the first thing allocated, or nothing.
    pub const DANGLING: Self = Self { index: u32::MAX, generation: FIRST, kind: PhantomData };

    pub fn index(self) -> usize {
        self.index as usize
    }

    /// The handle in 48 bits, if it is not from an arena with many generations.
    #[inline(always)]
    pub fn to_bits(self) -> u64 {
        u64::from(self.generation.get()) << 32 | u64::from(self.index)
    }

    #[inline(always)]
    pub fn from_bits(bits: u64) -> Self {
        let generation = NonZeroU32::new((bits >> 32) as u32 & MAX_GENERATION).unwrap_or(FIRST);
        Self { index: bits as u32, generation, kind: PhantomData }
    }
}

/// Handles have to fit into a packed value.
const MAX_GENERATION: u32 = 0xFFFF;

fn next_generation(generation: NonZeroU32, last: u32) -> NonZeroU32 {
    if generation.get() >= last { FIRST } else { generation.saturating_add(1) }
}

#[derive(Debug)]
struct Slot<T> {
    generation: NonZeroU32,
    live: bool,
    value: T,
}

#[derive(Debug)]
pub struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    /// What stale handles read and write.
    dead: T,
    last_generation: u32,
}

impl<T: Default> Default for Arena<T> {
    fn default() -> Self {
        Self { slots: Vec::new(), free: Vec::new(), dead: T::default(), last_generation: MAX_GENERATION }
    }
}

/// One mark bit per slot, kept apart so that marking can read the arena.
#[derive(Debug, Default)]
pub struct Marks(Vec<bool>);

impl Marks {
    /// Returns true if `handle` was not marked before.
    pub fn insert<T>(&mut self, handle: Handle<T>) -> bool {
        self.0.get_mut(handle.index()).is_some_and(|m| !std::mem::replace(m, true))
    }

    pub fn contains<T>(&self, handle: Handle<T>) -> bool {
        self.0.get(handle.index()).copied().unwrap_or(false)
    }
}

impl<T: Default> Arena<T> {
    /// An arena whose handles are renewed often and never part of a value.
    pub fn with_many_generations() -> Self {
        Self { last_generation: u32::MAX, ..Self::default() }
    }

    pub fn insert(&mut self, value: T) -> Handle<T> {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.value = value;
            slot.live = true;
            return Handle { index, generation: slot.generation, kind: PhantomData };
        }
        // The heap limit is hit long before u32::MAX slots.
        let index = self.slots.len() as u32;
        self.slots.push(Slot { generation: FIRST, live: true, value });
        Handle { index, generation: FIRST, kind: PhantomData }
    }

    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        self.slots.get(handle.index()).filter(|s| s.generation == handle.generation).map(|s| &s.value)
    }

    pub fn contains(&self, handle: Handle<T>) -> bool {
        self.slots.get(handle.index()).is_some_and(|s| s.live && s.generation == handle.generation)
    }

    pub fn marks(&self) -> Marks {
        Marks(vec![false; self.slots.len()])
    }

    /// Gives the value a new handle, so that everything remembered about the
    /// old one is known to be out of date.
    pub fn renew(&mut self, handle: Handle<T>) -> Handle<T> {
        let slot = &mut self.slots[handle.index()];
        debug_assert_eq!(slot.generation, handle.generation);
        slot.generation = next_generation(slot.generation, self.last_generation);
        Handle { generation: slot.generation, ..handle }
    }

    /// Drops everything unmarked.
    pub fn sweep(&mut self, marks: &Marks) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.live && !marks.0.get(index).copied().unwrap_or(true) {
                slot.live = false;
                slot.value = T::default();
                slot.generation = next_generation(slot.generation, self.last_generation);
                self.free.push(index as u32);
            }
        }
    }

    pub fn handles(&self) -> impl Iterator<Item = Handle<T>> + '_ {
        let live = self.slots.iter().enumerate().filter(|(_, s)| s.live);
        live.map(|(i, s)| Handle { index: i as u32, generation: s.generation, kind: PhantomData })
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter(|s| s.live).map(|s| &mut s.value)
    }
}

impl<T> Index<Handle<T>> for Arena<T> {
    type Output = T;
    #[inline]
    fn index(&self, handle: Handle<T>) -> &T {
        match self.slots.get(handle.index()) {
            Some(slot) if slot.generation == handle.generation => &slot.value,
            _ => {
                debug_assert!(false, "stale handle {handle:?} to {}", std::any::type_name::<T>());
                &self.dead
            }
        }
    }
}

impl<T> IndexMut<Handle<T>> for Arena<T> {
    #[inline]
    fn index_mut(&mut self, handle: Handle<T>) -> &mut T {
        match self.slots.get_mut(handle.index()) {
            Some(slot) if slot.generation == handle.generation => &mut slot.value,
            _ => {
                debug_assert!(false, "stale handle {handle:?} to {}", std::any::type_name::<T>());
                &mut self.dead
            }
        }
    }
}
