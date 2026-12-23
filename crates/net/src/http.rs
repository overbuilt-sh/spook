//! <https://fetch.spec.whatwg.org/#http-fetch>

use crate::cookies::Access;
use crate::{
    Cookies, Credentials, Error, Mode, Redirect, Request, Response, ResponseKind, cors, read_bounded,
};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use ureq::config::Config;
use ureq::http;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 20;

/// Names below `localhost` always are this machine:
/// <https://www.rfc-editor.org/rfc/rfc6761#section-6.3>
#[derive(Debug, Default)]
struct Names(DefaultResolver);

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if !uri.host().is_some_and(|host| host.ends_with(".localhost")) {
            return self.0.resolve(uri, config, timeout);
        }
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
        let mut found = self.empty();
        found.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        Ok(found)
    }
}

/// Whether an address is on this machine.
pub fn is_local(url: &Url) -> bool {
    let is_name = |host: &str| host == "localhost" || host.ends_with(".localhost");
    match url.host() {
        Some(url::Host::Domain(host)) => is_name(host),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

pub fn fetch(request: &Request, cookies: &Cookies) -> Result<Response, Error> {
    let end = Instant::now() + TIMEOUT;
    let mut request = request.clone();
    let mut origin = request.client.as_ref().map(|client| client.origin().ascii_serialization());
    // Whether the response comes from another origin than the page.
    let mut is_foreign = false;
    for count in 0.. {
        let url = &request.url;
        let is_same = request.client.as_ref().is_none_or(|client| client.origin() == url.origin());
        is_foreign |= !is_same;
        if is_foreign && request.mode == Mode::SameOrigin {
            return Err(Error::CrossOrigin("this may only be loaded from the page's own origin"));
        }
        let with_cors = is_foreign && request.mode == Mode::Cors;
        let origin_text = origin.clone().unwrap_or_default();
        if with_cors && cors::needs_preflight(&request) {
            let question = Request { credentials: Credentials::Omit, ..cors::preflight(&request) };
            let answer = send(&question, &origin_text, false, true, cookies, end)?;
            cors::allows(&request, &origin_text, &answer)?;
        }
        let with_credentials = match request.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !is_foreign,
            Credentials::Include => true,
        };
        let mut response = send(&request, &origin_text, with_credentials, with_cors, cookies, end)?;
        if with_cors {
            cors::check(&request, &origin_text, &response)?;
        }
        let target = match response.status {
            301 | 302 | 303 | 307 | 308 => response.header("location").map(|l| request.url.join(l)),
            _ => None,
        };
        let Some(target) = target.filter(|_| request.redirect != Redirect::Manual) else {
            let is_redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            response.redirected = count > 0;
            response.headers.retain(|(name, _)| !name.eq_ignore_ascii_case("set-cookie"));
            response.kind = match request.mode {
                _ if is_redirect && request.redirect == Redirect::Manual => ResponseKind::OpaqueRedirect,
                Mode::Cors if is_foreign => {
                    cors::hide_headers(&request, &mut response);
                    ResponseKind::Cors
                }
                Mode::NoCors if is_foreign => ResponseKind::Opaque,
                _ => ResponseKind::Basic,
            };
            return Ok(response);
        };
        if request.redirect == Redirect::Error {
            return Err(Error::Network("the address leads somewhere else".to_owned()));
        }
        if count == MAX_REDIRECTS {
            return Err(Error::Network("the address leads in circles".to_owned()));
        }
        let mut target = target.map_err(|e| Error::Network(e.to_string()))?;
        if !matches!(target.scheme(), "http" | "https") {
            return Err(Error::UnsupportedScheme(target.scheme().to_owned()));
        }
        if target.fragment().is_none() {
            target.set_fragment(request.url.fragment());
        }
        redirect(&mut request, &mut origin, response.status, target, is_foreign)?;
    }
    Err(Error::Network("the address leads in circles".to_owned()))
}

/// <https://fetch.spec.whatwg.org/#concept-http-redirect-fetch>
fn redirect(
    request: &mut Request,
    origin: &mut Option<String>,
    status: u16,
    target: Url,
    is_foreign: bool,
) -> Result<(), Error> {
    let leaves = target.origin() != request.url.origin();
    let is_same = request.client.as_ref().is_none_or(|client| client.origin() == target.origin());
    if request.mode == Mode::Cors
        && (is_foreign || !is_same)
        && !(target.username().is_empty() && target.password().is_none())
    {
        return Err(Error::CrossOrigin("a redirect may not contain a password"));
    }
    if leaves && is_foreign && origin.is_some() {
        *origin = Some("null".to_owned());
    }
    let becomes_get = (matches!(status, 301 | 302) && request.method == "POST")
        || (status == 303 && !matches!(request.method.as_str(), "GET" | "HEAD"));
    if becomes_get {
        request.method = "GET".to_owned();
        request.body = None;
        request.headers.retain(|(name, _)| !name.to_ascii_lowercase().starts_with("content-"));
    }
    if leaves {
        request.headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
    }
    request.url = target;
    Ok(())
}

/// <https://w3c.github.io/webappsec-referrer-policy/#strict-origin-when-cross-origin>
fn referrer(request: &Request) -> Option<String> {
    let mut from = request.referrer.clone().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    if from.scheme() == "https" && request.url.scheme() != "https" && !is_local(&request.url) {
        return None;
    }
    if from.origin() != request.url.origin() {
        return Some(format!("{}/", from.origin().ascii_serialization()));
    }
    from.set_fragment(None);
    let _ = from.set_username("");
    let _ = from.set_password(None);
    Some(from.to_string())
}

static TRUSTED: OnceLock<Vec<Certificate<'static>>> = OnceLock::new();

/// Trusts only servers with this certificate (in DER form), for tests with a
/// server of their own. Has to come before the first request of the process.
pub fn trust_only(certificate: &[u8]) {
    let _ = TRUSTED.set(vec![Certificate::from_der(certificate).to_owned()]);
}

/// Sends one request and reads the answer, whatever it is.
/// <https://fetch.spec.whatwg.org/#http-network-or-cache-fetch>
fn send(
    request: &Request,
    origin: &str,
    with_credentials: bool,
    with_cors: bool,
    cookies: &Cookies,
    end: Instant,
) -> Result<Response, Error> {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        let tls = match TRUSTED.get() {
            Some(trusted) => TlsConfig::builder().root_certs(RootCerts::new_with_certs(trusted)).build(),
            None => TlsConfig::default(),
        };
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .allow_non_standard_methods(true)
            .user_agent(crate::USER_AGENT)
            .tls_config(tls)
            .build();
        ureq::Agent::with_parts(config, DefaultConnector::default(), Names::default())
    });
    let network = |e: ureq::Error| Error::Network(e.to_string());
    let url = &request.url;
    let is_get = matches!(request.method.as_str(), "GET" | "HEAD");
    let access = Access::Request {
        client: request.client.as_ref(),
        is_safe_navigation: request.mode == Mode::Navigate && is_get,
    };
    let has = |name: &str| request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));

    let mut builder = http::Request::builder().method(request.method.as_str()).uri(sendable(url));
    for (name, value) in &request.headers {
        // Each character of a header value is one byte.
        let bytes: Vec<u8> = value.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect();
        builder = builder.header(name.as_str(), bytes);
    }
    if !has("accept") {
        let accept = match request.mode {
            Mode::Navigate => "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            _ => "*/*",
        };
        builder = builder.header("Accept", accept);
    }
    if !origin.is_empty() && (with_cors || !is_get) {
        builder = builder.header("Origin", origin);
    }
    if let Some(referrer) = referrer(request) {
        builder = builder.header("Referer", referrer);
    }
    if with_credentials {
        let cookies = cookies.get(url, access);
        if !cookies.is_empty() {
            builder = builder.header("Cookie", cookies);
        }
    }
    let timeout = Some(end.saturating_duration_since(Instant::now()));
    let invalid = |e: http::Error| Error::Network(e.to_string());
    let answer = match (&request.body, is_get) {
        (Some(body), false) => {
            let message = builder.body(body.as_slice()).map_err(invalid)?;
            agent.run(agent.configure_request(message).timeout_global(timeout).build())
        }
        // Without a body, these say that it is empty.
        (None, false) if matches!(request.method.as_str(), "POST" | "PUT") => {
            let message = builder.body(&[] as &[u8]).map_err(invalid)?;
            agent.run(agent.configure_request(message).timeout_global(timeout).build())
        }
        _ => {
            let message = builder.body(()).map_err(invalid)?;
            agent.run(agent.configure_request(message).timeout_global(timeout).build())
        }
    };
    let (parts, body) = answer.map_err(network)?.into_parts();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(name, value)| (name.to_string(), value.as_bytes().iter().map(|b| char::from(*b)).collect()))
        .collect();
    if with_credentials {
        for (_, cookie) in headers.iter().filter(|(name, _)| name == "set-cookie") {
            cookies.set(url, cookie, access);
        }
    }
    let is_empty = request.method == "HEAD" || matches!(parts.status.as_u16(), 101 | 204 | 205 | 304);
    Ok(Response {
        url: url.clone(),
        redirected: false,
        status: parts.status.as_u16(),
        status_text: parts.status.canonical_reason().unwrap_or("").to_owned(),
        headers,
        body: if is_empty { Vec::new() } else { read_bounded(body.into_reader())? },
        kind: ResponseKind::Basic,
    })
}

/// The address without its fragment, and with nothing that the library does
/// not take.
fn sendable(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    let unusual = ['"', '<', '>', '\\', '^', '`', '{', '|', '}'];
    if url.as_str().contains(unusual) {
        let text = url
            .as_str()
            .chars()
            .map(|c| if unusual.contains(&c) { format!("%{:02X}", u32::from(c)) } else { c.to_string() });
        return text.collect();
    }
    url.into()
}
