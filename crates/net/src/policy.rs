//! Holds requests and answers to the policies of those who ask:
//! <https://fetch.spec.whatwg.org/#main-fetch>

use crate::{Error, Mode, Request, Response, ResponseKind, registrable};
use spook_policy::isolation::{Embedder, Resource};
use spook_policy::{Destination, Load, Policies, ReferrerPolicy, Space, integrity, is_trustworthy};
use std::sync::Arc;
use url::{Host, Origin, Url};

fn load<'a>(request: &'a Request, first_url: &'a Url, was_redirected: bool) -> Load<'a> {
    Load {
        url: &request.url,
        first_url,
        was_redirected,
        destination: request.destination,
        nonce: &request.nonce,
        integrity: &request.integrity,
        is_from_parser: request.is_from_parser,
        is_prefetch: request.is_prefetch(),
        cause: Some(&request.cause),
    }
}

impl Request {
    /// Whether nothing is waiting for this yet.
    fn is_early(&self) -> bool {
        self.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("sec-purpose"))
    }

    /// What it says about the kinds that are wanted if nobody else does, by
    /// <https://fetch.spec.whatwg.org/#concept-fetch>
    pub fn usual_accept(&self) -> &'static str {
        match self.destination {
            // What is loaded for later may be a page.
            _ if self.mode == Mode::Navigate || self.is_prefetch() => {
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
            }
            // As all other browsers do, this names WebP, which servers only send
            // then instead of files that are larger.
            Destination::Image => "image/webp,image/png,image/svg+xml,image/*;q=0.8,*/*;q=0.5",
            Destination::Json => "application/json,*/*;q=0.5",
            Destination::SpeculationRules => "application/speculationrules+json,*/*;q=0.5",
            Destination::Style => "text/css,*/*;q=0.1",
            Destination::Text => "text/plain,*/*;q=0.5",
            _ => "*/*",
        }
    }

    /// Whether this is only to be in the cache later:
    /// <https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch>
    pub fn is_prefetch(&self) -> bool {
        self.mode != Mode::Navigate && self.is_early()
    }

    /// Whether the policies would allow this, without telling anyone.
    pub fn is_allowed(&self) -> bool {
        self.policies.as_ref().is_none_or(|policies| policies.would_allow_load(&load(self, &self.url, false)))
    }

    /// Tells the policies of this if they do not allow it, as something else
    /// already asks for the same on behalf of whoever wants it.
    pub fn tell_shared(&self, policies: &Policies) {
        if !policies.has_csp() {
            return;
        }
        policies.report_load(&load(self, &self.url, false));
        let mut request = self.clone();
        policies.upgrade(&mut request.url, self.destination, self.is_from_set);
        policies.allows_load(&load(&request, &self.url, false));
    }
}

/// Ports of old services that a page could confuse with its requests:
/// <https://fetch.spec.whatwg.org/#port-blocking>
#[rustfmt::skip]
pub const BAD_PORTS: [u16; 83] = [
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109,
    110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530,
    531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190,
    5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

fn has_bad_port(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "ws" | "wss")
        && url.port().is_some_and(|port| BAD_PORTS.contains(&port))
}

/// Decides whether to send a request, which may also have to go to a safer
/// address. This is asked again after every redirect.
pub fn prepare(request: &mut Request, first_url: &Url, was_redirected: bool) -> Result<(), Error> {
    if has_bad_port(&request.url) {
        return Err(Error::Blocked("this port is for something else than the web".into()));
    }
    let is_navigation = request.mode == Mode::Navigate;
    let destination = request.destination;
    // Documents inside of others are up to those.
    let judge = if is_navigation { &request.around } else { &request.policies };
    if let Some(policies) = judge.clone() {
        policies.report_load(&load(request, first_url, was_redirected));
        policies.upgrade(&mut request.url, destination, request.is_from_set);
        if !policies.allows_load(&load(request, first_url, was_redirected)) {
            return Err(Error::Blocked("the page does not allow itself to load this".into()));
        }
        if destination != Destination::Report && policies.is_mixed(&request.url) {
            return Err(Error::Blocked("an encrypted page may not load this without encryption".into()));
        }
    }
    let Some(policies) = &request.policies else { return Ok(()) };
    let with_cors = matches!(request.mode, Mode::Cors | Mode::SameOrigin);
    if !integrity::is_certain(&request.url, &request.integrity, with_cors)
        && !policies.allows_unchecked(first_url, destination)
    {
        return Err(Error::Blocked("the page only loads this with a hash".into()));
    }
    if is_navigation && (request.is_form || policies.upgrades_pages(&request.url)) {
        policies.upgrade(&mut request.url, destination, false);
    }
    if request.is_form && !policies.allows_form(first_url, &request.url, was_redirected) {
        return Err(Error::Blocked("the page does not allow itself to send forms there".into()));
    }
    Ok(())
}

