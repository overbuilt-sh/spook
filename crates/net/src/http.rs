//! <https://fetch.spec.whatwg.org/#http-fetch>

use crate::cache::{self, Entry, Freshness};
use crate::clear::clear;
use crate::client::{Client, Content, Keeping};
use crate::control;
use crate::dictionaries::Offered;
use crate::metadata::{self, Distance};
use crate::transport::{Group, Message, runtime};
use crate::{
    Access, CacheMode, Control, Credentials, Error, Files, Mode, Place, Priority, Redirect, Request,
    Response, ResponseKind, Routed, Times, cors, data, is_same_site, policy,
};
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, header};
use spook_policy::{Destination, base64, is_local, is_trustworthy};
use std::borrow::Cow;
use std::pin::Pin;
use std::time::{Instant, SystemTime};
use url::Url;

const MAX_REDIRECTS: usize = 20;

/// Loads something, and returns once the answer begins. Its body comes apart.
pub async fn fetch(request: &Request, client: &Client) -> Result<(Response, Content), Error> {
    let mut request = request.clone();
    let first_url = request.url.clone();
    let hides_origin = request.way.hides_origin;
    let own_origin =
        |client: &Url| if hides_origin { "null".to_owned() } else { client.origin().ascii_serialization() };
    let mut origin = request.client.as_ref().map(own_origin);
    // Whether the response comes from another origin than the page.
    let mut is_foreign = false;
    // Whether the page may know how long each of them took.
    let mut is_open = true;
    let mut redirected = None;
    let mut before = Vec::new();
    // Service workers see where scripts and links lead, but not where servers do.
    let mut asks_worker = true;
    for count in 0.. {
        if count > 0 {
            policy::prepare(&mut request, &first_url, true)?;
        }
        client.cookies.strict.upgrade(&mut request);
        policy::set_referrer(&mut request);
        let url = &request.url;
        let is_same = request.client.as_ref().is_none_or(|client| client.origin() == url.origin());
        is_foreign |= !is_same;
        if let Some(client) = &request.client {
            request.way.distance = request.way.distance.max(Distance::between(client, url));
        }
        if is_foreign && request.mode == Mode::SameOrigin {
            return Err(Error::CrossOrigin("this may only be loaded from the page's own origin".into()));
        }
        let asked_worker = Instant::now();
        let mut asked = match &request.controller {
            Control::By(controller) if asks_worker => control::ask(&**controller, &request).await?,
            _ => control::Asked::default(),
        };
        let with_cors = is_foreign && request.mode == Mode::Cors;
        request.way.hides_answer = is_foreign && request.mode == Mode::NoCors;
        let origin_text = origin.clone().unwrap_or_default();
        // CSP has its reports sent like this, so they are not meant. Nobody gets
        // to know what becomes of them.
        let tells_page = request.destination != Destination::Report;
        if is_foreign && request.mode == Mode::NoCors && request.redirect != Redirect::Follow && tells_page {
            return Err(Error::CrossOrigin("a page may not know that another origin redirects".into()));
        }
        let with_credentials = match request.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !is_foreign,
            Credentials::Include => !is_foreign || !policy::hides_credentials(&request),
        };
        let access = with_credentials.then(|| Access::request(&request, request.way.was_elsewhere));
        let mut early = None;
        if let Some(mut rival) = asked.rival.take() {
            let network = async {
                if with_cors && cors::needs_preflight(&request) {
                    std::future::pending::<()>().await;
                }
                send(&request, &origin_text, access.as_ref(), with_cors, request.way.distance, client).await
            };
            let mut network = std::pin::pin!(network);
            let first = tokio::select! {
                sent = &mut network => Some(sent),
                made = rival.wait(&request) => {
                    asked.made = made?;
                    None
                }
            };
            let wins = |sent: &Result<(Response, Content), Error>| {
                let Ok((response, _)) = sent else { return false };
                response.is_ok() && !(with_cors && cors::check(&request, &origin_text, response).is_err())
            };
            early = match first {
                Some(sent) if wins(&sent) => {
                    rival.leave();
                    Some(sent)
                }
                Some(sent) => {
                    asked.made = rival.wait(&request).await?;
                    asked.made.is_none().then_some(sent)
                }
                // What was begun goes on, unless it has to be asked for first.
                None if asked.made.is_some() || (with_cors && cors::needs_preflight(&request)) => None,
                None => Some(network.await),
            };
        }
        let control::Asked { had_worker, made, routed, .. } = asked;
        let is_made = made.is_some();
        asks_worker = is_made || request.mode == Mode::Navigate;
        let asks = !is_made && early.is_none() && with_cors && cors::needs_preflight(&request);
        let asked = asks.then(|| cors::Asked::new(partition(&request), &origin_text, &request)).flatten();
        if asks && !asked.as_ref().is_some_and(|asked| client.preflights.allow(asked, &request)) {
            if let Some(asked) = &asked {
                client.preflights.forget(asked);
            }
            let question = Request {
                credentials: Credentials::Omit,
                policies: request.policies.clone(),
                ..cors::preflight(&request)
            };
            let (answer, rest) =
                send(&question, &origin_text, None, true, request.way.distance, client).await?;
            rest.skip();
            cors::allows(&request, &origin_text, &answer)?;
            if let Some(asked) = asked.clone() {
                client.preflights.keep(asked, answer);
            }
        }
        let sent = match made {
            Some((response, mut pieces)) => {
                policy::check_made(&request, &first_url, &response)?;
                if request.files.include(&response) || is_film(&request) {
                    pieces.allow_any_size();
                }
                if request.events.is_some() {
                    pieces.allow_any_size();
                }
                let mut response = response;
                (response.times.asked, response.times.answered) = (Some(asked_worker), Some(Instant::now()));
                Ok((response, Content::Made(pieces)))
            }
            None => match early {
                Some(sent) => sent,
                None => {
                    send(&request, &origin_text, access.as_ref(), with_cors, request.way.distance, client)
                        .await
                }
            },
        };
        let checked = sent.and_then(|(response, body)| {
            // What a worker has from others is still theirs.
            let is_elsewhere = if is_made { response.kind == ResponseKind::Opaque } else { is_foreign };
            let with_credentials = if is_made { !response.is_anonymous } else { with_credentials };
            policy::check_resource(&request, &first_url, &response, is_elsewhere, with_credentials)?;
            if with_cors && !is_made {
                cors::check(&request, &origin_text, &response)?;
            }
            Ok((response, body))
        });
        if let (Err(_), Some(asked)) = (&checked, &asked) {
            client.preflights.forget(asked);
        }
        let (mut response, body) = checked?;
        is_open &= match response.kind {
            ResponseKind::Opaque if is_made => false,
            // Workers of other origins say as little as their servers.
            kind if is_made && kind != ResponseKind::Cors && (is_same || request.mode != Mode::Navigate) => {
                true
            }
            _ => (is_same && !is_foreign && !is_made) || cors::shows_times(&origin_text, &response),
        };
        response.times.is_open = is_open;
        response.times.read(&response.headers);
        if !is_made {
            response.is_anonymous = !with_credentials;
        }
        response.times.redirected = redirected;
        let used = match &routed {
            Some(routed) if routed.matched.is_empty() => "",
            Some(routed) if is_made && routed.looked_up.is_some() => "cache",
            _ if is_made => "fetch-event",
            _ => "network",
        };
        let needs_worker = had_worker && !(routed.is_some() && matches!(used, "cache" | "network"));
        response.times.worker = needs_worker.then_some(asked_worker);
        response.times.routed = routed.map(|routed| Routed { used, ..routed });
        let target = match response.status {
            301 | 302 | 303 | 307 | 308 => {
                // What a script made is nowhere.
                let is_nowhere = is_made && response.kind == ResponseKind::Made;
                let resolve = |place| {
                    let place = &escaped(place);
                    if is_nowhere { Url::parse(place) } else { response.url.join(place) }
                };
                response.header("location").map(resolve)
            }
            _ => None,
        };
        let Some(target) = target.filter(|_| request.redirect != Redirect::Manual) else {
            let is_redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            response.redirected |= count > 0;
            response.before = before;
            response.referrer.clone_from(&request.referrer);
            // Cookies are kept by now, and nobody else has to know them.
            for headers in
                response.before.iter_mut().map(|(_, headers)| headers).chain([&mut response.headers])
            {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("set-cookie"));
            }
            if is_made {
                if is_redirect && request.redirect == Redirect::Manual {
                    response.kind = ResponseKind::OpaqueRedirect;
                }
                // A document is what its address says, wherever its content is from.
                if request.mode == Mode::Navigate {
                    response.url = request.url.clone();
                }
                return Ok((response, body));
            }
            response.kind = match request.mode {
                _ if is_redirect && request.redirect == Redirect::Manual => ResponseKind::OpaqueRedirect,
                Mode::Cors if is_foreign => {
                    if request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("range")) {
                        let names = ["content-range", "content-encoding", "etag", "last-modified"];
                        let is_wanted = |name: &str| names.iter().any(|own| own.eq_ignore_ascii_case(name));
                        let told = response.headers.iter().filter(|(name, _)| is_wanted(name));
                        response.part = told.cloned().collect();
                    }
                    cors::hide_headers(&request, &mut response);
                    ResponseKind::Cors
                }
                Mode::NoCors if is_foreign => ResponseKind::Opaque,
                _ => ResponseKind::Basic,
            };
            return Ok((response, body));
        };
        body.skip();
        if request.redirect == Redirect::Error {
            return Err(Error::Network("the address leads somewhere else".to_owned()));
        }
        if count == MAX_REDIRECTS {
            return Err(Error::Network("the address leads in circles".to_owned()));
        }
        request.version = None;
        let mut target = target.map_err(|e| Error::Network(e.to_string()))?;
        if !matches!(target.scheme(), "http" | "https") {
            return Err(Error::UnsupportedScheme(target.scheme().to_owned()));
        }
        if target.fragment().is_none() {
            target.set_fragment(request.url.fragment());
        }
        request.way.was_elsewhere |=
            request.client.as_ref().is_some_and(|client| !is_same_site(client, &request.url));
        policy::follow_policy(&mut request, &response);
        before.push((request.url.clone(), std::mem::take(&mut response.headers)));
        redirect(&mut request, &mut origin, response.status, target, is_foreign)?;
        redirected = Some(Instant::now());
    }
    Err(Error::Network("the address leads in circles".to_owned()))
}

