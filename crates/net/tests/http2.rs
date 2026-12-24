//! Loading over encrypted connections that carry many requests at once.
//!
//! What to trust is decided once for a process, so all of this shares one
//! certificate.

use hyper::body::{Bytes, Frame, Incoming};
use hyper::ext::Protocol;
use hyper::service::service_fn;
use hyper::{Method, Request as Asked, Response as Answer, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use spook_net::policies::Space;
use spook_net::{
    Client, Credentials, Distrust, Error, Limits, Message, News, Place, Request, Socket, Url, trust_only,
};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

struct Text(Option<&'static str>);

impl hyper::body::Body for Text {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(self.0.take().map(|text| Ok(Frame::data(text.into()))))
    }
}

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    resumed: AtomicUsize,
    /// The connection and the host of each request.
    requests: Mutex<Vec<(usize, String)>>,
}

/// The certificate is one for these names.
const NAMES: [&str; 2] = ["a.localhost", "b.localhost"];

fn settings() -> Arc<ServerConfig> {
    static CONFIG: OnceLock<Arc<ServerConfig>> = OnceLock::new();
    let make = || {
        let made = rcgen::generate_simple_self_signed(NAMES.map(str::to_owned)).unwrap();
        let certificate = made.cert.der().to_vec();
        trust_only(&certificate, Vec::new());
        let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(certificate)], key.into())
            .unwrap();
        config.alpn_protocols = vec![b"h2".to_vec()];
        Arc::new(config)
    };
    CONFIG.get_or_init(make).clone()
}

/// Starts a server that waits a little before each answer. It refuses requests
/// for `refused` on connections that were opened for something else.
fn serve(refused: Option<&'static str>) -> (u16, Arc<Seen>) {
    let config = settings();
    let seen = Arc::new(Seen::default());
    let noted = seen.clone();
    let (sender, port) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build();
        runtime.unwrap().block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            sender.send(listener.local_addr().unwrap().port()).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (acceptor, noted) = (TlsAcceptor::from(config.clone()), noted.clone());
                tokio::spawn(async move {
                    let Ok(stream) = acceptor.accept(stream).await else { return };
                    let id = noted.connections.fetch_add(1, Ordering::SeqCst);
                    let session = stream.get_ref().1;
                    let own = session.server_name().unwrap_or("").to_owned();
                    if session.handshake_kind() == Some(rustls::HandshakeKind::Resumed) {
                        noted.resumed.fetch_add(1, Ordering::SeqCst);
                    }
                    let service = service_fn(|mut request: Asked<Incoming>| {
                        let host = request.uri().host().unwrap_or("").to_owned();
                        noted.requests.lock().unwrap().push((id, host.clone()));
                        let is_refused = refused == Some(host.as_str()) && own != host;
                        async move {
                            if request.method() == Method::CONNECT {
                                assert_eq!(
                                    request.extensions().get(),
                                    Some(&Protocol::from_static("websocket"))
                                );
                                let stream = hyper::upgrade::on(&mut request);
                                tokio::spawn(async move {
                                    // A message, and goodbye.
                                    let mut stream = TokioIo::new(stream.await.unwrap());
                                    stream.write_all(b"\x81\x02hi\x88\x02\x03\xe8").await.unwrap();
                                    let mut rest = Vec::new();
                                    stream.read_to_end(&mut rest).await
                                });
                                return Ok(Answer::new(Text(None)));
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            let mut answer = Answer::new(Text(Some("hello")));
                            if is_refused {
                                *answer.status_mut() = StatusCode::MISDIRECTED_REQUEST;
                            }
                            Ok::<_, Infallible>(answer)
                        }
                    });
                    let mut server = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
                    server.enable_connect_protocol();
                    let _ = server.serve_connection(TokioIo::new(stream), service).await;
                });
            }
        });
    });
    (port.recv().unwrap(), seen)
}

