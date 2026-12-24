//! How a document was loaded, for the document itself:
//! <https://w3c.github.io/navigation-timing/>

use crate::cors::lets_see_times;
use crate::message::{Load, Request, Response, Revisit};
use spook_policy::ReferrerPolicy;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Navigated {
    /// Began when someone wanted to go there.
    pub load: Load,
    pub revisit: Revisit,
    /// How many redirects led here, unless the page may not know of them.
    pub redirects: usize,
    /// Whether everything on the way here was of the same origin.
    pub is_direct: bool,
    /// Whether it was on its way before anyone went there.
    pub was_ahead: bool,
    /// When all of it was there, and how many bytes that was.
    pub end: Arc<OnceLock<(Instant, usize)>>,
}

impl Navigated {
    pub fn new(request: &Request, started: Instant, response: &Response) -> Self {
        let mut load = Load { started, ..Load::start(request) }.answered(response);
        (load.started, load.initiator) = (started, "navigation");
        load.url.clone_from(&response.url);
        let own = response.url.origin();
        let name = own.ascii_serialization();
        let is_direct = response.before.iter().all(|(url, _)| url.origin() == own);
        // Everyone on the way has to agree, and who says nothing of itself has no
        // origin that they could agree to.
        let is_known = request.referrer_policy != ReferrerPolicy::NoReferrer;
        let mut before = response.before.iter();
        let is_shown = is_direct || (is_known && before.all(|(_, headers)| lets_see_times(&name, headers)));
        if let Some(loaded) = &mut load.response {
            // It is the document's own.
            loaded.times.is_open = true;
            loaded.times.redirected = loaded.times.redirected.filter(|_| is_shown);
        }
        let redirects = if is_shown { response.before.len() } else { 0 };
        Self { load, revisit: request.revisit, redirects, is_direct, was_ahead: false, end: Arc::default() }
    }

    /// Everything is there.
    pub fn ended(&self, size: usize) {
        _ = self.end.set((Instant::now(), size));
    }
}