/// Servers send addresses as UTF-8, or whatever else they have. Characters stand
/// for bytes here.
fn escaped(place: &str) -> Cow<'_, str> {
    if place.is_ascii() {
        return place.into();
    }
    let escape = |c: char| if c.is_ascii() { c.to_string() } else { format!("%{:02X}", u32::from(c)) };
    place.chars().map(escape).collect::<String>().into()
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
        return Err(Error::CrossOrigin("a redirect may not contain a password".into()));
    }
    if leaves && is_foreign && origin.is_some() {
        *origin = Some("null".to_owned());
        request.way.hides_origin = true;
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

/// Whose cache and connections a request uses: those of the site of the page
/// at the top. Documents of other sites in there have their own, as they could
/// find out what the page around them loads.
pub fn partition(request: &Request) -> Option<String> {
    let place = match &request.place {
        Some(place) => place.clone(),
        None if request.mode == Mode::Navigate => Place::top(&request.url),
        None => Place::top(request.client.as_ref().unwrap_or(&request.url)),
    };
    partition_of(&place)
}

pub fn partition_of(place: &Place) -> Option<String> {
    let top = place.top.as_ref()?;
    Some(if place.is_foreign { format!("{top} foreign") } else { top.clone() })
}

/// Sends one request, and returns once the answer begins, whatever it is.
/// <https://fetch.spec.whatwg.org/#http-network-or-cache-fetch>
async fn send(
    request: &Request,
    origin: &str,
    access: Option<&Access>,
    with_cors: bool,
    distance: Distance,
    client: &Client,
) -> Result<(Response, Content), Error> {
    let with_credentials = access.is_some();
    let url = &request.url;
    let is_get = matches!(request.method.as_str(), "GET" | "HEAD");
    let dictionaries = may_share(request).then_some(&client.dictionaries);
    let mut headers = HeaderMap::new();
    headers.insert(header::USER_AGENT, HeaderValue::from_static(crate::USER_AGENT));
    for (name, value) in &request.headers {
        let name = HeaderName::try_from(name).map_err(|e| Error::Network(e.to_string()))?;
        // Those above may be replaced.
        if name == header::USER_AGENT {
            headers.insert(name, value_of(value)?);
        } else {
            headers.append(name, value_of(value)?);
        }
    }
    if !headers.contains_key(header::ACCEPT) {
        headers.insert(header::ACCEPT, HeaderValue::from_static(request.usual_accept()));
    }
    if request.mode == Mode::Navigate {
        headers.insert(header::UPGRADE_INSECURE_REQUESTS, HeaderValue::from_static("1"));
    }
    // Old machines on the way break what they do not know, if they can read it.
    let codings = match () {
        () if headers.contains_key(header::RANGE) => "identity",
        () if url.scheme() == "https" || is_local(url) => "gzip, deflate, br, zstd",
        () => "gzip, deflate",
    };
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(codings));
    if !origin.is_empty() && (with_cors || !is_get) {
        let tells = with_cors || request.mode == Mode::Cors || policy::tells_origin(request, origin);
        headers.insert(header::ORIGIN, value_of(if tells { origin } else { "null" })?);
    }
    for (name, value) in metadata::headers(request, request.mode.name(), distance) {
        let name = HeaderName::try_from(name).map_err(|e| Error::Network(e.to_string()))?;
        headers.insert(name, HeaderValue::from_static(value));
    }
    if let Some(referrer) = &request.referrer {
        headers.insert(header::REFERER, value_of(referrer.as_str())?);
    }
    // This is not from a script, so nobody has to agree to it.
    if let Some(Ok(id)) =
        request.events.as_ref().filter(|id| !id.is_empty()).map(|id| HeaderValue::from_bytes(id.as_bytes()))
    {
        headers.insert("last-event-id", id);
    }
    // Neither is this, and the server said it itself.
    if let Some(version) = request.version.as_ref().filter(|_| headers.contains_key(header::RANGE)) {
        headers.insert(header::IF_RANGE, value_of(version)?);
    }
    // What the address says is for servers that ask for it. Pages may only send
    // those of their own site this way.
    let mut own = None;
    if with_credentials && !headers.contains_key(header::AUTHORIZATION) {
        own = password(url).filter(|_| !with_cors);
        let known = client.cookies.login(url).and_then(|login| HeaderValue::try_from(login).ok());
        if let Some(mut login) = known.filter(|known| own.as_ref().is_none_or(|own| own == known)) {
            login.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, login);
            own = None;
        }
    }
    if let Some(access) = access {
        let cookies = client.cookies.get(url, access);
        if !cookies.is_empty() {
            let cookies = HeaderValue::from_bytes(cookies.as_bytes());
            headers.insert(header::COOKIE, cookies.map_err(|e| Error::Network(e.to_string()))?);
        }
    }
    let (partition, reach) = (partition(request), policy::reach(request));
    let key = partition.clone().map(|partition| cache::Key::new(partition, with_credentials, url));
    let wants_news = cache::wants_news(&headers);
    let mode = cache_mode(request, &mut headers);
    // Pages often use the same file several times at once. What scripts ask for
    // is rarely kept, so waiting would only make that slower.
    let is_file_of_page = matches!(
        request.destination,
        Destination::Style | Destination::Script | Destination::Font | Destination::Image
    );
    let turn = match key.as_ref().filter(|_| is_file_of_page && is_get && mode == CacheMode::Default) {
        Some(key) => client.cache.take_turn(key).await,
        None => None,
    };
    // What is in the cache may be there for someone who could not read it.
    let shows = |response: &Response| !with_cors || cors::check(request, origin, response).is_ok();
    let mut known = None;
    if let Some(key) = key.as_ref().filter(|_| reads(mode) && request.method == "GET") {
        known = client.cache.find(key, &headers).await;
        // What came from this network is not for pages from the internet.
        known.take_if(|entry| entry.space > reach);
        if let Some(entry) = &known {
            let freshness = match mode {
                CacheMode::Default if wants_news => Freshness::Stale,
                CacheMode::ForceCache | CacheMode::OnlyIfCached => Freshness::Fresh,
                CacheMode::NoCache => Freshness::Stale,
                CacheMode::Default if entry.is_younger(request.good_for, SystemTime::now()) => {
                    Freshness::Fresh
                }
                _ => entry.freshness(SystemTime::now()),
            };
            if freshness == Freshness::Usable && client.cache.start_renewing(key) {
                let renewing = renew(request, origin, access.cloned(), with_cors, distance, client, key);
                runtime().spawn(renewing);
            }
            if freshness != Freshness::Stale {
                let mut response = entry.response(url);
                let now = Some(Instant::now());
                (response.times.asked, response.times.answered) = (now, now);
                // It may be from before the browser was started.
                if let Some(dictionaries) = dictionaries.filter(|_| shows(&response)) {
                    dictionaries.add(key, entry);
                }
                return Ok((response, Content::Whole(entry.body.clone())));
            }
            for (theirs, ours) in
                [("etag", header::IF_NONE_MATCH), ("last-modified", header::IF_MODIFIED_SINCE)]
            {
                if let Some((_, value)) = entry.headers.iter().find(|(name, _)| name == theirs) {
                    headers.insert(ours, value_of(value)?);
                }
            }
        }
    }
    if mode == CacheMode::OnlyIfCached {
        return Err(Error::Network("there is no answer from before".to_owned()));
    }

    let offered = match (dictionaries, &key) {
        (Some(all), Some(key)) if request.method == "GET" && !headers.contains_key(header::RANGE) => {
            all.find(key, url, request.destination, reach)
        }
        _ => None,
    };
    if let Some(Offered { dictionary, id }) = &offered {
        headers
            .insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate, br, zstd, dcb, dcz"));
        headers.insert("available-dictionary", value_of(&format!(":{}:", base64::encode(&dictionary.hash)))?);
        if let Some(id) = id {
            headers.insert("dictionary-id", value_of(id)?);
        }
    }

    let mut message = Message {
        method: Method::try_from(request.method.as_str()).map_err(|e| Error::Network(e.to_string()))?,
        url: url.clone(),
        headers,
        body: request.body.clone().filter(|_| !is_get),
        upload: request.upload.clone(),
        urgency: urgency(request),
    };
    let (asked, start) = (SystemTime::now(), Instant::now());
    let group = Group { partition: partition.clone(), with_credentials };
    let keep_cookies = |headers: &HeaderMap| {
        for cookie in headers.get_all(header::SET_COOKIE) {
            if let Some(access) = access {
                client.cookies.set(url, &String::from_utf8_lossy(cookie.as_bytes()), access);
            }
        }
    };
    let mut answer = client.transport.send(&message, &group, reach).await?;
    if let Some(login) = own.filter(|_| wants_login(answer.status.as_u16(), &answer.headers)) {
        keep_cookies(&answer.headers);
        answer.body.skip();
        message.headers.insert(header::AUTHORIZATION, login.clone());
        answer = client.transport.send(&message, &group, reach).await?;
        if let (Some(access), Ok(login), 200..400) = (access, login.to_str(), answer.status.as_u16()) {
            client.cookies.keep_login(url, login, access);
        }
    }
    let times = Times {
        asked: Some(start),
        answered: Some(Instant::now()),
        hinted: answer.hinted,
        protocol: answer.protocol,
        arrived: Some(answer.body.arrived.clone()),
        ..Times::default()
    };
    let headers: Vec<(String, String)> = answer
        .headers
        .iter()
        .map(|(name, value)| (name.to_string(), value.as_bytes().iter().map(|b| char::from(*b)).collect()))
        .collect();
    keep_cookies(&answer.headers);
    if access.is_some() {
        let values = headers.iter().filter(|(name, _)| name == "clear-site-data");
        let values = values.map(|(_, value)| value.as_str());
        let rest = clear(&client.cookies, url, request.place.as_ref(), values);
        if let Some(partition) = partition {
            if rest.cookies {
                client.dictionaries.clear_site(&partition, url);
            }
            if rest.cache {
                let url_origin = url.origin();
                client.clear_cache(move |own, other| own == partition && other.origin() == url_origin);
            }
        }
    }
    if let Some((_, value)) = headers.iter().find(|(name, _)| name == "strict-transport-security") {
        client.cookies.strict.hear(url, value);
    }
    let response = Response {
        url: url.clone(),
        redirected: false,
        status: answer.status.as_u16(),
        status_text: answer.reason,
        headers,
        body: Vec::new(),
        kind: ResponseKind::Basic,
        referrer: None,
        times: times.clone(),
        before: Vec::new(),
        space: answer.space,
        is_anonymous: false,
        part: Vec::new(),
        rest: None,
    };
    if response.status == 304
        && let (Some(old), Some(key)) = (known, &key)
    {
        answer.body.skip();
        let entry = old.renewed(&response, asked);
        let answer = (
            Response { times: entry.times(times), ..entry.response(url) },
            Content::Whole(entry.body.clone()),
        );
        if let Some(dictionaries) = dictionaries.filter(|_| shows(&answer.0)) {
            dictionaries.add(key, &entry);
        }
        client.cache.store(key.clone(), entry);
        return Ok(answer);
    }
    let codings: Vec<&str> = response
        .headers
        .iter()
        .filter(|(name, _)| name == "content-encoding")
        .map(|(_, value)| value.as_str())
        .collect();
    let is_file = request.files.include(&response);
    // Whoever plays a film stops loading when there is enough.
    if is_file || is_film(request) {
        answer.body.allow_any_size();
    }
    if request.events.is_some() {
        answer.body.allow_anything();
    }
    if !codings.is_empty() && request.method != "HEAD" {
        answer.body.decode(&codings.join(","), offered.as_ref().map(|offered| &offered.dictionary));
    }
    let mut keeping = None;
    if let Some(key) = key {
        if !matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE") {
            forget_changed(client, &key, url, &response);
        } else if request.method == "GET" && mode != CacheMode::NoStore && !is_file {
            if cache::may_be_kept(response.status, &response.headers) {
                let entry = Entry::new(&response, &message.headers, asked);
                keeping = Some(Box::new(Keeping::new(
                    client.cache.clone(),
                    key,
                    entry,
                    answer.body.arrived.clone(),
                    dictionaries.cloned(),
                    turn,
                )));
            } else if response.status < 500 {
                client.cache.remove(key);
            }
        }
    }
    Ok((response, Content::Arriving(Box::new(answer.body), keeping)))
}

