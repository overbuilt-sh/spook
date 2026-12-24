//! <https://fetch.spec.whatwg.org/#http-fetch>

use crate::clear::clear;
use crate::metadata::{self, Distance};
use crate::slots::{MAX as MOST_AT_ONCE, Slot};
use crate::{
    Access, Cookies, Credentials, Error, Mode, Redirect, Request, Response, ResponseKind, Rest, Times, cors,
    is_same_site, policy, read_bounded,
};
use spook_policy::Space;
use std::cell::Cell;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use ureq::AsSendBody;
use ureq::config::Config;
use ureq::http;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{ConnectionDetails, Connector, DefaultConnector, NextTimeout};
use url::Url;

/// How long a server can take, not counting the time until it is asked.
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 20;

/// Whether a name always is this machine, as those below `localhost` are:
/// <https://www.rfc-editor.org/rfc/rfc6761#section-6.3>
pub fn is_here(host: &str) -> bool {
    let is_known = |server: &Server| server.names.iter().any(|name| name == host.trim_end_matches('.'));
    host.ends_with(".localhost") || SERVER.get().is_some_and(is_known)
}

/// The only certificate to trust, if there is one.
pub fn trusted() -> Option<Vec<u8>> {
    SERVER.get()?.certificates.first().map(|certificate| certificate.der().to_vec())
}

/// Finds the addresses of servers, but only those in one part of the network.
/// As each part has connections of its own, a name that leads somewhere else
/// later does not help to get there either.
#[derive(Debug)]
struct Names {
    all: DefaultResolver,
    space: Space,
}

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut found = self.empty();
        if uri.host().is_some_and(is_here) {
            let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
            found.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        } else {
            let all = self.all.resolve(uri, config, timeout)?;
            all.iter().for_each(|address| found.push(*address));
        }
        let mut here = self.empty();
        found.iter().filter(|a| Space::of(a.ip()) == self.space).for_each(|address| here.push(*address));
        if here.is_empty() {
            IS_ELSEWHERE.set(true);
            return Err(ureq::Error::HostNotFound);
        }
        Ok(here)
    }
}

thread_local! {
    /// Whether the last request of this thread needed a new connection.
    static IS_NEW: Cell<bool> = const { Cell::new(false) };
    /// Whether its server is in another part of the network.
    static IS_ELSEWHERE: Cell<bool> = const { Cell::new(false) };
}

/// Remembers that a connection is new, and not one that was kept.
#[derive(Debug, Default)]
struct Noticed(DefaultConnector);

impl Connector for Noticed {
    type Out = <DefaultConnector as Connector>::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        IS_NEW.set(true);
        self.0.connect(details, chained)
    }
}

