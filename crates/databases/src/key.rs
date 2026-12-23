//! Keys, and bytes for them that have the same order.

/// <https://w3c.github.io/IndexedDB/#key-construct>
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Number(f64),
    Date(f64),
    /// UTF-16, which need not be valid.
    String(Vec<u16>),
    Binary(Vec<u8>),
    Array(Vec<Key>),
}

/// Ends strings, binaries and arrays. Everything else is greater.
const END: u8 = 0;
const NUMBER: u8 = 0x10;
const DATE: u8 = 0x20;
const STRING: u8 = 0x30;
const BINARY: u8 = 0x40;
const ARRAY: u8 = 0x50;
/// Greater than any key.
pub const AFTER: u8 = 0xFF;

impl Key {
    /// No result is the beginning of another one, so several in a row have the
    /// order of a list.
    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Number(number) => write_number(out, NUMBER, *number),
            Self::Date(time) => write_number(out, DATE, *time),
            Self::String(units) => {
                out.push(STRING);
                for unit in units {
                    // Short for ASCII, and never the end.
                    match unit {
                        0..0x7F => out.push(*unit as u8 + 1),
                        0x7F..0x407F => out.extend(((unit - 0x7F) | 0x8000).to_be_bytes()),
                        _ => {
                            out.push(0xC0);
                            out.extend(unit.to_be_bytes());
                        }
                    }
                }
                out.push(END);
            }
            Self::Binary(bytes) => {
                out.push(BINARY);
                for byte in bytes {
                    match byte {
                        0 | 1 => out.extend([1, byte + 1]),
                        _ => out.push(*byte),
                    }
                }
                out.push(END);
            }
            Self::Array(keys) => {
                out.push(ARRAY);
                keys.iter().for_each(|key| key.write(out));
                out.push(END);
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    /// Reads one key, and moves on to what comes after it.
    pub fn read(bytes: &mut &[u8]) -> Option<Self> {
        let next = |bytes: &mut &[u8]| bytes.split_off_first().copied();
        Some(match next(bytes)? {
            NUMBER => Self::Number(read_number(bytes)?),
            DATE => Self::Date(read_number(bytes)?),
            STRING => {
                let mut units = Vec::new();
                loop {
                    units.push(match next(bytes)? {
                        END => break,
                        0xC0.. => u16::from_be_bytes([next(bytes)?, next(bytes)?]),
                        first @ 0x80.. => (u16::from_be_bytes([first, next(bytes)?]) & 0x3FFF) + 0x7F,
                        byte => u16::from(byte - 1),
                    });
                }
                Self::String(units)
            }
            BINARY => {
                let mut data = Vec::new();
                loop {
                    data.push(match next(bytes)? {
                        END => break,
                        1 => next(bytes)?.checked_sub(1)?,
                        byte => byte,
                    });
                }
                Self::Binary(data)
            }
            ARRAY => {
                let mut keys = Vec::new();
                while *bytes.first()? != END {
                    keys.push(Self::read(bytes)?);
                }
                next(bytes)?;
                Self::Array(keys)
            }
            _ => return None,
        })
    }

    pub fn from_bytes(mut bytes: &[u8]) -> Option<Self> {
        Self::read(&mut bytes)
    }
}

/// How many of the bytes the first key has.
pub fn length(bytes: &[u8]) -> Option<usize> {
    let end = |from: usize, step: fn(u8) -> usize| {
        let mut at = from;
        while *bytes.get(at)? != END {
            at += step(bytes[at]);
        }
        Some(at + 1)
    };
    match *bytes.first()? {
        NUMBER | DATE => Some(9),
        STRING => end(1, |byte| match byte {
            0xC0.. => 3,
            0x80.. => 2,
            _ => 1,
        }),
        BINARY => end(1, |byte| if byte == 1 { 2 } else { 1 }),
        ARRAY => {
            let mut at = 1;
            while *bytes.get(at)? != END {
                at += length(&bytes[at..])?;
            }
            Some(at + 1)
        }
        _ => None,
    }
}

const SIGN: u64 = 1 << 63;

fn write_number(out: &mut Vec<u8>, tag: u8, number: f64) {
    // There is only one zero.
    let bits = (number + 0.0).to_bits();
    out.push(tag);
    out.extend((if bits & SIGN == 0 { bits | SIGN } else { !bits }).to_be_bytes());
}

fn read_number(bytes: &mut &[u8]) -> Option<f64> {
    let bits = u64::from_be_bytes(bytes.split_off(..8)?.try_into().ok()?);
    Some(f64::from_bits(if bits & SIGN == 0 { !bits } else { bits & !SIGN }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_have_the_order_of_keys() {
        let text = |units: &[u16]| Key::String(units.to_vec());
        let keys = [
            Key::Number(f64::NEG_INFINITY),
            Key::Number(-1.5),
            Key::Number(0.0),
            Key::Number(f64::MIN_POSITIVE),
            Key::Number(1e9),
            Key::Number(f64::INFINITY),
            Key::Date(-1.0),
            Key::Date(8.0),
            text(&[]),
            text(&[0]),
            text(&[0, 0]),
            text(&[0x7E]),
            text(&[0x7F]),
            text(&[0x407E]),
            text(&[0x407F]),
            text(&[0xD800, 1]),
            text(&[0xFFFF]),
            Key::Binary(vec![]),
            Key::Binary(vec![0]),
            Key::Binary(vec![0, 0]),
            Key::Binary(vec![1]),
            Key::Binary(vec![2]),
            Key::Binary(vec![255]),
            Key::Array(vec![]),
            Key::Array(vec![Key::Number(1.0)]),
            Key::Array(vec![Key::Number(1.0), Key::Array(vec![])]),
            Key::Array(vec![text(&[1])]),
            Key::Array(vec![Key::Array(vec![])]),
        ];
        let all: Vec<Vec<u8>> = keys.iter().map(Key::to_bytes).collect();
        assert!(all.is_sorted_by(|a, b| a < b));
        for (key, bytes) in keys.iter().zip(&all) {
            assert_eq!(Key::from_bytes(bytes).as_ref(), Some(key));
            assert_eq!(length(bytes), Some(bytes.len()));
            assert!(all.iter().all(|other| other == bytes || !other.starts_with(bytes)));
            assert!((0..bytes.len()).all(|end| Key::from_bytes(&bytes[..end]).is_none()));
        }
        assert_eq!(Key::Number(-0.0).to_bytes(), Key::Number(0.0).to_bytes());
    }
}
