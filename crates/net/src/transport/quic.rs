//! HTTP/3, with servers that offer it: <https://www.rfc-editor.org/rfc/rfc9114>
//!
//! Everything about it is in here, so that it can go again if `h3`, which is
//! young, turns out to be a burden.

use super::body::Once;
use super::connect::{CONNECTION_WINDOW, STREAM_WINDOW};
use super::network;
use super::pool::{Key, Shareable};
use crate::Error;
use h3::client::{RequestStream, SendRequest};
use h3_quinn::{BidiStream, OpenStreams};
use hyper::body::{Buf, Bytes};
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Endpoint, IdleTimeout, TransportConfig, VarInt};
use rustls::pki_types::CertificateDer;
use std::collections::HashMap;
use std::future::poll_fn;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

/// How long a server may take before the usual way is tried as well. Some
/// networks drop everything that is not TCP.
pub const HEAD_START: Duration = Duration::from_millis(200);
/// How long it is not tried again after it failed.
const REST: Duration = Duration::from_secs(300);
const PATIENCE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(90);
const MAX_KNOWN: usize = 1000;

/// Settings for one group of requests, which includes its memory of servers.
pub fn encryption(base: &rustls::ClientConfig) -> Option<ClientConfig> {
    let mut config = base.clone();
    config.alpn_protocols = vec![b"h3".to_vec()];
    config.resumption = rustls::client::Resumption::in_memory_sessions(64);
    let mut transport = TransportConfig::default();
    transport
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .receive_window(VarInt::from_u32(CONNECTION_WINDOW))
        .max_idle_timeout(IdleTimeout::try_from(IDLE).ok())
        // A server has nothing to ask us.
        .max_concurrent_bidi_streams(VarInt::from_u32(0));
    let mut config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(config).ok()?));
    config.transport_config(Arc::new(transport));
    Some(config)
}

/// Which servers offer this, and at which port:
/// <https://www.rfc-editor.org/rfc/rfc7838>
#[derive(Default)]
pub struct Offers(HashMap<Key, Offer>);

struct Offer {
    port: u16,
    end: Instant,
    broken_until: Option<Instant>,
}

impl Offers {
    /// Takes in an `Alt-Svc` header. Offers to go to another host are left
    /// alone, as anyone who can add a header could send all requests there.
    pub fn read(&mut self, key: &Key, header: &str) {
        if header.trim() == "clear" {
            self.0.remove(key);
            return;
        }
        let found = header.split(',').find_map(|offer| {
            let mut fields = offer.split(';').map(str::trim);
            let port = fields.next()?.strip_prefix("h3=\":")?.strip_suffix('"')?.parse().ok()?;
            let age = fields.find_map(|field| field.strip_prefix("ma=")?.trim_matches('"').parse().ok());
            Some((port, Duration::from_secs(age.unwrap_or(24 * 60 * 60).min(30 * 24 * 60 * 60))))
        });
        let Some((port, age)) = found else { return };
        let now = Instant::now();
        if self.0.len() >= MAX_KNOWN {
            self.0.retain(|_, offer| offer.end > now);
        }
        if self.0.len() < MAX_KNOWN || self.0.contains_key(key) {
            let broken_until = self.0.get(key).and_then(|offer| offer.broken_until);
            self.0.insert(key.clone(), Offer { port, end: now + age, broken_until });
        }
    }

    pub fn port(&self, key: &Key) -> Option<u16> {
        let now = Instant::now();
        let offer = self.0.get(key)?;
        let is_usable = offer.end > now && offer.broken_until.is_none_or(|until| until < now);
        is_usable.then_some(offer.port)
    }

    pub fn is_broken(&mut self, key: &Key) {
        if let Some(offer) = self.0.get_mut(key) {
            offer.broken_until = Some(Instant::now() + REST);
        }
    }
}

/// Sends requests on one connection.
#[derive(Clone)]
pub struct Sender {
    requests: SendRequest<OpenStreams, Bytes>,
    connection: quinn::Connection,
}

