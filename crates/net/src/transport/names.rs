//! Finding the addresses of servers.

use super::connect::is_here;
use super::pool::Key;
use crate::Error;
use spook_policy::Space;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long addresses are remembered. The system knows how long they are
/// valid, but does not tell.
pub const LIFETIME: Duration = Duration::from_secs(60);
const MAX_NAMES: usize = 1000;

const ELSEWHERE: Error =
    Error::Blocked(std::borrow::Cow::Borrowed("a page from the internet may not reach into this network"));

/// By who asks, as others could notice that a name is known already.
type Known = HashMap<(Option<String>, String), (Instant, Vec<IpAddr>)>;

#[derive(Default)]
pub struct Names(Mutex<Known>);

impl Names {
    /// Finds out in which part of the network a server is, which has to be
    /// within reach. If it is in several, the outermost one counts.
    pub async fn locate(&self, key: &mut Key, reach: Space) -> Result<(), Error> {
        // Old addresses will do, as only connections to that part are used.
        let found = self.look_up(key, Duration::MAX).await?;
        let space = found.iter().map(|ip| Space::of(*ip)).min();
        key.space = space.filter(|space| *space <= reach).ok_or(ELSEWHERE)?;
        Ok(())
    }

    /// The addresses of a server in its part of the network, in the order in
    /// which to try them.
    pub async fn find(&self, key: &Key) -> Result<Vec<SocketAddr>, Error> {
        let mut found = self.look_up(key, LIFETIME).await?;
        found.retain(|ip| Space::of(*ip) == key.space);
        if found.is_empty() {
            return Err(ELSEWHERE);
        }
        Ok(found.into_iter().map(|ip| SocketAddr::new(ip, key.port)).collect())
    }

    /// All addresses of a server, as they were at most this long ago.
    pub async fn look_up(&self, key: &Key, age: Duration) -> Result<Vec<IpAddr>, Error> {
        if is_here(&key.host) {
            return Ok(vec![Ipv4Addr::LOCALHOST.into()]);
        }
        if let Ok(address) = key.host.parse::<IpAddr>() {
            return Ok(vec![address]);
        }
        let name = (key.group.partition.clone(), key.host.clone());
        if let Some((time, found)) = self.lock().get(&name)
            && time.elapsed() < age
        {
            return Ok(found.clone());
        }
        let unknown = |_| Error::Network(format!("there is no server with the name {}", key.host));
        let found = tokio::net::lookup_host((key.host.as_str(), key.port)).await.map_err(unknown)?;
        let found = in_turns(found.map(|address| address.ip()));
        let mut known = self.lock();
        if known.len() >= MAX_NAMES {
            known.retain(|_, (time, _)| time.elapsed() < LIFETIME);
        }
        if known.len() < MAX_NAMES {
            known.insert(name, (Instant::now(), found.clone()));
        }
        Ok(found)
    }

    /// Notes which address worked, to try it first the next time.
    pub fn prefer(&self, key: &Key, address: IpAddr) {
        if let Some((_, found)) = self.lock().get_mut(&(key.group.partition.clone(), key.host.clone()))
            && let Some(at) = found.iter().position(|known| *known == address)
        {
            found[..=at].rotate_right(1);
        }
    }

    /// Forgets addresses that do not work.
    pub fn forget(&self, key: &Key) {
        self.lock().remove(&(key.group.partition.clone(), key.host.clone()));
    }

    /// Forgets all of them, as another network may have others.
    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Puts addresses of both versions of the protocol in turns, beginning with
/// that of the first one:
/// <https://www.rfc-editor.org/rfc/rfc8305#section-4>
fn in_turns(addresses: impl Iterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut all: Vec<IpAddr> = Vec::new();
    addresses.for_each(|address| {
        if !all.contains(&address) {
            all.push(address);
        }
    });
    let is_first_kind = all.first().is_some_and(IpAddr::is_ipv6);
    let (first, second): (Vec<IpAddr>, Vec<IpAddr>) =
        all.iter().copied().partition(|a| a.is_ipv6() == is_first_kind);
    let mut mixed = Vec::with_capacity(all.len());
    let (mut first, mut second) = (first.into_iter(), second.into_iter());
    while mixed.len() < all.len() {
        mixed.extend(first.next());
        mixed.extend(second.next());
    }
    mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_versions_take_turns() {
        let all = ["::1", "::2", "::2", "::3", "1.1.1.1", "2.2.2.2"].map(|a| a.parse().unwrap());
        let mixed: Vec<String> = in_turns(all.into_iter()).iter().map(ToString::to_string).collect();
        assert_eq!(mixed, ["::1", "1.1.1.1", "::2", "2.2.2.2", "::3"]);
        assert!(in_turns(std::iter::empty()).is_empty());
    }
}
