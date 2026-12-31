use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::num::{NonZeroU32, NonZeroU64};
use std::ops::{Index, IndexMut};

/// A generational handle into an [`Arena`].
///
/// A handle to something collected goes stale: it reads as an empty `T`
/// instead of whatever reused the slot.
///
/// One number, as processors wait when they read at once what was written in
/// two parts just before, and handles are copied all the time.
#[repr(Rust, packed(4))]
pub struct Handle<T> {
    /// The generation, then the index.
    bits: NonZeroU64,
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
        self.to_bits() == other.to_bits()
    }
}
impl<T> Eq for Handle<T> {}
impl<T> Hash for Handle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.to_bits().rotate_left(32));
    }
}
impl<T> PartialOrd for Handle<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Handle<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.to_bits().rotate_left(32).cmp(&other.to_bits().rotate_left(32))
    }
}
impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}.{}", self.index(), self.generation())
    }
}

const FIRST: NonZeroU32 = NonZeroU32::MIN;

impl<T> Handle<T> {
    /// Refers to the first thing allocated, or nothing.
    pub const DANGLING: Self = Self::new(u32::MAX, FIRST);

    #[inline(always)]
    const fn new(index: u32, generation: NonZeroU32) -> Self {
        // The generation alone is not zero already.
        let bits = match NonZeroU64::new((generation.get() as u64) << 32 | index as u64) {
            Some(bits) => bits,
            None => NonZeroU64::MIN,
        };
        Self { bits, kind: PhantomData }
    }

    #[inline(always)]
    pub fn index(self) -> usize {
        self.bits.get() as u32 as usize
    }

    #[inline(always)]
    fn generation(self) -> u32 {
        (self.bits.get() >> 32) as u32
    }

    /// The handle in 48 bits, if it is not from an arena with many generations.
    #[inline(always)]
    pub fn to_bits(self) -> u64 {
        self.bits.get()
    }

