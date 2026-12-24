use super::{Context, Error, Storage};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Buffer(u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Array,
    Elements,
}

#[derive(Default)]
pub(super) struct Buffers {
    pub(super) objects: BTreeMap<Buffer, (Option<Target>, Storage)>,
    pub(super) bound: [Option<Buffer>; 2],
}

impl Context {
    pub fn create_buffer(&mut self) -> Result<Buffer, Error> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if self.buffers.objects.len() >= 4096 {
            return Err(Error::OutOfMemory);
        }
        let mut next = NEXT.load(Ordering::Relaxed);
        let id = loop {
            let after = next.checked_add(1).ok_or(Error::OutOfMemory)?;
            match NEXT.compare_exchange_weak(next, after, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(id) => break Buffer(id),
                Err(actual) => next = actual,
            }
        };
        self.buffers.objects.insert(id, (None, self.color.budget.allocate(0)?));
        Ok(id)
    }

    pub fn delete_buffer(&mut self, buffer: Buffer) {
        self.buffers.objects.remove(&buffer);
        for attr in &mut self.arrays {
            if attr.buffer == Some(buffer) {
                attr.buffer = None;
            }
        }
        for slot in &mut self.buffers.bound {
            if *slot == Some(buffer) {
                *slot = None;
            }
        }
    }

    pub fn bind_buffer(&mut self, target: Target, buffer: Option<Buffer>) -> Result<(), Error> {
        if let Some(id) = buffer {
            let (kind, _) = self.buffers.objects.get_mut(&id).ok_or(Error::InvalidOperation)?;
            if *kind.get_or_insert(target) != target {
                return Err(Error::InvalidOperation);
            }
        }
        self.buffers.bound[target as usize] = buffer;
        Ok(())
    }

    pub(super) fn bound(&mut self, target: Target) -> Result<&mut Storage, Error> {
        let id = self.buffers.bound[target as usize].ok_or(Error::InvalidOperation)?;
        self.buffers.objects.get_mut(&id).map(|entry| &mut entry.1).ok_or(Error::InvalidOperation)
    }

    pub fn buffer_data(&mut self, target: Target, size: usize, data: Option<&[u8]>) -> Result<(), Error> {
        let store = self.bound(target)?;
        if data.is_some_and(|bytes| bytes.len() != size) {
            return Err(Error::InvalidValue);
        }
        if store.bytes.len() != size {
            *store = store.budget.allocate(size)?;
        } else if data.is_none() {
            store.bytes.fill(0);
        }
        if let Some(bytes) = data {
            store.bytes.copy_from_slice(bytes);
        }
        Ok(())
    }

    pub fn buffer_sub_data(&mut self, target: Target, offset: usize, data: &[u8]) -> Result<(), Error> {
        let end = offset.checked_add(data.len()).ok_or(Error::InvalidValue)?;
        self.bound(target)?.bytes.get_mut(offset..end).ok_or(Error::InvalidValue)?.copy_from_slice(data);
        Ok(())
    }
}

#[test]
fn bindings_and_ranges() {
    use Target::*;
    let budget = super::Budget::default();
    let mut gl = Context::new(&budget, 1, 1, Default::default()).unwrap();
    let mut other = Context::new(&budget, 1, 1, Default::default()).unwrap();
    let b = gl.create_buffer().unwrap();
    assert!(other.bind_buffer(Array, Some(b)).is_err());
    gl.bind_buffer(Array, Some(b)).unwrap();
    assert!(gl.bind_buffer(Elements, Some(b)).is_err());
    gl.buffer_data(Array, 4, None).unwrap();
    gl.buffer_sub_data(Array, 2, &[1, 2]).unwrap();
    assert!(gl.buffer_sub_data(Array, usize::MAX, &[3]).is_err());
    assert!(gl.buffer_data(Array, usize::MAX, None).is_err());
    assert_eq!(gl.bound(Array).unwrap().bytes, [0, 0, 1, 2]);
    gl.buffer_data(Array, 4, None).unwrap();
    assert_eq!(gl.bound(Array).unwrap().bytes, [0; 4]);
    gl.delete_buffer(b);
    assert!(gl.bound(Array).is_err());
    assert!(gl.bind_buffer(Array, Some(b)).is_err());
    assert_eq!(budget.0.get(), 12);
}
