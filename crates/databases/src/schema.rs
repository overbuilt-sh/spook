//! What a database consists of.

/// UTF-16, as scripts have it.
pub type Name = Vec<u16>;

/// Where values have their keys: <https://w3c.github.io/IndexedDB/#key-path-construct>
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum KeyPath {
    #[default]
    None,
    One(Name),
    Many(Vec<Name>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub id: u32,
    pub name: Name,
    pub path: KeyPath,
    pub is_unique: bool,
    pub is_multi_entry: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    pub id: u32,
    pub name: Name,
    pub path: KeyPath,
    pub has_generator: bool,
    pub indexes: Vec<Index>,
    /// Indexes never get the number of one that was deleted.
    pub next_index: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schema {
    /// 0 if the database is not there yet.
    pub version: u64,
    pub stores: Vec<Store>,
    pub next_store: u32,
}

impl Schema {
    pub fn store(&self, id: u32) -> Option<&Store> {
        self.stores.iter().find(|store| store.id == id)
    }

    pub fn store_mut(&mut self, id: u32) -> Option<&mut Store> {
        self.stores.iter_mut().find(|store| store.id == id)
    }

    pub fn store_named(&self, name: &[u16]) -> Option<&Store> {
        self.stores.iter().find(|store| store.name == name)
    }

    pub fn add_store(&mut self, name: Name, path: KeyPath, has_generator: bool) -> &Store {
        let id = self.next_store;
        self.next_store += 1;
        // Number 0 is for the records themselves.
        let store = Store { id, name, path, has_generator, indexes: Vec::new(), next_index: 1 };
        self.stores.push(store);
        &self.stores[self.stores.len() - 1]
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = Writer(vec![FORMAT]);
        out.long(self.version);
        out.int(self.next_store);
        out.int(self.stores.len() as u32);
        for store in &self.stores {
            out.int(store.id);
            out.name(&store.name);
            out.path(&store.path);
            out.0.push(store.has_generator.into());
            out.int(store.next_index);
            out.int(store.indexes.len() as u32);
            for index in &store.indexes {
                out.int(index.id);
                out.name(&index.name);
                out.path(&index.path);
                out.0.extend([u8::from(index.is_unique), u8::from(index.is_multi_entry)]);
            }
        }
        out.0
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut from = Reader(bytes);
        if from.byte()? != FORMAT {
            return None;
        }
        let (version, next_store) = (from.long()?, from.int()?);
        let stores = from.list(|from| {
            Some(Store {
                id: from.int()?,
                name: from.name()?,
                path: from.path()?,
                has_generator: from.byte()? != 0,
                next_index: from.int()?,
                indexes: from.list(|from| {
                    Some(Index {
                        id: from.int()?,
                        name: from.name()?,
                        path: from.path()?,
                        is_unique: from.byte()? != 0,
                        is_multi_entry: from.byte()? != 0,
                    })
                })?,
            })
        })?;
        Some(Self { version, stores, next_store })
    }
}

impl Store {
    pub fn index(&self, id: u32) -> Option<&Index> {
        self.indexes.iter().find(|index| index.id == id)
    }

    pub fn index_named(&self, name: &[u16]) -> Option<&Index> {
        self.indexes.iter().find(|index| index.name == name)
    }
}

/// Goes up when files become different.
const FORMAT: u8 = 1;

struct Writer(Vec<u8>);

impl Writer {
    fn int(&mut self, number: u32) {
        self.0.extend(number.to_be_bytes());
    }

    fn long(&mut self, number: u64) {
        self.0.extend(number.to_be_bytes());
    }

    fn name(&mut self, name: &[u16]) {
        self.int(name.len() as u32);
        name.iter().for_each(|unit| self.0.extend(unit.to_be_bytes()));
    }

    fn path(&mut self, path: &KeyPath) {
        match path {
            KeyPath::None => self.0.push(0),
            KeyPath::One(name) => {
                self.0.push(1);
                self.name(name);
            }
            KeyPath::Many(names) => {
                self.0.push(2);
                self.int(names.len() as u32);
                names.iter().for_each(|name| self.name(name));
            }
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        self.0.split_off_first().copied()
    }

    fn int(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.0.split_off(..4)?.try_into().ok()?))
    }

    fn long(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.0.split_off(..8)?.try_into().ok()?))
    }

    fn list<T>(&mut self, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..self.int()?).map(|_| item(self)).collect()
    }

    fn name(&mut self) -> Option<Name> {
        self.list(|from| Some(u16::from_be_bytes(from.0.split_off(..2)?.try_into().ok()?)))
    }

    fn path(&mut self) -> Option<KeyPath> {
        Some(match self.byte()? {
            0 => KeyPath::None,
            1 => KeyPath::One(self.name()?),
            _ => KeyPath::Many(self.list(Self::name)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_can_be_saved() {
        let mut schema = Schema { version: 7, ..Schema::default() };
        let id = schema.add_store(vec![0xD800], KeyPath::Many(vec![vec![], vec![97]]), true).id;
        let index = Index {
            id: 1,
            name: vec![98],
            path: KeyPath::One(vec![99]),
            is_unique: true,
            is_multi_entry: false,
        };
        schema.store_mut(id).unwrap().indexes.push(index);
        let bytes = schema.write();
        assert_eq!(Schema::read(&bytes), Some(schema));
        assert_eq!(Schema::read(&bytes[..bytes.len() - 1]), None);
    }
}