/// Whether the page may use what a service worker has from somewhere else, as it
/// could not ask there itself:
/// <https://fetch.spec.whatwg.org/#ref-for-should-response-to-request-be-blocked-by-content-security-policy>
pub fn check_made(request: &Request, first_url: &Url, response: &Response) -> Result<(), Error> {
    // Documents have the address that was asked for.
    let is_elsewhere = request.mode != Mode::Navigate && response.url != request.url;
    let Some(policies) = request.policies.as_ref().filter(|_| is_elsewhere) else { return Ok(()) };
    let load = Load { url: &response.url, ..load(request, first_url, true) };
    policies.report_load(&load);
    if !policies.allows_load(&load) {
        return Err(Error::Blocked(
            "the page does not allow itself to load what the service worker answered".into(),
        ));
    }
    if policies.is_mixed(&response.url) {
        return Err(Error::Blocked("an encrypted page may not use what came without encryption".into()));
    }
    Ok(())
}

/// How far into the network a request may reach. The user may go anywhere, and
/// links too, but what is inside of a page or loaded by it stays where the page
/// is from, or further out.
/// <https://wicg.github.io/local-network-access/#integration-with-fetch>
pub fn reach(request: &Request) -> Space {
    // The user did not go anywhere yet if a page only prepares for that.
    let is_led = request.mode == Mode::Navigate && !request.is_early();
    let judge = if is_led { &request.around } else { &request.policies };
    judge.as_ref().map_or(Space::Loopback, |policies| policies.space())
}

/// What a request tells about where it comes from. Later requests of the same
/// series know no more than that.
pub fn set_referrer(request: &mut Request) {
    let own = request.policies.as_ref().map(|policies| policies.referrer()).unwrap_or_default();
    request.referrer_policy = request.referrer_policy.or(own);
    let is_nameless = request.policies.as_ref().is_some_and(|policies| policies.is_nameless());
    if is_nameless && request.referrer == request.client {
        request.referrer = None;
    }
    request.referrer =
        request.referrer.take().and_then(|from| request.referrer_policy.referrer(&from, &request.url));
}

/// Takes over the policy of an answer that leads somewhere else.
pub fn follow_policy(request: &mut Request, response: &Response) {
    let headers = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"));
    let values: Vec<&str> = headers.map(|(_, value)| value.as_str()).collect();
    if let Some(policy) = ReferrerPolicy::from_header(&values.join(",")) {
        request.referrer_policy = policy;
    }
}

/// Whether a page does without what it cannot get openly:
/// <https://fetch.spec.whatwg.org/#cross-origin-embedder-policy-allows-credentials>
pub fn hides_credentials(request: &Request) -> bool {
    request.mode == Mode::NoCors
        && request.policies.as_ref().is_some_and(|policies| policies.embedder() == Embedder::Credentialless)
}