    #[inline(always)]
    pub fn from_bits(bits: u64) -> Self {
        match NonZeroU64::new(bits & ((1 << 48) - 1)) {
            Some(bits) => Self { bits, kind: PhantomData },
            None => Self::DANGLING,
        }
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
    /// It was there at the last collection.
    old: bool,
    /// It is old, and has not been changed since that collection.
    unchanged: bool,
    value: T,
}

#[derive(Debug)]
pub struct Arena<T> {
    slots: Vec<Slot<T>>,
    /// The places that nothing is in, the next one to use last. After a full
    /// collection they are in order, so that what is made together stays
    /// together however often things came and went.
    free: Vec<u32>,
    /// What came since the last collection.
    young: Vec<u32>,
    /// What is older, and may refer to newer things since it was changed.
    changed: Vec<u32>,
    /// What stale handles read and write.
    dead: T,
    last_generation: u32,
}

impl<T: Default> Default for Arena<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            young: Vec::new(),
            changed: Vec::new(),
            dead: T::default(),
            last_generation: MAX_GENERATION,
        }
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
        self.insert_with(|slot| *slot = value)
    }

    /// Fills an empty value in where it stays, instead of moving one there.
    #[inline]
    pub fn insert_with(&mut self, fill: impl FnOnce(&mut T)) -> Handle<T> {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            fill(&mut slot.value);
            slot.live = true;
            self.young.push(index);
            return Handle::new(index, slot.generation);
        }
        // The heap limit is hit long before u32::MAX slots.
        let index = self.slots.len() as u32;
        self.slots.push(Slot {
            generation: FIRST,
            live: true,
            old: false,
            unchanged: false,
            value: T::default(),
        });
        self.young.push(index);
        if let Some(slot) = self.slots.last_mut() {
            fill(&mut slot.value);
        }
        Handle::new(index, FIRST)
    }

    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        self.slots.get(handle.index()).filter(|s| s.generation.get() == handle.generation()).map(|s| &s.value)
    }

    pub fn contains(&self, handle: Handle<T>) -> bool {
        self.slots.get(handle.index()).is_some_and(|s| s.live && s.generation.get() == handle.generation())
    }

    pub fn marks(&self) -> Marks {
        Marks(vec![false; self.slots.len()])
    }

    /// Gives the value a new handle, so that everything remembered about the
    /// old one is known to be out of date.
    pub fn renew(&mut self, handle: Handle<T>) -> Handle<T> {
        let slot = &mut self.slots[handle.index()];
        debug_assert_eq!(slot.generation.get(), handle.generation());
        slot.generation = next_generation(slot.generation, self.last_generation);
        Handle::new(handle.index() as u32, slot.generation)
    }

    /// Drops everything unmarked. What is left is old from now on.
    pub fn sweep(&mut self, marks: &Marks) {
        self.free.clear();
        for index in (0..self.slots.len()).rev() {
            self.release(index, marks);
            if !self.slots[index].live {
                self.free.push(index as u32);
            }
        }
        self.settle();
    }

    /// Drops what is new and unmarked. What is left is old from now on.
    pub fn sweep_young(&mut self, marks: &Marks) {
        for place in (0..self.young.len()).rev() {
            let index = self.young[place];
            if self.release(index as usize, marks) {
                self.free.push(index);
            }
        }
        self.settle();
    }

    /// Empties a place unless what is there is marked. Returns whether it did.
    #[inline]
    fn release(&mut self, index: usize, marks: &Marks) -> bool {
        let slot = &mut self.slots[index];
        let is_garbage = slot.live && !marks.0.get(index).copied().unwrap_or(true);
        if is_garbage {
            slot.live = false;
            slot.old = false;
            slot.unchanged = false;
            slot.value = T::default();
            slot.generation = next_generation(slot.generation, self.last_generation);
        }
        is_garbage
    }

    /// Takes everything there is for old.
    pub fn settle(&mut self) {
        for index in self.young.drain(..).chain(self.changed.drain(..)) {
            let slot = &mut self.slots[index as usize];
            slot.old = slot.live;
            slot.unchanged = slot.live;
        }
    }

    #[inline]
    pub fn is_old(&self, handle: Handle<T>) -> bool {
        self.slots.get(handle.index()).is_some_and(|slot| slot.old)
    }

    fn handles_at<'a>(&'a self, places: &'a [u32]) -> impl Iterator<Item = Handle<T>> + 'a {
        places.iter().map(|index| Handle::new(*index, self.slots[*index as usize].generation))
    }

    pub fn young(&self) -> impl Iterator<Item = Handle<T>> + '_ {
        self.handles_at(&self.young)
    }

    pub fn changed(&self) -> impl Iterator<Item = Handle<T>> + '_ {
        self.handles_at(&self.changed)
    }

    pub fn handles(&self) -> impl Iterator<Item = Handle<T>> + '_ {
        let live = self.slots.iter().enumerate().filter(|(_, s)| s.live);
        live.map(|(i, s)| Handle::new(i as u32, s.generation))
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
            Some(slot) if slot.generation.get() == handle.generation() => &slot.value,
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
            Some(slot) if slot.generation.get() == handle.generation() => {
                if slot.unchanged {
                    slot.unchanged = false;
                    self.changed.push(handle.index() as u32);
                }
                &mut slot.value
            }
            _ => {
                debug_assert!(false, "stale handle {handle:?} to {}", std::any::type_name::<T>());
                &mut self.dead
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Marks all but every `apart`th of these.
    fn keep_most(arena: &Arena<u32>, all: &[Handle<u32>], apart: usize) -> Marks {
        let mut marks = arena.marks();
        for (_, handle) in all.iter().enumerate().filter(|(at, _)| at % apart != 0) {
            marks.insert(*handle);
        }
        marks
    }

    #[test]
    fn places_are_in_order_however_often_things_came_and_went() {
        let mut arena = Arena::default();
        for round in 0..20 {
            let mut all: Vec<_> = (0..1000).map(|value| arena.insert(value)).collect();
            assert!(all.is_sorted_by_key(|handle| handle.index()), "{round}");
            // New things go in between, and then some of what is older.
            let marks = keep_most(&arena, &all, 3);
            arena.sweep_young(&marks);
            all.retain(|handle| arena.contains(*handle));
            all.extend((0..500).map(|value| arena.insert(value)));
            let marks = keep_most(&arena, &all, 2);
            arena.sweep(&marks);
            let live = arena.handles().count();
            assert_eq!(live + arena.free.len(), arena.slots.len());
            assert!(arena.free.is_sorted_by(|a, b| a > b));
            let nothing = arena.marks();
            arena.sweep(&nothing);
            assert_eq!(arena.free.len(), arena.slots.len());
        }
        assert!(arena.slots.len() <= 1500);
    }

    #[test]
    fn what_was_new_leaves_its_places_in_the_same_order() {
        let mut arena = Arena::default();
        let first: Vec<_> = (0..100).map(|value| arena.insert(value).index()).collect();
        for _ in 0..5 {
            let nothing = arena.marks();
            arena.sweep_young(&nothing);
            let again: Vec<_> = (0..100).map(|value| arena.insert(value).index()).collect();
            assert_eq!(again, first);
        }
    }
}
