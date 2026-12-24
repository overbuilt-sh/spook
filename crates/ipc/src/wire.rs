//! Messages as bytes.

use crate::Error;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// In bytes. Larger things go in parts or through shared memory.
pub const MAX_MESSAGE: usize = 32 << 20;

pub fn encode(message: &impl Serialize) -> Result<Vec<u8>, Error> {
    let bytes = postcard::to_stdvec(message).map_err(|_| Error::Broken("a message cannot be written"))?;
    if bytes.len() > MAX_MESSAGE {
        return Err(Error::Broken("a message is too long"));
    }
    Ok(bytes)
}

/// Everything has to be part of the message.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() > MAX_MESSAGE {
        return Err(Error::Broken("a message is too long"));
    }
    match postcard::take_from_bytes(bytes) {
        Ok((message, [])) => Ok(message),
        Ok(_) => Err(Error::Broken("a message goes on after its end")),
        Err(_) => Err(Error::Broken("a message makes no sense")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    enum Example {
        Nothing,
        Text(String),
        Parts { numbers: Vec<u64>, names: BTreeMap<String, Option<f32>>, is_last: bool },
    }

    fn examples() -> [Example; 3] {
        let names = [("a".to_owned(), None), ("ü".to_owned(), Some(1.5))].into();
        [
            Example::Nothing,
            Example::Text("Grüße".into()),
            Example::Parts { numbers: vec![0, 300, u64::MAX], names, is_last: true },
        ]
    }

    #[test]
    fn messages_come_back_the_same() {
        for example in examples() {
            assert_eq!(decode::<Example>(&encode(&example).unwrap()).unwrap(), example);
        }
    }

    #[test]
    fn messages_are_whole_and_nothing_else() {
        for example in examples() {
            let mut bytes = encode(&example).unwrap();
            for end in 0..bytes.len() {
                assert!(decode::<Example>(&bytes[..end]).is_err(), "{example:?} until {end}");
            }
            bytes.push(0);
            assert!(decode::<Example>(&bytes).is_err());
        }
    }

    #[test]
    fn lengths_that_are_not_true_take_no_memory() {
        // 2^63 numbers, of which there is one.
        let bytes = [2, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f, 1];
        assert!(decode::<Example>(&bytes).is_err());
    }

    #[test]
    fn any_bytes_can_be_read() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let examples = examples().map(|example| encode(&example).unwrap());
        for turn in 0..100_000 {
            let mut bytes = examples[turn % examples.len()].clone();
            for _ in 0..=next() % 4 {
                let at = next() as usize % bytes.len();
                match next() % 3 {
                    0 => bytes[at] = next() as u8,
                    1 => bytes.insert(at, next() as u8),
                    _ if bytes.len() > 1 => drop(bytes.remove(at)),
                    _ => {}
                }
            }
            // What can be read can be written and read again. Numbers that are
            // none are not equal to themselves, so bytes are compared.
            if let Ok(message) = decode::<Example>(&bytes) {
                let again = encode(&message).unwrap();
                assert_eq!(encode(&decode::<Example>(&again).unwrap()).unwrap(), again);
            }
        }
    }
}