/// Whether the page may use an answer that it cannot read:
/// <https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check>
pub fn check_resource(
    request: &Request,
    first_url: &Url,
    response: &Response,
    is_foreign: bool,
    has_credentials: bool,
) -> Result<(), Error> {
    let is_document = request.mode == Mode::Navigate;
    let judge = match request.mode {
        Mode::Navigate => &request.around,
        Mode::NoCors if is_foreign => &request.policies,
        _ => return Ok(()),
    };
    let default = Arc::default();
    let judge = match judge {
        Some(judge) => judge,
        None if is_document => return Ok(()),
        None => &default,
    };
    let (own, origin) = match (&request.client, is_document) {
        (Some(client), false) => (client.origin(), response.url.origin()),
        (None, false) => return Ok(()),
        (_, true) => (judge.origin(), response.url.origin()),
    };
    let headers = response.headers.iter().filter(|(name, _)| name == "cross-origin-resource-policy");
    let says: Vec<&str> = headers.map(|(_, value)| value.as_str()).collect();
    let says = (!says.is_empty()).then(|| says.join(", "));
    let resource = Resource {
        url: first_url,
        says: says.as_deref(),
        destination: request.destination,
        is_document,
        has_credentials,
        is_same_origin: own == origin,
        is_same_site: are_neighbors(&own, &origin),
    };
    if judge.allows_resource(&resource) {
        Ok(())
    } else {
        Err(Error::Blocked("the server does not allow this page to use this".into()))
    }
}

/// The same for an answer that was stored without the page being able to read
/// it, as other policies may count now:
/// <https://w3c.github.io/ServiceWorker/#cache-matchall>
pub fn may_use(
    policies: &Policies,
    own: &Origin,
    url: &Url,
    headers: &[(String, String)],
    is_anonymous: bool,
) -> bool {
    let says: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name == "cross-origin-resource-policy")
        .map(|(_, value)| value.as_str())
        .collect();
    let says = (!says.is_empty()).then(|| says.join(", "));
    policies.allows_resource(&Resource {
        url,
        says: says.as_deref(),
        destination: Destination::Empty,
        is_document: false,
        has_credentials: !is_anonymous,
        is_same_origin: *own == url.origin(),
        is_same_site: are_neighbors(own, &url.origin()),
    })
}

/// Whether two origins are of one site, and the second one does not think that
/// it is safe from others who could change the first.
fn are_neighbors(own: &Origin, other: &Origin) -> bool {
    let host = |origin: &Origin| match origin {
        Origin::Tuple(_, Host::Domain(name), _) => Some(registrable(name).to_owned()),
        Origin::Tuple(_, address, _) => Some(address.to_string()),
        Origin::Opaque(_) => None,
    };
    let is_safe = |origin: &Origin| matches!(origin, Origin::Tuple(scheme, ..) if scheme == "https");
    host(own).is_some_and(|own| Some(own) == host(other)) && (is_safe(own) || !is_safe(other))
}

/// Whether a request that is no CORS one may tell its origin:
/// <https://fetch.spec.whatwg.org/#append-a-request-origin-header>
pub fn tells_origin(request: &Request, origin: &str) -> bool {
    match request.referrer_policy {
        ReferrerPolicy::NoReferrer => false,
        ReferrerPolicy::SameOrigin => request.url.origin().ascii_serialization() == origin,
        ReferrerPolicy::Unset
        | ReferrerPolicy::NoReferrerWhenDowngrade
        | ReferrerPolicy::StrictOrigin
        | ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            !origin.starts_with("https:") || is_trustworthy(&request.url)
        }
        _ => true,
    }
}

/// Whether only one certain answer will do.
pub fn expects_content(request: &Request) -> bool {
    !integrity::parse(&request.integrity).is_empty()
}