/// Whether an answer may be compressed with what the browser has from before, or
/// be used for that later. Nobody on the way may see any of it, and a page could
/// tell something about an answer that it may not read from how large it is:
/// <https://www.rfc-editor.org/rfc/rfc9842#section-9.3>
fn may_share(request: &Request) -> bool {
    let top = request.place.as_ref().and_then(|place| Url::parse(place.top.as_deref()?).ok());
    (request.url.scheme() == "https" || is_local(&request.url))
        && request.client.as_ref().is_none_or(is_trustworthy)
        && top.as_ref().is_none_or(is_trustworthy)
        && !request.way.hides_answer
}

/// How soon something is needed, from 0 to 7:
/// <https://www.rfc-editor.org/rfc/rfc9218#section-4.1>
fn urgency(request: &Request) -> u8 {
    let usual = match request.destination {
        // Nothing shows without these.
        Destination::Document | Destination::Frame | Destination::Iframe | Destination::Style => 1,
        _ if request.mode == Mode::Navigate => 1,
        // Text does not show without its font, which is known late.
        Destination::Font => 1,
        Destination::Script if request.can_wait => 3,
        Destination::Script | Destination::Json | Destination::Text => 2,
        // What scripts ask for themselves.
        Destination::Empty => 2,
        Destination::Image | Destination::Track => 4,
        Destination::Audio | Destination::Video => 5,
        Destination::CompressionDictionary | Destination::Report => 6,
        _ => 3,
    };
    match request.priority {
        Priority::High => usual.min(2) - 1,
        Priority::Low => usual.max(3) + 1,
        Priority::Auto => usual,
    }
}

