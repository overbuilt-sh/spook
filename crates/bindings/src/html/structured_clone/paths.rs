//! Keys inside of values, found without making objects of them:
//! <https://w3c.github.io/IndexedDB/#key-path-construct>

use super::{Object, Part, Stored, Text};
use spook_databases::{Key, KeyPath};

/// How deep arrays in keys may be nested.
pub const DEEPEST: usize = 1000;
/// How many keys may be in one.
pub const MOST_KEYS: usize = 1 << 20;

/// What is at a key path.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Key(Key),
    Nothing,
    /// Something that cannot be a key.
    Invalid,
}

impl Text {
    fn units(&self) -> Vec<u16> {
        match self {
            Self::Latin1(bytes) => bytes.iter().map(|byte| u16::from(*byte)).collect(),
            Self::Utf16(units) => units.to_vec(),
        }
    }

    fn is(&self, name: &[u16]) -> bool {
        match self {
            Self::Latin1(bytes) => {
                bytes.len() == name.len() && bytes.iter().zip(name).all(|(a, b)| u16::from(*a) == *b)
            }
            Self::Utf16(units) => **units == *name,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Latin1(bytes) => bytes.len(),
            Self::Utf16(units) => units.len(),
        }
    }

    fn from_text(text: &str) -> Self {
        Self::Utf16(text.encode_utf16().collect())
    }
}

fn identifiers(path: &[u16]) -> impl DoubleEndedIterator<Item = &[u16]> {
    path.split(|unit| *unit == u16::from(b'.')).filter(|name| !name.is_empty())
}

/// How many bytes an element of a view has.
fn element_size(kind: &str) -> usize {
    match kind {
        "Int16Array" | "Uint16Array" | "Float16Array" => 2,
        "Int32Array" | "Uint32Array" | "Float32Array" => 4,
        "Float64Array" | "BigInt64Array" | "BigUint64Array" => 8,
        _ => 1,
    }
}

impl Stored {
    fn property(&self, of: &Part, name: &[u16]) -> Option<Part> {
        let is = |text: &str| text.encode_utf16().eq(name.iter().copied());
        let number = |number: usize| Some(Part::Number(number as f64));
        let object = match of {
            Part::String(text) => return number(text.len()).filter(|_| is("length")),
            Part::Object(at) => self.objects.get(*at)?,
            _ => return None,
        };
        match object {
            Object::Array(length, _) if is("length") => number(*length as usize),
            Object::Boxed(Part::String(text)) if is("length") => number(text.len()),
            Object::Blob(blob) => match &blob.name {
                _ if is("size") => number(blob.bytes.len()),
                _ if is("type") => Some(Part::String(Text::from_text(&blob.kind))),
                Some(name) if is("name") => Some(Part::String(Text::from_text(name))),
                Some(_) if is("lastModified") => Some(Part::Number(blob.modified)),
                _ => None,
            },
            Object::Plain(properties) | Object::Array(_, properties) => {
                let found = properties.iter().find(|(known, _)| known.is(name));
                found.map(|(_, part)| part.clone()).filter(|part| !matches!(part, Part::Undefined))
            }
            _ => None,
        }
    }

    /// <https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value>
    fn at(&self, path: &[u16]) -> Option<Part> {
        identifiers(path).try_fold(self.root.clone(), |part, name| self.property(&part, name))
    }

    /// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
    fn key(&self, part: &Part, around: &mut Vec<usize>, count: &mut usize) -> Option<Key> {
        *count += 1;
        let at = match part {
            Part::Number(number) if !number.is_nan() => return Some(Key::Number(*number)),
            Part::String(text) => return Some(Key::String(text.units())),
            Part::Object(at) if around.len() < DEEPEST && *count < MOST_KEYS => *at,
            _ => return None,
        };
        match self.objects.get(at)? {
            Object::Date(time) if !time.is_nan() => Some(Key::Date(*time)),
            Object::Buffer(bytes, _) => Some(Key::Binary(bytes.clone())),
            Object::View { kind, buffer, offset, length } => {
                let Object::Buffer(bytes, _) = self.objects.get(*buffer)? else { return None };
                let end = length.map_or(bytes.len(), |length| offset + length * element_size(kind));
                Some(Key::Binary(bytes.get(*offset..end)?.to_vec()))
            }
            Object::Array(length, properties) if !around.contains(&at) => {
                around.push(at);
                // Indexes come before other names, in order.
                let own = properties.get(..*length as usize)?.iter().enumerate();
                let keys = own.map(|(index, (name, part))| {
                    let index: Vec<u16> = index.to_string().encode_utf16().collect();
                    self.key(part, around, count).filter(|_| name.is(&index))
                });
                let keys = keys.collect::<Option<_>>();
                around.pop();
                keys.map(Key::Array)
            }
            _ => None,
        }
    }