pub fn fetch(request: &Request, cookies: &Cookies) -> Result<Response, Error> {
    let end = Instant::now() + TIMEOUT;
    let mut request = request.clone();
    let first_url = request.url.clone();
    let mut origin = request.client.as_ref().map(|client| client.origin().ascii_serialization());
    // Whether the response comes from another origin than the page.
    let mut is_foreign = false;
    // Whether another site redirected this, which it may have made up.
    let mut was_elsewhere = false;
    // Whether the page may know how long each of them took.
    let mut is_open = true;
    let mut redirected = None;
    let mut distance = Distance::default();
    let mut before = Vec::new();
    for count in 0.. {
        if count > 0 {
            policy::prepare(&mut request, &first_url, true)?;
        }
        cookies.strict.upgrade(&mut request);
        policy::set_referrer(&mut request);
        let url = &request.url;
        let is_same = request.client.as_ref().is_none_or(|client| client.origin() == url.origin());
        is_foreign |= !is_same;
        if let Some(client) = &request.client {
            distance = distance.max(Distance::between(client, url));
        }
        if is_foreign && request.mode == Mode::SameOrigin {
            return Err(Error::CrossOrigin("this may only be loaded from the page's own origin"));
        }
        let with_cors = is_foreign && request.mode == Mode::Cors;
        let origin_text = origin.clone().unwrap_or_default();
        if with_cors && cors::needs_preflight(&request) {
            let question = Request {
                credentials: Credentials::Omit,
                policies: request.policies.clone(),
                ..cors::preflight(&request)
            };
            let answer = send(&question, &origin_text, None, true, distance, cookies, end)?;
            cors::allows(&request, &origin_text, &answer)?;
        }
        let with_credentials = match request.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !is_foreign,
            Credentials::Include => !is_foreign || !policy::hides_credentials(&request),
        };
        let access = with_credentials.then(|| Access::request(&request, was_elsewhere));
        let mut response = send(&request, &origin_text, access.as_ref(), with_cors, distance, cookies, end)?;
        policy::check_resource(&request, &first_url, &response, is_foreign, with_credentials)?;
        if with_cors {
            cors::check(&request, &origin_text, &response)?;
        }
        is_open &= is_same || cors::shows_times(&origin_text, &response);
        response.times.is_open = is_open;
        response.times.redirected = redirected;
        let target = match response.status {
            301 | 302 | 303 | 307 | 308 => response.header("location").map(|l| request.url.join(l)),
            _ => None,
        };
        let Some(target) = target.filter(|_| request.redirect != Redirect::Manual) else {
            let is_redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            response.redirected = count > 0;
            response.before = before;
            response.referrer.clone_from(&request.referrer);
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
        was_elsewhere |= request.client.as_ref().is_some_and(|client| !is_same_site(client, url));
        policy::follow_policy(&mut request, &response);
        before.push((request.url.clone(), std::mem::take(&mut response.headers)));
        redirect(&mut request, &mut origin, response.status, target, is_foreign)?;
        redirected = Some(Instant::now());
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

/// A server on this machine that stands for others.
struct Server {
    certificates: Vec<Certificate<'static>>,
    names: Vec<String>,
}

/// How often to ask again if there was no answer at all.
const MAX_RETRIES: usize = 3;

static SERVER: OnceLock<Server> = OnceLock::new();

/// Trusts only servers with this certificate (in DER form), and looks for the
/// hosts with these names on this machine. This is for tests with a server of
/// their own, and has to come before the first request of the process.
pub fn trust_only(certificate: &[u8], names: Vec<String>) {
    let certificates = vec![Certificate::from_der(certificate).to_owned()];
    let _ = SERVER.set(Server { certificates, names });
}

/// Sends one request and reads the answer, whatever it is.
/// <https://fetch.spec.whatwg.org/#http-network-or-cache-fetch>
fn send(
    request: &Request,
    origin: &str,
    credentials: Option<&Access>,
    with_cors: bool,
    distance: Distance,
    cookies: &Cookies,
    end: Instant,
) -> Result<Response, Error> {
    static AGENTS: [OnceLock<ureq::Agent>; 3] = [const { OnceLock::new() }; 3];
    let make = |space: Space| {
        let tls = match SERVER.get() {
            Some(server) => {
                TlsConfig::builder().root_certs(RootCerts::new_with_certs(&server.certificates)).build()
            }
            None => TlsConfig::default(),
        };
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .allow_non_standard_methods(true)
            .user_agent(crate::USER_AGENT)
            .max_idle_connections(256)
            .max_idle_connections_per_host(MOST_AT_ONCE)
            .tls_config(tls)
            .build();
        ureq::Agent::with_parts(config, Noticed::default(), Names { all: DefaultResolver::default(), space })
    };
    let agents = Space::ALL.into_iter().zip(&AGENTS);
    let agents = agents
        .filter(|(space, _)| *space <= policy::reach(request))
        .map(|(space, agent)| (space, agent.get_or_init(|| make(space))));
    let agents: Vec<(Space, &ureq::Agent)> = agents.collect();
    let network = |e: ureq::Error| Error::Network(e.to_string());
    let url = &request.url;
    let is_get = matches!(request.method.as_str(), "GET" | "HEAD");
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
        let tells = with_cors || request.mode == Mode::Cors || policy::tells_origin(request, origin);
        builder = builder.header("Origin", if tells { origin } else { "null" });
    }
    for (name, value) in metadata::headers(request, request.mode.name(), distance) {
        builder = builder.header(name, value);
    }
    if let Some(referrer) = &request.referrer {
        builder = builder.header("Referer", referrer.as_str());
    }
    if let Some(access) = credentials {
        let login = cookies.login(url);
        let cookies = cookies.get(url, access);
        if !cookies.is_empty() {
            builder = builder.header("Cookie", cookies.into_bytes());
        }
        if let Some(login) = login.filter(|_| !has("authorization")) {
            builder = builder.header("Authorization", login);
        }
    }
    let invalid = |e: http::Error| Error::Network(e.to_string());
    let waiting = Instant::now();
    let _slot = Slot::take(url);
    let end = end + waiting.elapsed();
    let asked = Instant::now();
    let can_be_file = request.is_file.is_some();
    let answer = match (&request.body, is_get) {
        (Some(body), false) => {
            ask(&agents, builder.body(body.as_slice()).map_err(invalid)?, is_get, can_be_file, end)
        }
        // Without a body, these say that it is empty.
        (None, false) if matches!(request.method.as_str(), "POST" | "PUT") => {
            ask(&agents, builder.body(&[] as &[u8]).map_err(invalid)?, is_get, can_be_file, end)
        }
        _ => ask(&agents, builder.body(()).map_err(invalid)?, is_get, can_be_file, end),
    };
    let (space, answer) = answer.map_err(|error| match IS_ELSEWHERE.get() {
        true => Error::Blocked("a page from the internet may not reach into this network"),
        false => network(error),
    })?;
    let (parts, body) = answer.into_parts();
    let times = Times { asked: Some(asked), answered: Some(Instant::now()), ..Times::default() };
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(name, value)| (name.to_string(), value.as_bytes().iter().map(|b| char::from(*b)).collect()))
        .collect();
    if let Some(access) = credentials {
        for cookie in parts.headers.get_all("set-cookie") {
            cookies.set(url, &String::from_utf8_lossy(cookie.as_bytes()), access);
        }
        let values = headers.iter().filter(|(name, _)| name == "clear-site-data");
        clear(cookies, url, request.place.as_ref(), values.map(|(_, value)| value.as_str()));
    }
    if let Some((_, value)) = headers.iter().find(|(name, _)| name == "strict-transport-security") {
        cookies.strict.hear(url, value);
    }
    let is_empty = request.method == "HEAD" || matches!(parts.status.as_u16(), 101 | 204 | 205 | 304);
    let mut response = Response {
        url: url.clone(),
        redirected: false,
        status: parts.status.as_u16(),
        status_text: parts.status.canonical_reason().unwrap_or("").to_owned(),
        headers,
        body: Vec::new(),
        kind: ResponseKind::Basic,
        referrer: None,
        times,
        before: Vec::new(),
        space,
        rest: None,
    };
    if is_empty {
        return Ok(response);
    }
    if response.is_ok() && request.is_file.is_some_and(|is_file| is_file(&response)) {
        response.rest = Some(Rest::new(body.into_reader()));
    } else {
        response.body = read_bounded(body.into_reader())?;
    }
    Ok(response)
}