/// What arrives as the answer to one.
pub struct Incoming(RequestStream<BidiStream<Bytes>, Bytes>);

pub async fn connect(
    addresses: &[SocketAddr],
    port: u16,
    key: &Key,
    config: ClientConfig,
) -> Result<Shareable, Error> {
    let mut failure = Error::Network("the server has no address".into());
    for address in addresses {
        // A socket for each, as servers could recognize the user by a shared one.
        let own: SocketAddr = match address {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let open = async {
            let endpoint = Endpoint::client(own).map_err(network)?;
            let target = SocketAddr::new(address.ip(), port);
            let connecting = endpoint.connect_with(config.clone(), target, &key.host).map_err(network)?;
            let connection = connecting.await.map_err(network)?;
            let certificates = connection
                .peer_identity()
                .and_then(|all| all.downcast::<Vec<CertificateDer<'static>>>().ok());
            let certificate = certificates.and_then(|all| all.first().cloned());
            let (mut driver, requests) = h3::client::builder()
                .max_field_section_size(256 << 10)
                .build(h3_quinn::Connection::new(connection.clone()))
                .await
                .map_err(network)?;
            tokio::spawn(async move { driver.wait_idle().await });
            Ok(Shareable::new(Sender { requests, connection }.into(), address.ip(), certificate))
        };
        match tokio::time::timeout(PATIENCE, open).await {
            Ok(Ok(shareable)) => return Ok(shareable),
            Ok(Err(error)) => failure = error,
            Err(_) => failure = Error::Network("the server cannot be reached".into()),
        }
    }
    Err(failure)
}

impl Sender {
    pub fn is_closed(&self) -> bool {
        self.connection.close_reason().is_some()
    }

    /// Sends a request. If that fails, this also tells whether the server
    /// cannot have seen it.
    pub async fn send(
        &mut self,
        request: hyper::Request<Once>,
    ) -> Result<hyper::Response<Incoming>, (bool, Error)> {
        let (parts, mut body) = request.into_parts();
        let request = hyper::Request::from_parts(parts, ());
        let mut stream = self.requests.send_request(request).await.map_err(|e| (true, network(e)))?;
        let answer = async {
            while let Some(bytes) = poll_fn(|cx| body.poll_piece(cx)).await {
                // Without the rest, dropping the stream tells the server.
                stream.send_data(bytes.map_err(network)?).await.map_err(network)?;
            }
            stream.finish().await.map_err(network)?;
            loop {
                let answer = stream.recv_response().await.map_err(network)?;
                // Others come before the real one.
                if !answer.status().is_informational() {
                    return Ok(answer.map(|()| Incoming(stream)));
                }
            }
        };
        answer.await.map_err(|error: Error| (false, error))
    }
}

impl Incoming {
    pub fn poll_data(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Error>>> {
        Poll::Ready(match ready!(self.0.poll_recv_data(cx)) {
            Ok(Some(mut data)) => Some(Ok(data.copy_to_bytes(data.remaining()))),
            Ok(None) => None,
            Err(error) => Some(Err(network(error))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;
    use crate::transport::Group;

    #[test]
    fn offers_are_read() {
        let key = Key::new(&Url::parse("https://a.org/").unwrap(), Group::default()).unwrap();
        let after = |headers: &[&str]| {
            let mut offers = Offers::default();
            headers.iter().for_each(|header| offers.read(&key, header));
            offers.port(&key)
        };
        assert_eq!(after(&["h2=\":443\", h3=\":8443\"; ma=100; persist=1"]), Some(8443));
        assert_eq!(after(&["h3=\":443\"", "clear"]), None);
        assert_eq!(after(&["h3=\":443\"; ma=0"]), None);
        assert_eq!(after(&["h3=\"other.org:443\""]), None);
        assert_eq!(after(&["h3-29=\":443\""]), None);
        let mut offers = Offers::default();
        offers.read(&key, "h3=\":443\"");
        offers.is_broken(&key);
        offers.read(&key, "h3=\":443\"");
        assert_eq!(offers.port(&key), None);
    }
}
