//! <https://w3c.github.io/IndexedDB/#range-construct>

use crate::key::{AFTER, Key};

/// Keys between two bounds, each with whether it is itself outside.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Range {
    pub lower: Option<(Key, bool)>,
    pub upper: Option<(Key, bool)>,
}

/// <https://w3c.github.io/IndexedDB/#cursor-direction>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

impl Direction {
    pub fn is_back(self) -> bool {
        matches!(self, Self::Prev | Self::PrevUnique)
    }

    pub fn is_unique(self) -> bool {
        matches!(self, Self::NextUnique | Self::PrevUnique)
    }
}

/// Bytes from the first on, up to before the second. As no key begins another
/// one, `AFTER` behind a key is after everything that begins with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub from: Vec<u8>,
    pub to: Vec<u8>,
}

impl Range {
    pub fn only(key: Key) -> Self {
        Self { lower: Some((key.clone(), false)), upper: Some((key, false)) }
    }

    pub fn includes(&self, key: &Key) -> bool {
        let bounds = self.bounds(&[]);
        let bytes = key.to_bytes();
        bounds.from <= bytes && bytes < bounds.to
    }

    /// Where the records are whose keys come after `prefix`.
    pub fn bounds(&self, prefix: &[u8]) -> Bounds {
        let (mut from, mut to) = (prefix.to_vec(), prefix.to_vec());
        if let Some((key, is_open)) = &self.lower {
            key.write(&mut from);
            if *is_open {
                from.push(AFTER);
            }
        }
        match &self.upper {
            Some((key, is_open)) => {
                key.write(&mut to);
                if !is_open {
                    to.push(AFTER);
                }
            }
            None => to.push(AFTER),
        }
        Bounds { from, to }
    }
}

impl Bounds {
    pub fn is_empty(&self) -> bool {
        self.from >= self.to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_know_their_keys() {
        let (one, two, three) = (Key::Number(1.0), Key::Number(2.0), Key::Array(vec![]));
        let range = Range { lower: Some((one.clone(), true)), upper: Some((three.clone(), false)) };
        assert_eq!([&one, &two, &three].map(|key| range.includes(key)), [false, true, true]);
        let range = Range { lower: Some((one.clone(), false)), upper: Some((three.clone(), true)) };
        assert_eq!([&one, &two, &three].map(|key| range.includes(key)), [true, true, false]);
        assert!(Range::default().includes(&three) && Range::only(two.clone()).includes(&two));
        assert!(!Range::only(two).includes(&one));
    }
}