/// Looks for a server in some parts of the network, and says where it was.
fn ask<B: AsSendBody + Clone>(
    agents: &[(Space, &ureq::Agent)],
    message: http::Request<B>,
    is_get: bool,
    can_be_file: bool,
    end: Instant,
) -> Result<(Space, http::Response<ureq::Body>), ureq::Error> {
    let mut last = Err(ureq::Error::HostNotFound);
    for (space, agent) in agents {
        last = ask_here(agent, &message, is_get, can_be_file, end).map(|answer| (*space, answer));
        if !IS_ELSEWHERE.get() {
            break;
        }
    }
    last
}

/// Asks a server, more than once if it only closed the connection.
fn ask_here<B: AsSendBody + Clone>(
    agent: &ureq::Agent,
    message: &http::Request<B>,
    is_get: bool,
    can_be_file: bool,
    end: Instant,
) -> Result<http::Response<ureq::Body>, ureq::Error> {
    let run = || {
        IS_NEW.set(false);
        IS_ELSEWHERE.set(false);
        let timeout = Some(end.saturating_duration_since(Instant::now()));
        let config = agent.configure_request(message.clone());
        // Files take as long as they take.
        let config = if can_be_file {
            config
                .timeout_resolve(timeout)
                .timeout_connect(timeout)
                .timeout_send_request(timeout)
                .timeout_send_body(timeout)
                .timeout_recv_response(timeout)
        } else {
            config.timeout_global(timeout)
        };
        agent.run(config.build())
    };
    let mut answer = run();
    for _ in 0..MAX_RETRIES {
        // Some methods do no harm if they come twice:
        // <https://httpwg.org/specs/rfc9110.html#idempotent.methods>
        // Others may only go again if this was a connection from before, which
        // the server was about to close anyway.
        let may_repeat = is_get || !IS_NEW.get();
        if !may_repeat || !answer.as_ref().is_err_and(was_closed) || Instant::now() >= end {
            break;
        }
        answer = run();
    }
    answer
}

