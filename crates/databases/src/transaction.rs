//! What a transaction reads and writes.
//!
//! A record is saved with the keys that it has in indexes, so that it can be
//! removed from them without looking into its value.

use crate::disk::{Disk, Snapshot, Writes, place};
use crate::key::{self, AFTER, Key};
use crate::range::{Bounds, Direction, Range};
use crate::schema::Schema;
use redb::Error;
use std::sync::Arc;

/// The largest number of a key generator: <https://w3c.github.io/IndexedDB/#key-generator-construct>
const LAST: u64 = 1 << 53;
/// Where the number of a generator is, which is no index.
const GENERATOR: u32 = u32::MAX;

/// What is written once a transaction is done.
#[derive(Default)]
pub struct Changes {
    pub(crate) writes: Writes,
    /// How many bytes these are.
    pub(crate) size: u64,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }
}

/// A store, or one of its indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub store: u32,
    pub index: Option<u32>,
}

/// A record, as a store or an index has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: Key,
    /// The same as the key unless this is from an index.
    pub primary: Key,
    /// Empty if nobody asked for it.
    pub value: Vec<u8>,
}

/// A key is there already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken;

pub struct Transaction {
    database: u32,
    snapshot: Snapshot,
    changes: Changes,
    /// As it is within this transaction.
    pub schema: Arc<Schema>,
}

/// Keys in indexes, with the numbers of those.
type IndexKeys<'a> = Vec<(u32, &'a [u8])>;

/// Splits a saved record into its keys in indexes and its value.
fn split(record: &[u8]) -> Option<(IndexKeys<'_>, &[u8])> {
    let int = |rest: &mut &[u8]| Some(u32::from_be_bytes(rest.split_off(..4)?.try_into().ok()?));
    let mut rest = record;
    let count = int(&mut rest)?;
    let mut keys = Vec::new();
    for _ in 0..count {
        let (index, length) = (int(&mut rest)?, int(&mut rest)?);
        keys.push((index, rest.split_off(..length as usize)?));
    }
    Some((keys, rest))
}

fn join(keys: &[(u32, Vec<u8>)], value: &[u8]) -> Vec<u8> {
    let size: usize = keys.iter().map(|(_, key)| 8 + key.len()).sum();
    let mut record = Vec::with_capacity(4 + size + value.len());
    record.extend((keys.len() as u32).to_be_bytes());
    for (index, key) in keys {
        record.extend(index.to_be_bytes());
        record.extend((key.len() as u32).to_be_bytes());
        record.extend(key);
    }
    record.extend(value);
    record
}

impl Transaction {
    pub(crate) fn new(disk: &Disk, database: u32, schema: Arc<Schema>) -> Result<Self, Error> {
        Ok(Self { database, snapshot: disk.snapshot()?, changes: Changes::default(), schema })
    }

    pub fn into_changes(self) -> (Changes, Arc<Schema>) {
        (self.changes, self.schema)
    }

    fn place(&self, source: Source) -> Vec<u8> {
        place(self.database, source.store, source.index.unwrap_or(0))
    }

    fn write(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        self.changes.size += (key.len() + value.as_ref().map_or(0, Vec::len)) as u64;
        self.changes.writes.insert(key, value);
    }

    fn read(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        match self.changes.writes.get(key) {
            Some(value) => Ok(value.clone()),
            None => self.snapshot.get(key),
        }
    }

    /// How many bytes all databases of the origin had at the start.
    pub fn size(&self) -> Result<u64, Error> {
        self.snapshot.size()
    }

    /// How many bytes this wrote.
    pub fn written(&self) -> u64 {
        self.changes.size
    }

    /// The number that the next generated key has.
    pub fn generator(&self, store: u32) -> Result<u64, Error> {
        let number = self.read(&place(self.database, store, GENERATOR))?;
        Ok(number.and_then(|number| number.try_into().ok()).map_or(1, u64::from_be_bytes))
    }

    pub fn set_generator(&mut self, store: u32, number: u64) {
        self.write(place(self.database, store, GENERATOR), Some(number.to_be_bytes().to_vec()));
    }

    /// <https://w3c.github.io/IndexedDB/#generate-a-key>
    pub fn generate(&mut self, store: u32) -> Result<Option<Key>, Error> {
        let number = self.generator(store)?;
        if number > LAST {
            return Ok(None);
        }
        self.set_generator(store, number + 1);
        Ok(Some(Key::Number(number as f64)))
    }

    /// Makes later generated keys greater than one that a script chose:
    /// <https://w3c.github.io/IndexedDB/#possibly-update-the-key-generator>
    pub fn skip_generated(&mut self, store: u32, key: &Key) -> Result<(), Error> {
        if let Key::Number(number) = key {
            let next = number.min(LAST as f64).floor();
            if next >= self.generator(store)? as f64 {
                self.set_generator(store, next as u64 + 1);
            }
        }
        Ok(())
    }

