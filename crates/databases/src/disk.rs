//! The file of a storage key.

use crate::files::Drawer;
use crate::range::Bounds;
use crate::schema::{Name, Schema};
use redb::backends::{FileBackend, InMemoryBackend};
use redb::{
    Builder, Database, DatabaseError, Durability, Error, ReadOnlyTable, ReadableDatabase, ReadableTable,
    StorageError, TableDefinition,
};
use std::collections::BTreeMap;

/// Everything there is: see [`place`] for the records, and below for the rest.
const TABLE: TableDefinition<&[u8], &[u8]> = TableDefinition::new("data");

/// How many bytes all names and values have.
const SIZE: &[u8] = &[1];
/// Comes before the name of a database, whose value is its number and schema.
const NAMES: u8 = 2;
/// Comes before the number of a database, a store and an index.
const RECORDS: u8 = 3;

/// How much of a file stays in memory.
const CACHE: usize = 8 << 20;

/// What to write: values, or nothing where a record goes.
pub type Writes = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// Where the records of a store (0) or the entries of an index are.
pub fn place(database: u32, store: u32, index: u32) -> Vec<u8> {
    let mut place = vec![RECORDS];
    [database, store, index].iter().for_each(|number| place.extend(number.to_be_bytes()));
    place
}

/// Opens a file, or something in memory. A damaged file is put aside.
pub fn open_file(drawer: Option<&Drawer>, part: Option<&str>) -> Result<Database, Error> {
    let mut builder = Builder::new();
    builder.set_cache_size(CACHE);
    let Some(drawer) = drawer else { return Ok(builder.create_with_backend(InMemoryBackend::new())?) };
    let open = || {
        let file = drawer.open(part).map_err(StorageError::Io)?;
        builder.create_with_backend(FileBackend::new(file))
    };
    match open() {
        Err(DatabaseError::Storage(StorageError::Corrupted(problem))) => {
            eprintln!("what {drawer} stored is damaged: {problem}");
            // Without this, the site would not work any more.
            drawer.put_aside(part).map_err(Error::Io)?;
            Ok(open()?)
        }
        result => Ok(result?),
    }
}

pub struct Disk {
    data: Database,
}

/// The data as it is at one moment.
pub struct Snapshot(ReadOnlyTable<&'static [u8], &'static [u8]>);

pub struct Known {
    pub name: Name,
    pub id: u32,
    pub schema: Schema,
}

impl Disk {
    /// Opens a file, or something in memory.
    pub fn open(drawer: Option<&Drawer>) -> Result<Self, Error> {
        let data = open_file(drawer, None)?;
        // Nobody can read a table before it is there.
        let writes = data.begin_write()?;
        writes.open_table(TABLE)?;
        writes.commit()?;
        Ok(Self { data })
    }

    pub fn snapshot(&self) -> Result<Snapshot, Error> {
        Ok(Snapshot(self.data.begin_read()?.open_table(TABLE)?))
    }

    pub fn known(&self) -> Result<Vec<Known>, Error> {
        let mut known = Vec::new();
        for entry in self.snapshot()?.0.range(&[NAMES][..]..&[RECORDS][..])? {
            let (key, value) = entry?;
            let name = key.value()[1..].as_chunks::<2>().0.iter().map(|unit| u16::from_be_bytes(*unit));
            let Some((id, schema)) = value.value().split_first_chunk::<4>() else { continue };
            if let Some(schema) = Schema::read(schema) {
                known.push(Known { name: name.collect(), id: u32::from_be_bytes(*id), schema });
            }
        }
        Ok(known)
    }

    /// Writes everything or nothing.
    pub fn write(&self, writes: &Writes, is_strict: bool) -> Result<(), Error> {
        let mut transaction = self.data.begin_write()?;
        transaction.set_durability(if is_strict { Durability::Immediate } else { Durability::None })?;
        {
            let mut table = transaction.open_table(TABLE)?;
            let mut size = number(table.get(SIZE)?.map(|size| size.value().to_vec()));
            for (key, value) in writes {
                let old = match value {
                    Some(value) => {
                        size += (key.len() + value.len()) as u64;
                        table.insert(&key[..], &value[..])?
                    }
                    None => table.remove(&key[..])?,
                };
                size -= old.map_or(0, |old| (key.len() + old.value().len()) as u64).min(size);
            }
            table.insert(SIZE, &size.to_be_bytes()[..])?;
        }
        Ok(transaction.commit()?)
    }

    /// Makes sure that everything written so far survives a crash.
    pub fn flush(&self) -> Result<(), Error> {
        Ok(self.data.begin_write()?.commit()?)
    }

    /// Removes a database with everything in it.
    pub fn delete(&self, name: &[u16], id: u32) -> Result<(), Error> {
        let mut writes = Writes::from([(name_key(name), None)]);
        let (from, to) = (place(id, 0, 0), place(id + 1, 0, 0));
        for entry in self.snapshot()?.0.range(&from[..]..&to[..])? {
            writes.insert(entry?.0.value().to_vec(), None);
        }
        self.write(&writes, false)
    }

    pub fn size(&self) -> Result<u64, Error> {
        self.snapshot()?.size()
    }
}

/// How a schema is saved.
pub fn schema_entry(name: &[u16], id: u32, schema: &Schema) -> (Vec<u8>, Option<Vec<u8>>) {
    let mut value = id.to_be_bytes().to_vec();
    value.extend(schema.write());
    (name_key(name), Some(value))
}

fn name_key(name: &[u16]) -> Vec<u8> {
    std::iter::once(NAMES).chain(name.iter().flat_map(|unit| unit.to_be_bytes())).collect()
}

fn number(bytes: Option<Vec<u8>>) -> u64 {
    bytes.and_then(|bytes| bytes.try_into().ok()).map_or(0, u64::from_be_bytes)
}

impl Snapshot {
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.0.get(key)?.map(|value| value.value().to_vec()))
    }

    pub fn size(&self) -> Result<u64, Error> {
        self.get(SIZE).map(number)
    }

    /// The data between bounds with some writes on top, in order, until `visit`
    /// returns false.
    pub fn scan(
        &self,
        writes: &Writes,
        bounds: &Bounds,
        is_back: bool,
        visit: &mut dyn FnMut(&[u8], &[u8]) -> bool,
    ) -> Result<(), Error> {
        if bounds.is_empty() {
            return Ok(());
        }
        let mut old = self.0.range(&bounds.from[..]..&bounds.to[..])?;
        let mut new = writes.range(bounds.from.clone()..bounds.to.clone());
        let mut next_old = || if is_back { old.next_back() } else { old.next() }.transpose();
        let mut next_new = || if is_back { new.next_back() } else { new.next() };
        let (mut from_old, mut from_new) = (next_old()?, next_new());
        loop {
            let order = match (&from_old, &from_new) {
                (None, None) => return Ok(()),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some((old, _)), Some((new, _))) => {
                    let order = old.value().cmp(&new[..]);
                    if is_back { order.reverse() } else { order }
                }
            };
            let goes_on = if order.is_lt() {
                from_old.as_ref().is_none_or(|(key, value)| visit(key.value(), value.value()))
            } else {
                from_new.is_none_or(|(key, value)| value.as_ref().is_none_or(|value| visit(key, value)))
            };
            if !goes_on {
                return Ok(());
            }
            if order.is_le() {
                from_old = next_old()?;
            }
            if order.is_ge() {
                from_new = next_new();
            }
        }
    }
}