/// Whether a server wants to know a name and a password.
fn wants_login(status: u16, headers: &HeaderMap) -> bool {
    let is_basic = |value: &HeaderValue| {
        value.as_bytes().windows("basic".len()).any(|part| part.eq_ignore_ascii_case(b"basic"))
    };
    status == 401 && headers.get_all(header::WWW_AUTHENTICATE).iter().any(is_basic)
}

/// What an address says about who asks: <https://www.rfc-editor.org/rfc/rfc7617>
fn password(url: &Url) -> Option<HeaderValue> {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    let mut text = data::percent_decode(url.username().bytes());
    text.push(b':');
    text.extend(data::percent_decode(url.password().unwrap_or("").bytes()));
    let mut value = HeaderValue::try_from(format!("Basic {}", base64::encode(&text))).ok()?;
    value.set_sensitive(true);
    Some(value)
}

fn reads(mode: CacheMode) -> bool {
    !matches!(mode, CacheMode::NoStore | CacheMode::Reload)
}

/// How to use the cache for a request, whose headers may say more about it:
/// <https://fetch.spec.whatwg.org/#http-network-or-cache-fetch>
fn cache_mode(request: &Request, headers: &mut HeaderMap) -> CacheMode {
    let own = [
        header::IF_MODIFIED_SINCE,
        header::IF_NONE_MATCH,
        header::IF_UNMODIFIED_SINCE,
        header::IF_MATCH,
        header::IF_RANGE,
        // Parts are not kept.
        header::RANGE,
    ];
    // Who asks for these wants to see the answer to them.
    let is_own = own.iter().any(|name| headers.contains_key(name));
    let mode = if is_own { CacheMode::NoStore } else { request.cache };
    let mut add = |name, value| {
        headers.entry(name).or_insert(HeaderValue::from_static(value));
    };
    match request.cache {
        CacheMode::NoCache => add(header::CACHE_CONTROL, "max-age=0"),
        CacheMode::NoStore | CacheMode::Reload => {
            add(header::PRAGMA, "no-cache");
            add(header::CACHE_CONTROL, "no-cache");
        }
        _ => {}
    }
    mode
}

