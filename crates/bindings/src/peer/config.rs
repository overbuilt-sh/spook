//! What a page says about how to connect: <https://w3c.github.io/webrtc-pc/#rtcconfiguration-dictionary>

use super::certificate::Own;
use super::{small, word};
use crate::indexed_db::one_or_many;
use crate::webidl::Cx;
use spook_js::{JsResult, ObjectId, Value};
use spook_net::ports::{self, Protocol};
use url::Host;

/// <https://www.rfc-editor.org/rfc/rfc8489#section-14.3>
const LONGEST_NAME: usize = 509;

#[derive(Clone)]
struct Server {
    urls: Vec<String>,
    places: Vec<Place>,
    username: Option<String>,
    credential: Option<String>,
}

/// What an address of a server says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    is_turn: bool,
    is_secret: bool,
    is_tcp: bool,
    host: String,
    port: u16,
}

#[derive(Clone)]
pub struct Config {
    servers: Vec<Server>,
    pub policy: &'static str,
    bundles: &'static str,
    /// Objects, which whoever has this has to keep.
    pub certificates: Vec<Value>,
    pool: u16,
}

/// <https://www.rfc-editor.org/rfc/rfc7064>, <https://www.rfc-editor.org/rfc/rfc7065>
fn read_url(text: &str) -> Option<Place> {
    let (scheme, rest) = text.split_once(':')?;
    let (is_turn, is_secret) = match scheme.to_ascii_lowercase().as_str() {
        "stun" => (false, false),
        "stuns" => (false, true),
        "turn" => (true, false),
        "turns" => (true, true),
        _ => return None,
    };
    let (place, query) = rest.split_once('?').map_or((rest, None), |(place, query)| (place, Some(query)));
    if query.is_some_and(|query| !is_turn || !matches!(query, "transport=udp" | "transport=tcp")) {
        return None;
    }
    let (host, port) = match place.rfind(']') {
        Some(end) => {
            let (host, port) = place.split_at(end + 1);
            (host, if port.is_empty() { None } else { Some(port.strip_prefix(':')?) })
        }
        None => place.split_once(':').map_or((place, None), |(host, port)| (host, Some(port))),
    };
    let port = match port {
        Some(port) => port.bytes().all(|it| it.is_ascii_digit()).then(|| port.parse().ok())??,
        None if is_secret => 5349,
        None => 3478,
    };
    let host = match Host::parse(host).ok()? {
        Host::Domain(name) => name,
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    let is_tcp = query.map_or(is_turn && is_secret, |query| query == "transport=tcp");
    Some(Place { is_turn, is_secret, is_tcp, host, port })
}

fn read_server(cx: &mut Cx, value: Value) -> JsResult<Server> {
    let Value::Object(_) = value else { return cx.type_error("A server is not an object") };
    let dict = cx.to_dict(value)?;
    let credential = cx.member_string(dict, "credential")?;
    let Some(urls) = cx.member(dict, "urls")? else { return cx.type_error("A server has no urls") };
    let urls = one_or_many(cx, urls)?.map_or_else(|urls| urls, |url| vec![url]);
    let urls: Vec<String> = urls.iter().map(|url| String::from_utf16_lossy(url)).collect();
    let username = cx.member_string(dict, "username")?;
    let places: Option<Vec<Place>> = urls.iter().map(|url| read_url(url)).collect();
    let Some(places) = places.filter(|places| !places.is_empty()) else {
        return cx.throw("SyntaxError", "This is no address of a STUN or TURN server");
    };
    if places.iter().any(|place| place.is_turn) {
        if username.is_none() || credential.as_ref().is_none_or(String::is_empty) {
            return cx.throw("InvalidAccessError", "TURN servers need a username and a credential");
        }
        if username.as_ref().is_some_and(|name| name.len() > LONGEST_NAME) {
            return cx.throw("InvalidAccessError", "The username is too long");
        }
    }
    Ok(Server { urls, places, username, credential })
}

fn objects(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult<Option<Vec<Value>>> {
    let Some(list) = cx.member(dict, name)? else { return Ok(None) };
    if !list.is_object() {
        return cx.type_error(&format!("The member '{name}' is not a list"));
    }
    let values = cx.vm.values_of(list)?;
    cx.hold(&values);
    Ok(Some(values))
}

impl Config {
    /// Reads one. `before` is the one that it takes the place of.
    pub fn read(cx: &mut Cx, value: Value, before: Option<(&Self, bool)>) -> JsResult<Self> {
        let dict = cx.to_dict(value)?;
        let bundles = word(cx, dict, "bundlePolicy", &["balanced", "max-compat", "max-bundle"])?;
        let certificates = objects(cx, dict, "certificates")?;
        let pool = small(cx, dict, "iceCandidatePoolSize", 255)?.unwrap_or(0);
        let mut servers = Vec::new();
        for server in objects(cx, dict, "iceServers")?.unwrap_or_default() {
            servers.push(read_server(cx, server)?);
        }
        let policy = word(cx, dict, "iceTransportPolicy", &["relay", "all"])?.unwrap_or("all");
        word(cx, dict, "rtcpMuxPolicy", &["require"])?;
        let bundles = bundles.unwrap_or("balanced");
        for certificate in certificates.iter().flatten() {
            let Some(own) = cx.state_of::<Own>(*certificate) else {
                return cx.type_error("This is no certificate");
            };
            if own.is_over() && before.is_none() {
                return cx.throw("InvalidAccessError", "The certificate is not good anymore");
            }
        }
        let mut certificates = certificates.unwrap_or_default();
        if let Some((before, has_gathered)) = before {
            if !certificates.is_empty() && certificates != before.certificates {
                return cx.throw("InvalidModificationError", "The certificates cannot change");
            }
            if bundles != before.bundles {
                return cx.throw("InvalidModificationError", "The bundlePolicy cannot change");
            }
            if pool != before.pool && has_gathered {
                return cx.throw("InvalidModificationError", "The iceCandidatePoolSize cannot change now");
            }
            certificates.clone_from(&before.certificates);
        }
        Ok(Self { servers, policy, bundles, certificates, pool })
    }

    /// The servers to ask. Encrypted packets to them are not there yet.
    pub fn all_servers(&self) -> Vec<ports::Server> {
        let of = |server: &Server| -> Vec<ports::Server> {
            let all = server.urls.iter().zip(&server.places);
            let all = all.filter_map(|(url, place)| {
                let protocol = match (place.is_secret, place.is_tcp) {
                    (false, false) => Protocol::Udp,
                    (false, true) => Protocol::Tcp,
                    (true, true) => Protocol::Tls,
                    (true, false) => return None,
                };
                let turn = place.is_turn.then(|| ports::Turn {
                    protocol,
                    username: server.username.clone().unwrap_or_default(),
                    password: server.credential.clone().unwrap_or_default(),
                });
                Some(ports::Server { url: url.clone(), host: place.host.clone(), port: place.port, turn })
            });
            all.collect()
        };
        self.servers.iter().flat_map(of).collect()
    }

    /// `getConfiguration()`
    pub fn show(&self, cx: &mut Cx) -> JsResult {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        let mut servers = Vec::new();
        for server in &self.servers {
            let shown = cx.vm.new_object();
            cx.hold(&[shown.into()]);
            let mut urls = Vec::new();
            for url in &server.urls {
                urls.push(cx.new_string(url)?);
                cx.hold(&urls);
            }
            let urls = cx.vm.new_array(urls);
            cx.put(shown, "urls", urls.into());
            for (name, text) in [("username", &server.username), ("credential", &server.credential)] {
                if let Some(text) = text {
                    let text = cx.new_string(text)?;
                    cx.put(shown, name, text);
                }
            }
            servers.push(shown.into());
        }
        let servers = cx.vm.new_array(servers);
        cx.put(object, "iceServers", servers.into());
        let words = [
            ("iceTransportPolicy", self.policy),
            ("bundlePolicy", self.bundles),
            ("rtcpMuxPolicy", "require"),
        ];
        for (name, word) in words {
            let word = cx.new_string(word)?;
            cx.put(object, name, word);
        }
        let certificates = cx.vm.new_array(self.certificates.clone());
        cx.put(object, "certificates", certificates.into());
        cx.put(object, "iceCandidatePoolSize", u32::from(self.pool).into());
        Ok(object.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_servers_are_read() {
        let read = |text: &str| read_url(text).map(|it| (it.is_turn, it.is_secret, it.host, it.port));
        assert_eq!(read("stun:a.example"), Some((false, false, "a.example".to_owned(), 3478)));
        assert_eq!(read("TURNS:a.example?transport=tcp"), Some((true, true, "a.example".to_owned(), 5349)));
        assert_eq!(read("turn:[2001:db8::1]:99"), Some((true, false, "2001:db8::1".to_owned(), 99)));
        assert_eq!(read("stun:192.0.2.1:7"), Some((false, false, "192.0.2.1".to_owned(), 7)));
        let over_tcp = |text: &str| read_url(text).unwrap().is_tcp;
        assert!(over_tcp("turns:a.example") && over_tcp("turn:a.example?transport=tcp"));
        assert!(!over_tcp("turn:a.example") && !over_tcp("turns:a.example?transport=udp"));
        for bad in [
            "",
            "a.example",
            "http://a.example",
            "stun:",
            "stun://a.example",
            "stun:a.example:x",
            "stun:a.example:+1",
            "stun:a.example:99999",
            "stun:a.example?transport=udp",
            "turn:a.example?transport=x",
            "turn:[::1]9",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
