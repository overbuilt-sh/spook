//! What pages allow themselves and others.
//!
//! A document or worker has one [`Policies`], made from the response it came
//! from. The network asks it before every request and after every response, and
//! the bindings before they run code that is in the markup.
//!
//! References: <https://w3c.github.io/webappsec-csp/>,
//! <https://w3c.github.io/webappsec-referrer-policy/>,
//! <https://html.spec.whatwg.org/multipage/browsers.html#policy-containers>

pub mod base64;
mod container;
pub mod csp;
mod destination;
pub mod fields;
pub mod integrity;
pub mod isolation;
mod permissions;
mod referrer;
mod report;
mod sandbox;
mod space;
mod wire;

pub use container::{Frame, Policies};
pub use csp::{Cause, Inline, Load, Violation, reported};
pub use destination::Destination;
pub use permissions::Feature;
pub use referrer::ReferrerPolicy;
pub use report::{Entry, Report};
pub use sandbox::Sandbox;
pub use space::Space;

use url::{Host, Url};

/// An address as reports have it.
pub fn without_secrets(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.into()
}

/// Whether an address is on this machine.
pub fn is_local(url: &Url) -> bool {
    let is_name = |host: &str| host == "localhost" || host.ends_with(".localhost");
    match url.host() {
        Some(Host::Domain(host)) => is_name(host.strip_suffix('.').unwrap_or(host)),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// Whether nobody on the way can read or change what an address leads to:
/// <https://w3c.github.io/webappsec-secure-contexts/#potentially-trustworthy-url>
pub fn is_trustworthy(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss" | "file" | "data" | "about" | "blob") || is_local(url)
}