/// Whether a server closed the connection instead of answering.
fn was_closed(error: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    let kinds = [
        ErrorKind::UnexpectedEof,
        ErrorKind::ConnectionReset,
        ErrorKind::ConnectionAborted,
        ErrorKind::BrokenPipe,
    ];
    matches!(error, ureq::Error::Io(error) if kinds.contains(&error.kind()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Answers one request on this machine, and returns it.
    fn server(answer: Vec<u8>) -> (Url, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/file", listener.local_addr().unwrap())).unwrap();
        let run = move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            while !got.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                got.push(byte[0]);
            }
            // Whoever does not want all of it hangs up.
            let _ = stream.write_all(&answer);
            String::from_utf8(got).unwrap()
        };
        (url, std::thread::spawn(run))
    }

    #[test]
    fn files_can_be_larger_than_other_answers() {
        let size = crate::MAX_BODY as usize + 10;
        let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").into_bytes();
        answer.resize(answer.len() + size, 7);
        let (url, server) = server(answer);
        let request = Request { is_file: Some(|_| true), ..Request::get(url, None) };
        let response = fetch(&request, &Cookies::default()).unwrap();
        assert!(response.body.is_empty());
        let mut body = response.rest.as_ref().unwrap().take().unwrap();
        assert_eq!(std::io::copy(&mut body, &mut std::io::sink()).unwrap(), size as u64);
        assert!(response.rest.unwrap().take().is_none());
        server.join().unwrap();
    }

    #[test]
    fn logins_go_to_their_origin_only() {
        let cookies = Cookies::default();
        let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        let (url, first) = server(ok.to_vec());
        cookies.set_login(&url, "Aladdin", "open sesame");
        fetch(&Request::get(url.clone(), None), &cookies).unwrap();
        let sent = first.join().unwrap().to_ascii_lowercase();
        // From RFC 7617.
        assert!(sent.contains("authorization: basic qwxhzgrpbjpvcgvuihnlc2ftzq=="), "{sent}");
        let (other, second) = server(ok.to_vec());
        fetch(&Request::get(other, None), &cookies).unwrap();
        assert!(!second.join().unwrap().to_ascii_lowercase().contains("authorization"));
        cookies.forget_login(&url);
        assert!(cookies.login(&url).is_none());
    }

    #[test]
    fn kept_connections_may_be_over() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            // Each connection answers once, though it seems to stay.
            for body in ["one", "two"] {
                let (mut stream, _) = listener.accept().unwrap();
                // Closing with something unread would take the answer away too.
                let mut got = Vec::new();
                while !got.ends_with(if body == "one" { b"\r\n\r\n" } else { b"data" }) {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    got.push(byte[0]);
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{body}").unwrap();
            }
        });
        let cookies = Cookies::default();
        let mut request = Request::get(url, None);
        assert_eq!(fetch(&request, &cookies).unwrap().body, b"one");
        request.method = "POST".to_owned();
        request.body = Some(b"data".to_vec());
        assert_eq!(fetch(&request, &cookies).unwrap().body, b"two");
        server.join().unwrap();
    }
}
