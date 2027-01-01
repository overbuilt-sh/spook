//! Which addresses a page may know. For all others it gets one that stands for it,
//! and that nobody has: <https://www.rfc-editor.org/rfc/rfc8828>

use crate::policies::Space;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{LazyLock, Mutex, PoisonError};

/// How many addresses may be hidden from one connection.
const MAX_HIDDEN: usize = 1000;

/// The random names of ports that are open in this browser.
static NAMES: LazyLock<Mutex<HashMap<String, SocketAddr>>> = LazyLock::new(Mutex::default);

/// A random name for one port, as long as this is there:
/// <https://datatracker.ietf.org/doc/html/draft-ietf-mmusic-mdns-ice-candidates>
pub struct Name(pub String);

impl Name {
    pub fn new(port: SocketAddr) -> Self {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("a system without random numbers has no encryption either");
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let parts = [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]];
        let name = format!("{}.local", parts.join("-"));
        NAMES.lock().unwrap_or_else(PoisonError::into_inner).insert(name.clone(), port);
        Self(name)
    }

    /// The port with this name. Pages say which port it is as well, and must not find
    /// out anything about others.
    pub fn find(name: &str, port: u16) -> Option<SocketAddr> {
        let names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        names.get(&name.to_ascii_lowercase()).copied().filter(|found| found.port() == port)
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        NAMES.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.0);
    }
}

/// The addresses that are hidden from one connection, at the place of their number.
#[derive(Default)]
pub struct Hidden(Vec<IpAddr>);

impl Hidden {
    /// What stands for an address. `None` if there are too many already.
    pub fn hide(&mut self, address: SocketAddr) -> Option<SocketAddr> {
        let ip = address.ip();
        let number = match self.0.iter().position(|known| *known == ip) {
            Some(number) => number,
            None if self.0.len() == MAX_HIDDEN => return None,
            None => {
                self.0.push(ip);
                self.0.len() - 1
            }
        };
        let number = u16::try_from(number).ok()? + 1;
        let [high, low] = number.to_be_bytes();
        let stand_in = match ip {
            IpAddr::V4(_) => Ipv4Addr::new(240, 0, high, low).into(),
            // These lead nowhere: <https://www.rfc-editor.org/rfc/rfc6666>
            IpAddr::V6(_) => Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, number).into(),
        };
        Some(SocketAddr::new(stand_in, address.port()))
    }

    /// The same for an address that somebody has, unless the page may know it.
    pub fn show(&mut self, address: SocketAddr, shows_all: bool) -> Option<SocketAddr> {
        if shows_all || Space::of(address.ip()) == Space::Public { Some(address) } else { self.hide(address) }
    }

    /// The address that is meant, and whether it was hidden.
    pub fn find(&self, address: SocketAddr) -> Option<(SocketAddr, bool)> {
        let number = match address.ip() {
            IpAddr::V4(ip) if ip.octets()[0] == 240 => {
                let [_, _, high, low] = ip.octets();
                u16::from_be_bytes([high, low])
            }
            IpAddr::V6(ip) if ip.segments()[..4] == [0x100, 0, 0, 0] => ip.segments()[7],
            _ => return Some((address, false)),
        };
        let ip = *self.0.get(usize::from(number).checked_sub(1)?)?;
        Some((SocketAddr::new(ip, address.port()), true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_addresses_are_found_again() {
        let mut hidden = Hidden::default();
        for text in ["192.168.0.7:5000", "[fe80::7]:5000", "10.0.0.1:1"] {
            let address: SocketAddr = text.parse().unwrap();
            let shown = hidden.show(address, false).unwrap();
            assert!(shown.ip() != address.ip() && shown.port() == address.port());
            assert_eq!(hidden.show(address, false), Some(shown));
            assert_eq!(hidden.find(shown), Some((address, true)));
            assert_eq!(hidden.show(address, true), Some(address));
        }
        let public = "203.0.113.5:9".parse().unwrap();
        assert_eq!((hidden.show(public, false), hidden.find(public)), (Some(public), Some((public, false))));
        assert_eq!(hidden.find("240.0.9.9:1".parse().unwrap()), None);
    }

    #[test]
    fn names_end_with_their_port() {
        let port = "192.168.0.7:5000".parse().unwrap();
        let name = Name::new(port);
        assert_eq!(Name::find(&name.0.to_uppercase(), 5000), Some(port));
        assert_eq!(Name::find(&name.0, 5001), None);
        let text = name.0.clone();
        drop(name);
        assert_eq!(Name::find(&text, 5000), None);
    }
}