    /// Stores a record with its keys in indexes, each of which may be there more
    /// than once: <https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store>
    pub fn put(
        &mut self,
        store: u32,
        key: &Key,
        value: &[u8],
        in_indexes: &[(u32, Key)],
        overwrites: bool,
    ) -> Result<Result<(), Taken>, Error> {
        let mut at = self.place(Source { store, index: None });
        let primary = key.to_bytes();
        at.extend(&primary);
        let old = self.read(&at)?;
        if old.is_some() && !overwrites {
            return Ok(Err(Taken));
        }
        let mut keys: Vec<(u32, Vec<u8>)> =
            in_indexes.iter().map(|(id, key)| (*id, key.to_bytes())).collect();
        keys.sort_unstable();
        keys.dedup();
        let schema = self.schema.clone();
        let is_unique =
            |id: u32| schema.store(store).and_then(|s| s.index(id)).is_some_and(|index| index.is_unique);
        for (id, key) in keys.iter().filter(|(id, _)| is_unique(*id)) {
            if self.is_taken(store, *id, key, &primary)? {
                return Ok(Err(Taken));
            }
        }
        if let Some(old) = old {
            self.unlink(store, &primary, &old);
        }
        for (id, key) in &keys {
            let entry = [&self.place(Source { store, index: Some(*id) })[..], key, &primary].concat();
            self.write(entry, Some(Vec::new()));
        }
        self.write(at, Some(join(&keys, value)));
        Ok(Ok(()))
    }

    /// Whether another record has a key in an index.
    fn is_taken(&self, store: u32, index: u32, key: &[u8], primary: &[u8]) -> Result<bool, Error> {
        let from = [&self.place(Source { store, index: Some(index) })[..], key].concat();
        let to = [&from[..], &[AFTER]].concat();
        let (length, mut is_taken) = (from.len(), false);
        self.snapshot.scan(&self.changes.writes, &Bounds { from, to }, false, &mut |entry, _| {
            is_taken = &entry[length..] != primary;
            !is_taken
        })?;
        Ok(is_taken)
    }

    /// Removes a record from the indexes.
    fn unlink(&mut self, store: u32, primary: &[u8], record: &[u8]) {
        let schema = self.schema.clone();
        let Some((keys, _)) = split(record) else { return };
        for (index, key) in keys {
            // The index may be gone.
            if schema.store(store).is_some_and(|store| store.index(index).is_some()) {
                let entry = [&self.place(Source { store, index: Some(index) })[..], key, primary].concat();
                self.write(entry, None);
            }
        }
    }

    pub fn delete(&mut self, store: u32, range: &Range) -> Result<(), Error> {
        let prefix = self.place(Source { store, index: None });
        let mut found: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        self.snapshot.scan(&self.changes.writes, &range.bounds(&prefix), false, &mut |key, record| {
            // Only what is needed to find it in the indexes.
            let end = split(record).map_or(0, |(_, value)| record.len() - value.len());
            found.push((key.to_vec(), record[..end].to_vec()));
            true
        })?;
        for (key, record) in found {
            self.unlink(store, &key[prefix.len()..], &record);
            self.write(key, None);
        }
        Ok(())
    }

    fn wipe(&mut self, prefix: Vec<u8>) -> Result<(), Error> {
        let to = [&prefix[..], &[AFTER; 13]].concat();
        let mut found = Vec::new();
        self.snapshot.scan(&self.changes.writes, &Bounds { from: prefix, to }, false, &mut |key, _| {
            found.push(key.to_vec());
            true
        })?;
        found.into_iter().for_each(|key| self.write(key, None));
        Ok(())
    }

    /// Removes all records of a store. Its key generator goes on.
    pub fn clear(&mut self, store: u32) -> Result<(), Error> {
        let generator = self.read(&place(self.database, store, GENERATOR))?;
        self.wipe_store(store)?;
        if generator.is_some() {
            self.write(place(self.database, store, GENERATOR), generator);
        }
        Ok(())
    }

    /// Removes everything that a store has.
    pub fn wipe_store(&mut self, store: u32) -> Result<(), Error> {
        self.wipe(place(self.database, store, 0)[..9].to_vec())
    }

    pub fn wipe_index(&mut self, store: u32, index: u32) -> Result<(), Error> {
        self.wipe(place(self.database, store, index))
    }

