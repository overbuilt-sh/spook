use std::ops::{Deref, DerefMut};

use crate::value::Packed;

/// Most objects and environments have no more values than this.
const FEW: usize = 4;

/// The values of properties or variables. A few are kept in place, so that
/// small objects take a single piece of memory.
#[derive(Clone, Debug)]
pub enum Slots {
    Few([Packed; FEW], u8),
    Many(Vec<Packed>),
}

impl Default for Slots {
    #[inline]
    fn default() -> Self {
        Self::Few([Packed::UNDEFINED; FEW], 0)
    }
}

impl Slots {
    #[inline]
    pub fn with_capacity(count: usize) -> Self {
        if count <= FEW { Self::default() } else { Self::Many(Vec::with_capacity(count)) }
    }

    #[inline]
    pub fn push(&mut self, value: Packed) {
        match self {
            Self::Few(values, len) => {
                if let Some(slot) = values.get_mut(usize::from(*len)) {
                    *slot = value;
                    *len += 1;
                } else {
                    self.push_beyond(value);
                }
            }
            Self::Many(values) => values.push(value),
        }
    }

    #[cold]
    fn push_beyond(&mut self, value: Packed) {
        let mut values = Vec::with_capacity(FEW * 2);
        values.extend_from_slice(self);
        values.push(value);
        *self = Self::Many(values);
    }
}

impl Deref for Slots {
    type Target = [Packed];

    #[inline]
    fn deref(&self) -> &[Packed] {
        match self {
            Self::Few(values, len) => &values[..usize::from(*len).min(FEW)],
            Self::Many(values) => values,
        }
    }
}

impl DerefMut for Slots {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Packed] {
        match self {
            Self::Few(values, len) => &mut values[..usize::from(*len).min(FEW)],
            Self::Many(values) => values,
        }
    }
}

impl From<&[Packed]> for Slots {
    #[inline]
    fn from(values: &[Packed]) -> Self {
        if values.len() > FEW {
            return Self::Many(values.to_vec());
        }
        let mut slots = [Packed::UNDEFINED; FEW];
        slots.iter_mut().zip(values).for_each(|(slot, value)| *slot = *value);
        Self::Few(slots, values.len() as u8)
    }
}

impl FromIterator<Packed> for Slots {
    fn from_iter<I: IntoIterator<Item = Packed>>(values: I) -> Self {
        let mut slots = Self::default();
        values.into_iter().for_each(|value| slots.push(value));
        slots
    }
}
