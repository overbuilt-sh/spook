//! Pages that are loaded before the user goes there.

use crate::network::Network;
use spook_net::{Event, Loading, Request};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// How many of them a page can have. The oldest make room.
const MAX: usize = 10;
/// <https://html.spec.whatwg.org/multipage/speculative-loading.html#prefetch-record-expiry-time>
const LIFETIME: Duration = Duration::from_secs(5 * 60);

/// Those of one page. Dropping them stops what is still on its way.
#[derive(Default)]
pub struct Prefetched(Vec<(Request, Instant, Arriving)>);

/// A document from its start, however much of it there is so far.
pub struct Arriving {
    pub events: Receiver<Event>,
    /// Dropping this stops it.
    pub loading: Loading,
}

impl Arriving {
    pub fn start(request: &Request, network: &Network) -> Self {
        let (sender, events) = channel();
        let loading = network.stream(request.clone(), move |event| _ = sender.send(event));
        Self { events, loading }
    }
}

impl Prefetched {
    pub fn add(&mut self, request: Request, network: &Network) {
        self.0.retain(|(_, start, _)| start.elapsed() < LIFETIME);
        if self.0.iter().any(|(other, ..)| is_same(other, &request)) {
            return;
        }
        if self.0.len() == MAX {
            self.0.remove(0);
        }
        let arriving = Arriving::start(&request, network);
        self.0.push((request, Instant::now(), arriving));
    }

    /// What there is for going somewhere, which can be used once.
    pub fn take(&mut self, request: &Request) -> Option<Arriving> {
        self.0.retain(|(_, start, _)| start.elapsed() < LIFETIME);
        let index = self.0.iter().position(|(other, ..)| is_same(other, request))?;
        Some(self.0.remove(index).2)
    }
}

fn is_same(a: &Request, b: &Request) -> bool {
    let without_fragment = |request: &Request| {
        let mut url = request.url.clone();
        url.set_fragment(None);
        url
    };
    a.method == b.method
        && b.body.is_none()
        && a.cache == b.cache
        && a.referrer_policy == b.referrer_policy
        && a.client == b.client
        && without_fragment(a) == without_fragment(b)
}
