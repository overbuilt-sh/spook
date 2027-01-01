//! Messages to servers that tell how others see this computer:
//! <https://www.rfc-editor.org/rfc/rfc8489>

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub const COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const XOR_MAPPED_ADDRESS: u16 = 0x20;
const ERROR_CODE: u16 = 0x09;

pub type Transaction = [u8; 12];

/// The question for the own address.
pub fn question(transaction: &Transaction) -> Vec<u8> {
    let mut bytes = vec![0, 1, 0, 0];
    bytes.extend(COOKIE);
    bytes.extend(transaction);
    bytes
}

/// What a server says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Address(SocketAddr),
    Problem { code: u16, text: String },
}

/// Reads the answer to a question, and says to which one.
pub fn answer(bytes: &[u8]) -> Option<(Transaction, Answer)> {
    let (head, rest) = bytes.split_first_chunk::<20>()?;
    if head[4..8] != COOKIE || usize::from(u16::from_be_bytes([head[2], head[3]])) != rest.len() {
        return None;
    }
    let transaction: Transaction = head[8..].try_into().ok()?;
    let found = match [head[0], head[1]] {
        [1, 1] => Answer::Address(address(attribute(rest, XOR_MAPPED_ADDRESS)?, &transaction)?),
        [1, 0x11] => {
            let (code, text) = problem(rest)?;
            Answer::Problem { code, text }
        }
        _ => return None,
    };
    Some((transaction, found))
}

/// What a server says that went wrong.
pub fn problem(attributes: &[u8]) -> Option<(u16, String)> {
    let (&[_, _, class, number], text) = attribute(attributes, ERROR_CODE)?.split_first_chunk::<4>()?;
    let code = u16::from(class & 7) * 100 + u16::from(number);
    Some((code, String::from_utf8_lossy(text).chars().take(128).collect()))
}

/// The value of the first attribute of a kind. Each is filled up to four bytes.
pub fn attribute(mut rest: &[u8], wanted: u16) -> Option<&[u8]> {
    loop {
        let (&[a, b, c, d], after) = rest.split_first_chunk::<4>()?;
        let length = usize::from(u16::from_be_bytes([c, d]));
        let value = after.get(..length)?;
        if u16::from_be_bytes([a, b]) == wanted {
            return Some(value);
        }
        rest = after.get(length.next_multiple_of(4)..)?;
    }
}

/// An address that is mixed with the head, so that routers do not change it.
pub fn address(value: &[u8], transaction: &Transaction) -> Option<SocketAddr> {
    let (&[_, family, high, low], ip) = value.split_first_chunk::<4>()?;
    let port = u16::from_be_bytes([high ^ COOKIE[0], low ^ COOKIE[1]]);
    let mut key = COOKIE.iter().chain(transaction);
    let mut mix = |byte: &u8| byte ^ key.next().copied().unwrap_or_default();
    let ip: IpAddr = match family {
        1 => Ipv4Addr::from(<[u8; 4]>::try_from(ip).ok()?.each_ref().map(&mut mix)).into(),
        2 => Ipv6Addr::from(<[u8; 16]>::try_from(ip).ok()?.each_ref().map(&mut mix)).into(),
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// The other way around.
pub fn put_address(address: SocketAddr, transaction: &Transaction) -> Vec<u8> {
    let [high, low] = address.port().to_be_bytes();
    let (family, ip) = match address.ip() {
        IpAddr::V4(ip) => (1, ip.octets().to_vec()),
        IpAddr::V6(ip) => (2, ip.octets().to_vec()),
    };
    let mut value = vec![0, family, high ^ COOKIE[0], low ^ COOKIE[1]];
    value.extend(ip.iter().zip(COOKIE.iter().chain(transaction)).map(|(byte, key)| byte ^ key));
    value
}

/// An answer as servers give it.
#[cfg(test)]
pub fn reply(transaction: &Transaction, address: SocketAddr) -> Vec<u8> {
    let IpAddr::V4(ip) = address.ip() else { panic!("only the older protocol") };
    let port = address.port().to_be_bytes();
    let mut bytes = vec![1, 1, 0, 12];
    bytes.extend(COOKIE);
    bytes.extend(transaction);
    bytes.extend([0, 0x20, 0, 8, 0, 1, port[0] ^ COOKIE[0], port[1] ^ COOKIE[1]]);
    bytes.extend(ip.octets().iter().zip(COOKIE).map(|(byte, key)| byte ^ key));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From <https://www.rfc-editor.org/rfc/rfc5769#section-2.2>, without what proves it.
    const NUMBER: Transaction = [0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae];

    fn message(kind: [u8; 2], attributes: &[u8]) -> Vec<u8> {
        let mut bytes = vec![kind[0], kind[1], 0, u8::try_from(attributes.len()).unwrap()];
        bytes.extend(COOKIE);
        bytes.extend(NUMBER);
        bytes.extend(attributes);
        bytes
    }

    #[test]
    fn addresses_are_read() {
        let software =
            [0x80, 0x22, 0, 0x0b, b't', b'e', b's', b't', b' ', b'v', b'e', b'c', b't', b'o', b'r', b' '];
        let old = [0, 0x20, 0, 8, 0, 1, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43];
        let read = answer(&message([1, 1], &[&software[..], &old].concat()));
        assert_eq!(read, Some((NUMBER, Answer::Address("192.0.2.1:32853".parse().unwrap()))));
        let new = [
            0, 0x20, 0, 0x14, 0, 2, 0xa1, 0x47, 0x01, 0x13, 0xa9, 0xfa, 0xa5, 0xd3, 0xf1, 0x79, 0xbc, 0x25,
            0xf4, 0xb5, 0xbe, 0xd2, 0xb9, 0xd9,
        ];
        let address = "[2001:db8:1234:5678:11:2233:4455:6677]:32853".parse().unwrap();
        assert_eq!(answer(&message([1, 1], &new)), Some((NUMBER, Answer::Address(address))));
        let own = "198.51.100.7:443".parse().unwrap();
        assert_eq!(answer(&reply(&NUMBER, own)), Some((NUMBER, Answer::Address(own))));
    }

    #[test]
    fn problems_are_read() {
        let read = answer(&message([1, 0x11], &[0, 9, 0, 6, 0, 0, 4, 1, b'n', b'o', 0, 0]));
        assert_eq!(read, Some((NUMBER, Answer::Problem { code: 401, text: "no".to_owned() })));
    }

    #[test]
    fn broken_answers_are_nothing() {
        let whole = reply(&NUMBER, "192.0.2.1:9".parse().unwrap());
        assert!((0..whole.len()).all(|length| answer(&whole[..length]).is_none()));
        assert_eq!(answer(&message([1, 1], &[0, 0x20, 0xff, 0xff, 0, 1])), None);
        assert_eq!(answer(&message([1, 1], &[0, 0x20, 0, 4, 0, 1, 0, 0])), None);
        assert_eq!(answer(&question(&NUMBER)), None);
    }
}
