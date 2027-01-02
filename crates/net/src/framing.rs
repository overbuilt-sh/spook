//! Whether documents may be inside of others.

use crate::message::Response;
use crate::policies::Policies;
use url::Origin;

/// Whether whoever sent a document is fine with those around it, from the inside:
/// <https://html.spec.whatwg.org/multipage/document-lifecycle.html#the-x-frame-options-header>
pub fn allows_around(response: &Response, policies: &Policies, around: &[Origin]) -> bool {
    if let Some(is_allowed) = policies.allows_ancestors(&response.url, around) {
        return is_allowed;
    }
    let headers = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("x-frame-options"));
    let mut options: Vec<String> = headers
        .flat_map(|(_, value)| value.split(','))
        .map(|option| option.trim().to_ascii_lowercase())
        .collect();
    options.sort();
    options.dedup();
    let origin = response.url.origin();
    match options.as_slice() {
        [one] if one == "deny" => false,
        [one] if one == "sameorigin" => around.iter().all(|around| *around == origin),
        [_] | [] => true,
        // Who contradicts themselves means at least one of them.
        many => !many.iter().any(|option| matches!(option.as_str(), "deny" | "allowall" | "sameorigin")),
    }
}
