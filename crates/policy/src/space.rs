//! From where in the network something comes. Anyone can put a page on the
//! internet, but not everyone can reach what is behind a router or on this
//! machine, and what is there often trusts whoever can.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};

/// <https://wicg.github.io/local-network-access/#ip-address-space>
///
/// Those further down may use those above, but not the other way around.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Space {
    /// The internet.
    Public,
    /// The network that this machine is in.
    Local,
    /// This machine, which files and what the browser itself shows are from.
    #[default]
    Loopback,
}

impl Space {
    pub const ALL: [Self; 3] = [Self::Public, Self::Local, Self::Loopback];

    pub fn of(address: IpAddr) -> Self {
        match address.to_canonical() {
            IpAddr::V4(v4) => match v4.octets() {
                // All of the first block mean this machine if anything.
                [0 | 127, ..] => Self::Loopback,
                // The second one is what providers have behind their routers.
                [10, ..] | [100, 64..=127, ..] | [172, 16..=31, ..] | [192, 168, ..] | [169, 254, ..] => {
                    Self::Local
                }
                _ => Self::Public,
            },
            IpAddr::V6(v6) if v6.is_loopback() || v6.is_unspecified() => Self::Loopback,
            IpAddr::V6(v6) => {
                let within = |high: u16, low: u16| {
                    let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
                    Self::of(Ipv4Addr::new(a, b, c, d).into())
                };
                match v6.segments() {
                    [0xfc00..=0xfdff | 0xfe80..=0xfeff, ..] => Self::Local,
                    // Networks can have addresses of their own for this.
                    [0x64, 0xff9b, 1, ..] => Self::Local,
                    // These lead to an older address, which can be near:
                    // <https://www.rfc-editor.org/rfc/rfc6052>,
                    // <https://www.rfc-editor.org/rfc/rfc3056> and
                    // <https://www.rfc-editor.org/rfc/rfc4291#section-2.5.5.1>
                    [0x64, 0xff9b, 0, 0, 0, 0, high, low]
                    | [0x2002, high, low, ..]
                    | [0, 0, 0, 0, 0, 0, high, low] => within(high, low),
                    _ => Self::Public,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_somewhere() {
        for (space, addresses) in [
            (Space::Public, ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:8.8.8.8"]),
            (Space::Local, ["10.1.2.3", "192.168.1.1", "169.254.169.254", "fd00::1", "::ffff:172.16.0.1"]),
            (Space::Loopback, ["127.0.0.1", "127.8.9.1", "0.0.0.0", "::1", "::ffff:127.0.0.1"]),
        ] {
            for address in addresses {
                assert_eq!(Space::of(address.parse().unwrap()), space, "{address}");
            }
        }
        for (space, address) in [
            (Space::Public, "64:ff9b::8.8.8.8"),
            (Space::Local, "64:ff9b::192.168.1.1"),
            (Space::Loopback, "64:ff9b::127.0.0.1"),
            (Space::Local, "64:ff9b:1::1"),
            (Space::Local, "2002:c0a8:101::1"),
            (Space::Public, "2002:808:808::1"),
            (Space::Loopback, "::127.0.0.1"),
        ] {
            assert_eq!(Space::of(address.parse().unwrap()), space, "{address}");
        }
        assert!(Space::Public < Space::Local && Space::Local < Space::Loopback);
    }
}