/// Asks again about an answer that was used although it is old.
fn renew(
    request: &Request,
    origin: &str,
    access: Option<Access>,
    with_cors: bool,
    distance: Distance,
    client: &Client,
    key: &cache::Key,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    // Nobody waits for this, so it must not slow down others.
    let request = Request {
        cache: CacheMode::NoCache,
        priority: Priority::Low,
        files: Files::Never,
        ..request.clone()
    };
    let (origin, client, key) = (origin.to_owned(), client.clone(), key.clone());
    Box::pin(async move {
        if let Ok((_, mut content)) =
            send(&request, &origin, access.as_ref(), with_cors, distance, &client).await
        {
            while let Ok(Some(_)) = content.next().await {}
        }
        client.cache.end_renewing(&key);
    })
}

fn is_film(request: &Request) -> bool {
    matches!(request.destination, Destination::Audio | Destination::Video)
}

/// What a request changed is not known any more:
/// <https://www.rfc-editor.org/rfc/rfc9111#section-4.4>
fn forget_changed(client: &Client, key: &cache::Key, url: &Url, response: &Response) {
    if !(200..400).contains(&response.status) {
        return;
    }
    let named = ["location", "content-location"];
    let others = named.iter().filter_map(|name| url.join(response.header(name)?).ok());
    for changed in others.filter(|other| other.origin() == url.origin()).chain([url.clone()]) {
        for with_credentials in [true, false] {
            client.cache.remove(cache::Key::new(key.partition.clone(), with_credentials, &changed));
        }
    }
}

/// Each character of a header value is one byte.
fn value_of(text: &str) -> Result<HeaderValue, Error> {
    let bytes: Vec<u8> = text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect();
    HeaderValue::from_bytes(&bytes).map_err(|e| Error::Network(e.to_string()))
}
