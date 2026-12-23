//! Things that are freed once nothing marks them as in use.

#[derive(Debug)]
struct Entry<T> {
    /// The last collection that found this in use.
    mark: u32,
    value: Option<T>,
}

#[derive(Debug)]
pub struct Arena<T> {
    entries: Vec<Entry<T>>,
    free: Vec<u32>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self { entries: Vec::new(), free: Vec::new() }
    }
}

impl<T> Arena<T> {
    #[inline]
    pub fn add(&mut self, value: T) -> u32 {
        let entry = Entry { mark: 0, value: Some(value) };
        if let Some(index) = self.free.pop() {
            self.entries[index as usize] = entry;
            return index;
        }
        self.entries.push(entry);
        self.entries.len() as u32 - 1
    }

    #[inline(always)]
    pub fn get(&self, index: u32) -> Option<&T> {
        self.entries.get(index as usize)?.value.as_ref()
    }

    #[inline(always)]
    pub fn get_mut(&mut self, index: u32) -> Option<&mut T> {
        self.entries.get_mut(index as usize)?.value.as_mut()
    }

    /// Returns whether it was there and not marked before.
    pub fn mark(&mut self, index: u32, mark: u32) -> bool {
        match self.entries.get_mut(index as usize) {
            Some(entry) if entry.value.is_some() && entry.mark != mark => {
                entry.mark = mark;
                true
            }
            _ => false,
        }
    }

    pub fn is_marked(&self, index: u32, mark: u32) -> bool {
        self.entries.get(index as usize).is_some_and(|e| e.mark == mark && e.value.is_some())
    }

    /// Frees all that is not marked, after calling `freed` with it.
    pub fn sweep(&mut self, mark: u32, mut freed: impl FnMut(&T)) {
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if entry.mark != mark
                && let Some(value) = entry.value.take()
            {
                freed(&value);
                self.free.push(index as u32);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.entries.len() - self.free.len()
    }
}

impl<T> std::ops::Index<u32> for Arena<T> {
    type Output = T;
    #[inline(always)]
    fn index(&self, index: u32) -> &T {
        self.get(index).expect("nothing in use is freed")
    }
}

impl<T> std::ops::IndexMut<u32> for Arena<T> {
    #[inline(always)]
    fn index_mut(&mut self, index: u32) -> &mut T {
        self.get_mut(index).expect("nothing in use is freed")
    }
}
