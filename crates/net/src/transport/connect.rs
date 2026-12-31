//! Opening connections.

use super::body::Once;
use super::names::Names;
use super::pool::{Key, Shareable};
use super::{network, quic};
use crate::{Distrust, Error};
use hyper::client::conn::{http1, http2};
use hyper::upgrade::Upgraded;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::client::{Resumption, verify_server_name};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::server::ParsedCertificate;
use rustls::{ClientConfig, RootCertStore};
use socket2::{SockRef, TcpKeepalive};
use std::future::poll_fn;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// How long one address has before the next one is tried as well:
/// <https://www.rfc-editor.org/rfc/rfc8305#section-5>
const HEAD_START: Duration = Duration::from_millis(250);
const PATIENCE: Duration = Duration::from_secs(30);
/// How long all addresses of a server may stay silent while others answer. By
/// then, each was asked several times.
const SILENCE: Duration = Duration::from_secs(10);
/// How long a connection may be silent before the other side is asked whether it
/// is still there.
const PROBE: Duration = Duration::from_secs(45);
/// The same once it did not answer. Systems ask up to ten times before they give
/// up, and streams of messages only start again after that.
const PROBE_AGAIN: Duration = Duration::from_secs(5);

/// How much may be on its way at once: for one answer, and for all of a
/// connection. Less would slow down connections that are fast but long.
pub const STREAM_WINDOW: u32 = 6 << 20;
pub const CONNECTION_WINDOW: u32 = 15 << 20;

pub enum Opened {
    Http1(http1::SendRequest<Once>),
    Many(Shareable),
}