    fn to_key(&self, part: Option<Part>) -> Found {
        match part.map(|part| self.key(&part, &mut Vec::new(), &mut 0)) {
            None => Found::Nothing,
            Some(None) => Found::Invalid,
            Some(Some(key)) => Found::Key(key),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
    pub fn key_at(&self, path: &KeyPath) -> Found {
        match path {
            KeyPath::None => Found::Nothing,
            KeyPath::One(path) => self.to_key(self.at(path)),
            KeyPath::Many(paths) => {
                let mut keys = Vec::new();
                for path in paths {
                    match self.to_key(self.at(path)) {
                        Found::Key(key) => keys.push(key),
                        other => return other,
                    }
                }
                Found::Key(Key::Array(keys))
            }
        }
    }

    /// The keys that this has in an index. With several entries, those that
    /// cannot be keys do not count.
    pub fn index_keys(&self, path: &KeyPath, is_multi_entry: bool) -> Vec<Key> {
        if let KeyPath::One(path) = path
            && is_multi_entry
            && let Some(part) = self.at(path)
            && let Part::Object(at) = part
            && let Some(Object::Array(_, properties)) = self.objects.get(at)
        {
            let is_index = |name: &Text| name.units().iter().all(|unit| (0x30..=0x39).contains(unit));
            let items = properties.iter().filter(|(name, _)| is_index(name));
            return items.filter_map(|(_, part)| self.key(part, &mut vec![at], &mut 0)).collect();
        }
        match self.key_at(path) {
            Found::Key(key) => vec![key],
            _ => Vec::new(),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#check-that-a-key-could-be-injected-into-a-value>
    pub fn can_inject(&self, path: &[u16]) -> bool {
        let mut names: Vec<&[u16]> = identifiers(path).collect();
        names.pop();
        let takes_properties = |part: &Part| {
            matches!(part, Part::Object(at)
                if matches!(self.objects.get(*at), Some(Object::Plain(_) | Object::Array(..))))
        };
        let mut part = self.root.clone();
        for name in names {
            if !takes_properties(&part) {
                return false;
            }
            match self.property(&part, name) {
                Some(next) => part = next,
                None => return true,
            }
        }
        takes_properties(&part)
    }

    /// Puts a generated number at a path where [`Self::can_inject`] is true:
    /// <https://w3c.github.io/IndexedDB/#inject-a-key-into-a-value-using-a-key-path>
    pub fn inject(&mut self, path: &[u16], number: f64) {
        let names: Vec<&[u16]> = identifiers(path).collect();
        let mut part = self.root.clone();
        for (index, name) in names.iter().enumerate() {
            let next = self.property(&part, name).filter(|_| index + 1 < names.len());
            let next = next.unwrap_or_else(|| {
                let new = if index + 1 < names.len() {
                    self.objects.push(Object::Plain(Vec::new()));
                    Part::Object(self.objects.len() - 1)
                } else {
                    Part::Number(number)
                };
                if let Part::Object(at) = part
                    && let Some(Object::Plain(properties) | Object::Array(_, properties)) =
                        self.objects.get_mut(at)
                {
                    properties.retain(|(known, _)| !known.is(name));
                    properties.push((Text::Utf16((*name).into()), new.clone()));
                }
                new
            });
            part = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn keys_are_found_in_values() {
        let text = |text: &str| Text::Latin1(text.as_bytes().into());
        let array = vec![(text("0"), Part::String(text("x"))), (text("1"), Part::Bool(true))];
        let mut stored = Stored {
            root: Part::Object(0),
            objects: vec![
                Object::Plain(vec![(text("list"), Part::Object(1)), (text("n"), Part::Number(2.0))]),
                Object::Array(2, array),
            ],
        };
        let one = |path: &str| KeyPath::One(units(path));
        let x = Key::String(units("x"));
        assert_eq!(stored.key_at(&one("list.length")), Found::Key(Key::Number(2.0)));
        assert_eq!(stored.key_at(&one("list")), Found::Invalid);
        assert_eq!(stored.key_at(&one("list.0.length")), Found::Key(Key::Number(1.0)));
        assert_eq!(stored.key_at(&one("missing.length")), Found::Nothing);
        assert_eq!(stored.index_keys(&one("list"), true), [x]);
        assert_eq!(stored.index_keys(&one("list"), false), []);
        assert!(stored.can_inject(&units("a.b")) && !stored.can_inject(&units("n.b")));
        stored.inject(&units("a.b"), 9.0);
        let both = KeyPath::Many(vec![units("a.b"), units("n")]);
        let keys = Key::Array(vec![Key::Number(9.0), Key::Number(2.0)]);
        assert_eq!(stored.key_at(&both), Found::Key(keys));
    }
}