fn url(host: &str, port: u16) -> Url {
    Url::parse(&format!("https://{host}:{port}/")).unwrap()
}

fn page() -> Url {
    Url::parse("https://page.example/").unwrap()
}

fn get(client: &Client, host: &str, port: u16) -> u16 {
    let response = client.fetch(&Request::get(url(host, port), page())).unwrap();
    assert!(response.status != 200 || response.body == b"hello");
    response.status
}

#[test]
fn many_requests_share_a_connection() {
    let (port, seen) = serve(None);
    let client = Client::default();
    std::thread::scope(|scope| {
        for _ in 0..30 {
            scope.spawn(|| assert_eq!(get(&client, "a.localhost", port), 200));
        }
    });
    assert_eq!(seen.requests.lock().unwrap().len(), 30);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
}

#[test]
fn a_connection_also_serves_other_names_of_the_certificate() {
    let (port, seen) = serve(None);
    let client = Client::default();
    assert_eq!(get(&client, "a.localhost", port), 200);
    assert_eq!(get(&client, "b.localhost", port), 200);
    let hosts: Vec<_> = seen.requests.lock().unwrap().clone();
    assert_eq!(hosts, [(0, "a.localhost".to_owned()), (0, "b.localhost".to_owned())]);
    // This name has no certificate, wherever it leads.
    let other = client.fetch(&Request::get(url("c.localhost", port), page()));
    assert!(matches!(other, Err(Error::Insecure(Distrust::WrongName, _))));
}

#[test]
fn a_server_can_refuse_to_share() {
    let (port, seen) = serve(Some("b.localhost"));
    let client = Client::default();
    assert_eq!(get(&client, "a.localhost", port), 200);
    assert_eq!(get(&client, "b.localhost", port), 200);
    assert_eq!(get(&client, "b.localhost", port), 200);
    let connections: Vec<usize> = seen.requests.lock().unwrap().iter().map(|(id, _)| *id).collect();
    assert_eq!(connections, [0, 0, 1, 1]);
}

#[test]
fn sites_and_credentials_do_not_share() {
    let (port, seen) = serve(None);
    let client = Client::default();
    let own = Request::get(url("a.localhost", port), page());
    client.fetch(&own).unwrap();
    client.fetch(&Request { credentials: Credentials::Omit, ..own.clone() }).unwrap();
    client.fetch(&Request { client: Url::parse("https://other.example/").ok(), ..own }).unwrap();
    assert_eq!(seen.connections.load(Ordering::SeqCst), 3);
    // Nor can the server recognize a session.
    assert_eq!(seen.resumed.load(Ordering::SeqCst), 0);
}

#[test]
fn an_early_connection_is_used() {
    let (port, seen) = serve(None);
    let client = Client::default();
    client.preconnect(&url("a.localhost", port), Some(&Place::top(&page())), true, Space::Loopback);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while seen.connections.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(get(&client, "a.localhost", port), 200);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
}

#[test]
fn sockets_share_connections_with_requests() {
    let (port, seen) = serve(None);
    let client = Client::default();
    let place = Some(Place::top(&page()));
    let own = Request { place, ..Request::get(url("a.localhost", port), page()) };
    client.fetch(&own).unwrap();
    let mut address = own.url.clone();
    address.set_scheme("wss").unwrap();
    let (sender, news) = std::sync::mpsc::channel();
    let tell = move |news| drop(sender.send(news));
    let request = Request { url: address, ..own };
    let _socket =
        Socket::open(request, "https://page.example".into(), Vec::new(), client, Limits::default(), tell);
    let mut messages = Vec::new();
    let end = loop {
        match news.recv_timeout(Duration::from_secs(20)).unwrap() {
            News::Message(Message::Text(text)) => messages.push(text),
            News::Closed(end) => break end,
            _ => {}
        }
    };
    assert_eq!((messages, end.code, end.is_clean), (vec!["hi".to_owned()], 1000, true));
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
}