static TRUSTED: OnceLock<(CertificateDer<'static>, Vec<String>)> = OnceLock::new();

/// Trusts only servers with this certificate (in DER form), or with one that
/// it signed, for tests with a server of their own. Has to come before the
/// first request of the process.
///
/// The hosts with these names are on this machine then.
pub fn trust_only(certificate: &[u8], names: Vec<String>) {
    let _ = TRUSTED.set((CertificateDer::from(certificate.to_vec()), names));
}

/// Whether a host is always this machine: names below `localhost`, by
/// <https://www.rfc-editor.org/rfc/rfc6761#section-6.3>, and those of tests.
pub fn is_here(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    host.ends_with(".localhost")
        || TRUSTED.get().is_some_and(|(_, names)| names.iter().any(|name| name == host))
}

/// Settings for encrypted connections, with a memory of its own of servers
/// that were seen before, which could recognize the user by it.
#[derive(Clone)]
pub struct Encryption {
    streams: Arc<ClientConfig>,
    /// The same for what only works over HTTP/1.1.
    pub simple: Arc<ClientConfig>,
    packets: Option<quinn::ClientConfig>,
}

pub fn encryption() -> Encryption {
    static BASE: OnceLock<ClientConfig> = OnceLock::new();
    let base = BASE.get_or_init(|| {
        let mut roots = RootCertStore::empty();
        match TRUSTED.get() {
            Some((trusted, _)) => _ = roots.add(trusted.clone()),
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the provider has the versions of the protocol")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        config
    });
    let mut config = base.clone();
    config.resumption = Resumption::in_memory_sessions(64);
    let mut simple = config.clone();
    simple.alpn_protocols = vec![b"http/1.1".to_vec()];
    Encryption { packets: quic::encryption(&config), streams: Arc::new(config), simple: Arc::new(simple) }
}

/// Opens a connection, unless `find` knows one that also leads to one of the
/// addresses. `offered` is a port where the server also speaks HTTP/3. Returns
/// as well whether that was a lie.
pub async fn connect(
    names: &Names,
    key: &Key,
    encryption: Encryption,
    offered: Option<u16>,
    find: impl Fn(&[SocketAddr]) -> Option<Shareable>,
) -> Result<(Opened, bool), Error> {
    let addresses = names.find(key).await?;
    if let Some(shared) = find(&addresses) {
        return Ok((Opened::Many(shared), false));
    }
    let usual = open(names, key, &addresses, encryption.streams);
    let Some((port, config)) = offered.zip(encryption.packets) else { return Ok((usual.await?, false)) };
    let mut better = std::pin::pin!(quic::connect(&addresses, port, key, config));
    match timeout(quic::HEAD_START, &mut better).await {
        Ok(Ok(shareable)) => return Ok((Opened::Many(shareable), false)),
        Ok(Err(_)) => return Ok((usual.await?, true)),
        Err(_) => {}
    }
    // Whichever comes first.
    let mut usual = std::pin::pin!(usual);
    let first = poll_fn(|cx| match better.as_mut().poll(cx) {
        Poll::Ready(opened) => Poll::Ready(Ok(opened)),
        Poll::Pending => usual.as_mut().poll(cx).map(Err),
    });
    match first.await {
        Ok(Ok(shareable)) => Ok((Opened::Many(shareable), false)),
        Ok(Err(_)) => Ok((usual.await?, true)),
        Err(Ok(opened)) => Ok((opened, true)),
        Err(Err(_)) => Ok((Opened::Many(better.await?), false)),
    }
}

async fn open(
    names: &Names,
    key: &Key,
    addresses: &[SocketAddr],
    encryption: Arc<ClientConfig>,
) -> Result<Opened, Error> {
    let open = async {
        let (wire, address) = dial(names, key, addresses, encryption).await?;
        let Wire::Secure(stream) = wire else { return greet(wire).await };
        let (_, session) = stream.get_ref();
        if session.alpn_protocol() != Some(b"h2") {
            return greet(stream).await;
        }
        let certificate = session.peer_certificates().and_then(|all| all.first()).cloned();
        greet_multiplexed(stream, address, certificate).await
    };
    timeout(PATIENCE, open).await.map_err(|_| Error::Network("the server cannot be reached".into()))?
}

/// A connection to a server on which nothing was said yet.
pub enum Wire {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
    /// A stream within a connection that others use too.
    Within(Box<TokioIo<Upgraded>>),
}

/// Opens one, and tells to which address.
pub async fn dial(
    names: &Names,
    key: &Key,
    addresses: &[SocketAddr],
    encryption: Arc<ClientConfig>,
) -> Result<(Wire, IpAddr), Error> {
    let stream =
        race(addresses, TcpStream::connect).await.map_err(network).inspect_err(|_| names.forget(key))?;
    let address = stream.peer_addr().map_err(network)?.ip();
    names.prefer(key, address);
    let _ = stream.set_nodelay(true);
    // Otherwise nobody may ever notice that a server is gone that only sends.
    let probes = TcpKeepalive::new().with_time(PROBE).with_interval(PROBE_AGAIN);
    let _ = SockRef::from(&stream).set_tcp_keepalive(&probes);
    if !key.is_secure {
        return Ok((Wire::Plain(stream), address));
    }
    let name = ServerName::try_from(key.host.clone()).map_err(network)?;
    let stream = TlsConnector::from(encryption).connect(name, stream).await.map_err(insecure)?;
    Ok((Wire::Secure(stream.into()), address))
}

/// Finds out why there is no encrypted connection.
fn insecure(error: io::Error) -> Error {
    use rustls::{AlertDescription as Alert, CertificateError as Certificate, Error as Encryption};
    let why = match error.get_ref().and_then(|inner| inner.downcast_ref()) {
        Some(Encryption::InvalidCertificate(certificate)) => match certificate {
            Certificate::Expired | Certificate::ExpiredContext { .. } => Distrust::Expired,
            Certificate::NotValidYet | Certificate::NotValidYetContext { .. } => Distrust::NotYetValid,
            Certificate::NotValidForName | Certificate::NotValidForNameContext { .. } => Distrust::WrongName,
            // With the wrong signature, only the name is that of someone trusted.
            Certificate::UnknownIssuer | Certificate::BadSignature => Distrust::UnknownIssuer,
            Certificate::Revoked => Distrust::Revoked,
            // This is what those are that servers have signed themselves.
            Certificate::Other(other) if other.to_string().contains("CaUsedAsEndEntity") => {
                Distrust::UnknownIssuer
            }
            _ => Distrust::Other,
        },
        Some(
            Encryption::PeerIncompatible(_)
            | Encryption::AlertReceived(
                Alert::ProtocolVersion | Alert::HandshakeFailure | Alert::InsufficientSecurity,
            ),
        ) => Distrust::OldEncryption,
        Some(_) => Distrust::Other,
        // The connection was lost, which says nothing about the server.
        None => return network(error),
    };
    match network(error) {
        Error::Network(text) => Error::Insecure(why, text),
        error => error,
    }
}

/// Connects to whichever address answers first:
/// <https://www.rfc-editor.org/rfc/rfc8305>
///
/// The best one gets a second chance in the end, as the first packet may be
/// lost, which systems notice only after a second.
async fn race<C: Send + 'static, F: Future<Output = std::io::Result<C>> + Send + 'static>(
    addresses: &[SocketAddr],
    connect: impl Fn(SocketAddr) -> F,
) -> std::io::Result<C> {
    /// When any server last answered.
    static HEARD: Mutex<Option<Instant>> = Mutex::new(None);
    let heard = || HEARD.lock().unwrap_or_else(PoisonError::into_inner);
    let start = Instant::now();
    let mut attempts = JoinSet::new();
    let (mut left, mut second_chance) = (addresses.iter().copied(), addresses.first().copied());
    let mut failure = std::io::Error::from(std::io::ErrorKind::AddrNotAvailable);
    loop {
        let next = left.next().or_else(|| second_chance.take_if(|_| !attempts.is_empty()));
        if let Some(address) = next {
            attempts.spawn(connect(address));
        }
        let head_start = if next.is_some() { HEAD_START } else { SILENCE };
        match timeout(head_start, attempts.join_next()).await {
            Ok(Some(Ok(Ok(stream)))) => {
                *heard() = Some(Instant::now());
                return Ok(stream);
            }
            Ok(Some(Ok(Err(error)))) => failure = error,
            Ok(Some(Err(error))) => failure = std::io::Error::other(error),
            Ok(None) if next.is_none() => return Err(failure),
            // Without any, it is the network that is gone, perhaps not for long.
            Err(_) if next.is_none() && heard().is_some_and(|heard| heard > start) => {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Ok(None) | Err(_) => {}
        }
    }
}

async fn greet(stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Result<Opened, Error> {
    let mut builder = http1::Builder::new();
    builder
        .title_case_headers(true)
        .max_headers(500)
        .allow_obsolete_multiline_headers_in_responses(true)
        .ignore_invalid_headers_in_responses(true);
    let (sender, connection) = builder.handshake(TokioIo::new(stream)).await.map_err(network)?;
    // Whoever sent a request hears about errors.
    tokio::spawn(async move { drop(connection.await) });
    Ok(Opened::Http1(sender))
}

async fn greet_multiplexed(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    address: IpAddr,
    certificate: Option<CertificateDer<'static>>,
) -> Result<Opened, Error> {
    let mut builder = http2::Builder::new(TokioExecutor::new());
    builder
        .timer(TokioTimer::new())
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .header_table_size(64 << 10)
        .max_header_list_size(256 << 10)
        // Notices when the network is gone, but leaves idle devices asleep. On
        // a slow network, answers wait behind what is still arriving.
        .keep_alive_interval(Duration::from_secs(15))
        .keep_alive_timeout(Duration::from_secs(45));
    let (sender, connection) = builder.handshake(TokioIo::new(stream)).await.map_err(network)?;
    let connection = Arc::new(Mutex::new(connection));
    let polled = connection.clone();
    // Another task reads the settings of the server, and does not wake this one, so
    // what they say has to be asked for.
    let has_tunnels = move || lock(&connection).is_extended_connect_protocol_enabled();
    tokio::spawn(poll_fn(move |cx| Pin::new(&mut *lock(&polled)).poll(cx).map(drop)));
    let mut shareable = Shareable::new(sender.into(), address, certificate);
    shareable.has_tunnels = Arc::new(has_tunnels);
    Ok(Opened::Many(shareable))
}

fn lock<T>(connection: &Mutex<T>) -> MutexGuard<'_, T> {
    connection.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a certificate is also one for another name.
pub fn is_certified(certificate: &CertificateDer<'_>, host: &str) -> bool {
    let name = ServerName::try_from(host);
    let certificate = ParsedCertificate::try_from(certificate);
    certificate
        .is_ok_and(|certificate| name.is_ok_and(|name| verify_server_name(&certificate, &name).is_ok()))
}

macro_rules! either {
    ($this:expr, $stream:ident => $do:expr) => {
        match $this.get_mut() {
            Wire::Plain($stream) => $do,
            Wire::Secure($stream) => $do,
            Wire::Within($stream) => $do,
        }
    };
}

/// How much of a message goes into a connection that others use too at once.
const MAX_PIECE: usize = 1 << 14;

impl AsyncRead for Wire {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_read(cx, buffer))
    }
}

impl AsyncWrite for Wire {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        // These would take all at once, whether the server has room for it or not.
        let is_within = matches!(&*self, Self::Within(_));
        let bytes = if is_within { &bytes[..bytes.len().min(MAX_PIECE)] } else { bytes };
        either!(self, stream => Pin::new(stream).poll_write(cx, bytes))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_shutdown(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A stream of messages can be silent for hours, and nobody would notice.
    #[test]
    fn systems_ask_silent_servers_whether_they_are_there() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = url::Url::parse(&format!("http://{address}/")).unwrap();
        let key = Key::new(&url, Default::default()).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dialed = runtime.block_on(dial(&Names::default(), &key, &[address], encryption().streams));
        let Ok((Wire::Plain(stream), _)) = dialed else { panic!("there is a connection") };
        let socket = SockRef::from(&stream);
        assert!(socket.keepalive().unwrap());
        assert_eq!(socket.tcp_keepalive_time().unwrap(), PROBE);
        assert_eq!(socket.tcp_keepalive_interval().unwrap(), PROBE_AGAIN);
        // Systems ask up to ten times.
        assert!(PROBE + PROBE_AGAIN * 10 < Duration::from_secs(120));
    }

    #[test]
    fn a_lost_packet_costs_little() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let addresses = [SocketAddr::from(([192, 0, 2, 1], 443))];
        let asked = Arc::new(AtomicUsize::new(0));
        let connect = |answered: usize| {
            let asked = asked.clone();
            move |_| {
                let count = asked.fetch_add(1, Ordering::SeqCst);
                async move { if count == answered { Ok(count) } else { std::future::pending().await } }
            }
        };
        let start = Instant::now();
        assert_eq!(runtime.block_on(race(&addresses, connect(1))).unwrap(), 1);
        assert!(start.elapsed() < HEAD_START * 3);
        // Who refuses is not asked again.
        let refuse = |_| {
            asked.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), _>(std::io::ErrorKind::ConnectionRefused.into()) }
        };
        assert!(runtime.block_on(race(&addresses, refuse)).is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }
}