    /// Fills a new index. `keys` finds those of a value. Fails if the index is
    /// unique and two records have the same key.
    pub fn fill_index(
        &mut self,
        store: u32,
        index: u32,
        keys: &dyn Fn(&[u8]) -> Vec<Key>,
    ) -> Result<Result<(), Taken>, Error> {
        let mut records = Vec::new();
        let place = self.place(Source { store, index: None });
        let bounds = Range::default().bounds(&place);
        self.snapshot.scan(&self.changes.writes, &bounds, false, &mut |key, record| {
            if let Some((old, value)) = split(record) {
                let new = keys(value);
                if !new.is_empty() {
                    let old = old.into_iter().map(|(id, key)| (id, key.to_vec()));
                    let new = new.iter().map(|key| (index, key.to_bytes()));
                    records.push((key[place.len()..].to_vec(), old.chain(new).collect(), value.to_vec()));
                }
            }
            true
        })?;
        let is_unique = self.schema.store(store).and_then(|s| s.index(index)).is_some_and(|i| i.is_unique);
        for (primary, mut keys, value) in records {
            let keys: &mut Vec<(u32, Vec<u8>)> = &mut keys;
            keys.sort_unstable();
            keys.dedup();
            for (_, key) in keys.iter().filter(|(id, _)| *id == index) {
                if is_unique && self.is_taken(store, index, key, &primary)? {
                    return Ok(Err(Taken));
                }
                let entry = [&self.place(Source { store, index: Some(index) })[..], key, &primary].concat();
                self.write(entry, Some(Vec::new()));
            }
            self.write([&place[..], &primary].concat(), Some(join(keys, &value)));
        }
        Ok(Ok(()))
    }

    pub fn count(&self, source: Source, range: &Range) -> Result<u32, Error> {
        let (mut count, bounds) = (0, range.bounds(&self.place(source)));
        self.snapshot.scan(&self.changes.writes, &bounds, false, &mut |_, _| {
            count += 1;
            true
        })?;
        Ok(count)
    }

    /// Up to `most` records in a range.
    pub fn list(
        &self,
        source: Source,
        range: &Range,
        direction: Direction,
        most: usize,
        with_values: bool,
    ) -> Result<Vec<Entry>, Error> {
        let bounds = range.bounds(&self.place(source));
        self.find(source, bounds, direction, most, with_values)
    }

    /// The record of a cursor that has to be after `position` or, going back,
    /// before it. With a `target`, it is at least there, given by its key and
    /// maybe its primary key: <https://w3c.github.io/IndexedDB/#iterate-a-cursor>
    pub fn next(
        &self,
        source: Source,
        range: &Range,
        direction: Direction,
        position: Option<(&Key, &Key)>,
        target: Option<(&Key, Option<&Key>)>,
        with_value: bool,
    ) -> Result<Option<Entry>, Error> {
        let prefix = self.place(source);
        let Bounds { mut from, mut to } = range.bounds(&prefix);
        let at = |key: &Key, primary: Option<&Key>, is_after: bool| {
            let mut bytes = prefix.clone();
            key.write(&mut bytes);
            if let Some(primary) = primary.filter(|_| source.index.is_some()) {
                primary.write(&mut bytes);
            }
            if is_after {
                bytes.push(AFTER);
            }
            bytes
        };
        if let Some((key, primary)) = position {
            let primary = (!direction.is_unique()).then_some(primary);
            if direction.is_back() {
                to = to.min(at(key, primary, false));
            } else {
                from = from.max(at(key, primary, true));
            }
        }
        if let Some((key, primary)) = target {
            if direction.is_back() {
                to = to.min(at(key, primary, true));
            } else {
                from = from.max(at(key, primary, false));
            }
        }
        Ok(self.find(source, Bounds { from, to }, direction, 1, with_value)?.pop())
    }

    fn find(
        &self,
        source: Source,
        bounds: Bounds,
        direction: Direction,
        most: usize,
        with_values: bool,
    ) -> Result<Vec<Entry>, Error> {
        let (start, writes) = (self.place(source).len(), &self.changes.writes);
        let is_unique = direction.is_unique() && source.index.is_some();
        // Keys without what comes before them, and values if this is a store.
        let mut found: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        self.snapshot.scan(writes, &bounds, direction.is_back(), &mut |key, record| {
            let key = &key[start..];
            if is_unique && let Some((last, _)) = found.last_mut() {
                let length = key::length(key).unwrap_or(key.len());
                if last.get(..length) == Some(&key[..length]) {
                    // Of those with the same key, the first counts in any case.
                    if direction.is_back() {
                        *last = key.to_vec();
                    }
                    return true;
                }
            }
            if found.len() == most {
                return false;
            }
            let value = split(record).filter(|_| with_values && source.index.is_none());
            found.push((key.to_vec(), value.map(|(_, value)| value.to_vec()).unwrap_or_default()));
            // More with the same key may follow, one of which counts instead.
            is_unique && direction.is_back() || found.len() < most
        })?;
        let mut entries = Vec::with_capacity(found.len());
        for (bytes, mut value) in found {
            let mut rest = &bytes[..];
            let Some(key) = Key::read(&mut rest) else { continue };
            let primary = if source.index.is_some() {
                if with_values {
                    let at = [&self.place(Source { index: None, ..source })[..], rest].concat();
                    let record = self.read(&at)?.unwrap_or_default();
                    value = split(&record).map(|(_, value)| value.to_vec()).unwrap_or_default();
                }
                Key::read(&mut rest).unwrap_or(Key::Array(Vec::new()))
            } else {
                key.clone()
            };
            entries.push(Entry { key, primary, value });
        }
        Ok(entries)
    }
}
