//! Notices when this device slept or is in another network. Connections from
//! before mostly lead nowhere then, but nobody says so, and whoever uses one
//! would wait for an answer that never comes.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime};

/// How often to find out the address, at most.
const PAUSE: Duration = Duration::from_secs(1);
/// How far the clocks may be apart for other reasons, as when one is set.
const APART: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Surroundings {
    /// One clock that stops while the device sleeps, and one that does not.
    clocks: Option<(Instant, SystemTime)>,
    asked: Option<Instant>,
    /// The address of this device in its network.
    address: Option<IpAddr>,
}

impl Surroundings {
    /// Whether anything happened since the last time.
    pub fn have_changed(&mut self) -> bool {
        self.note(Instant::now(), SystemTime::now(), own_address)
    }

    fn note(&mut self, now: Instant, time: SystemTime, find: impl FnOnce() -> Option<IpAddr>) -> bool {
        let slept = self.clocks.replace((now, time)).is_some_and(|(before, then)| {
            let awake = now.saturating_duration_since(before);
            time.duration_since(then).is_ok_and(|all| all > awake + APART)
        });
        let is_time = self.asked.is_none_or(|asked| now.saturating_duration_since(asked) >= PAUSE);
        if !slept && !is_time {
            return false;
        }
        self.asked = Some(now);
        // Without a network there is nothing better either.
        let Some(address) = find() else { return slept };
        let moved = self.address.replace(address).is_some_and(|before| before != address);
        slept || moved
    }
}

/// The address that packets to the internet come from.
fn own_address() -> Option<IpAddr> {
    own_addresses().into_iter().flatten().next()
}

/// The addresses that packets to the internet come from, for both versions of the
/// protocol. This sends none, and nobody has the addresses in here.
pub fn own_addresses() -> [Option<IpAddr>; 2] {
    let from = |own: IpAddr, other: IpAddr| {
        let socket = UdpSocket::bind(SocketAddr::new(own, 0)).ok()?;
        socket.connect(SocketAddr::new(other, 443)).ok()?;
        Some(socket.local_addr().ok()?.ip())
    };
    [
        from(Ipv4Addr::UNSPECIFIED.into(), Ipv4Addr::new(192, 0, 2, 1).into()),
        from(Ipv6Addr::UNSPECIFIED.into(), Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_and_other_networks_are_noticed() {
        let mut own = Surroundings::default();
        let (start, time) = (Instant::now(), SystemTime::now());
        let [home, office] = [1, 2].map(|last| Some(IpAddr::from([10, 0, 0, last])));
        // By how many seconds each clock went on, and the address.
        let mut after = |awake: u64, all: u64, address| {
            own.note(start + Duration::from_secs(awake), time + Duration::from_secs(all), || address)
        };
        assert!(!after(0, 0, home));
        assert!(!after(100, 101, home));
        assert!(after(200, 201, office));
        assert!(!after(300, 301, None));
        assert!(!after(400, 401, office));
        // This was an hour of sleep.
        assert!(after(400, 4001, office));
        assert!(!after(500, 4101, office));
        // A clock that is set back means nothing.
        assert!(!after(600, 20, office));
    }

    #[test]
    fn the_address_is_not_asked_for_with_every_request() {
        let (mut own, mut count) = (Surroundings::default(), 0);
        let (start, time) = (Instant::now(), SystemTime::now());
        for step in 0..100 {
            let passed = Duration::from_millis(step * 20);
            own.note(start + passed, time + passed, || {
                count += 1;
                None
            });
        }
        assert_eq!(count, 2);
    }
}