/// Whether an answer has the content that was asked for.
pub fn check(request: &Request, response: &Response) -> Result<(), Error> {
    if !expects_content(request) {
        return Ok(());
    }
    // Whether it fits would tell something about what is hidden.
    if matches!(response.kind, ResponseKind::Opaque | ResponseKind::OpaqueRedirect) {
        return Err(Error::Blocked("what another origin does not share cannot be checked".into()));
    }
    if integrity::fits(&request.integrity, &response.body) {
        Ok(())
    } else {
        Err(Error::Blocked("the content is not what the page expects".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Event};
    use spook_policy::Policies;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    /// Answers requests with what they said about where they came from. Those
    /// for `/to/<host>` lead to that host.
    fn serve() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let lines: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
                let path = lines[0].split(' ').nth(1).unwrap();
                let referrer = lines
                    .iter()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("referer: ").map(str::to_owned));
                let referrer = referrer.unwrap_or_default();
                let (status, location) = match path.strip_prefix("/to/") {
                    Some(host) => ("302 Found", format!("Location: http://{host}:{port}/\r\n")),
                    None => ("200 OK", String::new()),
                };
                let length = referrer.len();
                let head = format!(
                    "HTTP/1.1 {status}\r\n{location}Content-Length: {length}\r\nConnection: close\r\n"
                );
                write!(stream, "{head}\r\n{referrer}").unwrap();
            }
        });
        port
    }

    #[test]
    fn requests_are_held_to_the_policies_of_the_page() {
        let port = serve();
        let page = Url::parse(&format!("http://localhost:{port}/page?q#f")).unwrap();
        let get = |path: &str, headers: &[(&str, &str)], change: fn(&mut Request)| {
            let headers: Vec<_> = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
            let policies = Arc::new(Policies::from_response(&page, 200, &headers));
            let mut request = Request::get(page.join(path).unwrap(), page.clone());
            request.policies = Some(policies);
            change(&mut request);
            Client::default().fetch(&request).map(|r| String::from_utf8(r.body).unwrap()).ok()
        };
        let own = format!("http://localhost:{port}/page?q");
        assert_eq!(get("/", &[], |_| {}).as_deref(), Some(own.as_str()));
        // Another host only learns the origin, also after a redirect.
        let origin = format!("http://localhost:{port}/");
        assert_eq!(get("/to/a.localhost", &[], |_| {}).as_deref(), Some(origin.as_str()));
        assert_eq!(get("/", &[("Referrer-Policy", "no-referrer")], |_| {}).as_deref(), Some(""));
        let csp = [("Content-Security-Policy", "connect-src 'self'")];
        assert!(get("/", &csp, |_| {}).is_some());
        assert!(get("/to/a.localhost", &csp, |_| {}).is_none());
        let image = |request: &mut Request| request.destination = Destination::Image;
        assert!(get("/to/a.localhost", &csp, image).is_some());
        let expects = |request: &mut Request| {
            request.integrity = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=".to_owned();
        };
        assert!(get("/", &[("Referrer-Policy", "no-referrer")], expects).is_some());
        assert!(get("/", &[], expects).is_none());
    }

    #[test]
    fn pages_from_the_internet_do_not_reach_this_machine() {
        let port = serve();
        let (policies, client) = (Arc::new(Policies::default()), Client::default());
        let get = |space, change: fn(&mut Request)| {
            policies.set_space(space);
            let own = Url::parse("http://public.example/").unwrap();
            let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            let mut request = Request { policies: Some(policies.clone()), ..Request::get(url, own) };
            request.mode = Mode::NoCors;
            change(&mut request);
            client.fetch(&request)
        };
        // Also once there are connections to use again.
        for _ in 0..2 {
            assert_eq!(get(Space::Loopback, |_| {}).unwrap().space, Space::Loopback);
            assert!(matches!(get(Space::Public, |_| {}), Err(Error::Blocked(_))));
            assert!(matches!(get(Space::Local, |_| {}), Err(Error::Blocked(_))));
        }
        // Links may lead there, but not frames.
        assert!(get(Space::Public, |request| request.mode = Mode::Navigate).is_ok());
        let frame = |request: &mut Request| {
            (request.mode, request.around) = (Mode::Navigate, request.policies.clone());
        };
        assert!(get(Space::Public, frame).is_err());
        assert!(get(Space::Loopback, frame).is_ok());
    }

    #[test]
    fn servers_hear_that_pictures_can_be_webp() {
        let url = Url::parse("https://example.org/").unwrap();
        let mut request = Request::get(url.clone(), url);
        assert_eq!(request.usual_accept(), "*/*");
        request.destination = Destination::Image;
        assert!(request.usual_accept().split(',').any(|kind| kind == "image/webp"));
    }

    #[test]
    fn nothing_is_seen_before_it_was_checked() {
        let url = Url::parse(&format!("http://localhost:{}/", serve())).unwrap();
        let mut request = Request::get(url.clone(), url);
        request.integrity = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=".to_owned();
        let (tell, events) = std::sync::mpsc::channel();
        let loading = Client::default().start(request, move |event| _ = tell.send(event));
        assert!(matches!(events.recv(), Ok(Event::End(Err(Error::Blocked(_))))));
        drop(loading);
    }
}
