//! Loading from a server that offers HTTP/3.

use hyper::body::{Buf, Bytes};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use spook_net::{Client, Credentials, Error, Request, Response, Url, trust_only};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn settings(protocol: &[u8]) -> ServerConfig {
    static CONFIG: OnceLock<ServerConfig> = OnceLock::new();
    let make = || {
        let made = rcgen::generate_simple_self_signed(["a.localhost".to_owned()]).unwrap();
        let certificate = made.cert.der().to_vec();
        trust_only(&certificate, Vec::new());
        let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(certificate)], key.into())
            .unwrap()
    };
    let mut config = CONFIG.get_or_init(make).clone();
    config.alpn_protocols = vec![protocol.to_vec()];
    config
}

/// Starts a server that answers "old" once for each connection over TCP, where
/// it offers HTTP/3 at some port. Counts those connections.
fn serve_old(offered: u16) -> (Url, Arc<AtomicUsize>) {
    let acceptor = TlsAcceptor::from(Arc::new(settings(b"http/1.1")));
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let (sender, port) = std::sync::mpsc::channel();
    run(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        sender.send(listener.local_addr().unwrap().port()).unwrap();
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let Ok(mut stream) = acceptor.accept(stream).await else { continue };
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = stream.read(&mut [0; 4096]).await;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nAlt-Svc: h3=\":{offered}\"; ma=100\r\nContent-Length: 3\r\n\
                 Connection: close\r\n\r\nold"
            );
            let _ = stream.write_all(answer.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    (Url::parse(&format!("https://a.localhost:{}/path?x", port.recv().unwrap())).unwrap(), count)
}

fn run(work: impl Future<Output = ()> + Send + 'static) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build();
        runtime.unwrap().block_on(work);
    });
}

/// Starts a server that answers each request with what it got, after a hint.
fn serve_new() -> u16 {
    let config = quinn::crypto::rustls::QuicServerConfig::try_from(settings(b"h3")).unwrap();
    let config = quinn::ServerConfig::with_crypto(Arc::new(config));
    let (sender, port) = std::sync::mpsc::channel();
    run(async move {
        let endpoint = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
        sender.send(endpoint.local_addr().unwrap().port()).unwrap();
        while let Some(incoming) = endpoint.accept().await {
            let Ok(connection) = incoming.await else { continue };
            tokio::spawn(async move {
                let connection = h3_quinn::Connection::new(connection);
                let mut connection = h3::server::Connection::<_, Bytes>::new(connection).await.unwrap();
                while let Ok(Some(resolver)) = connection.accept().await {
                    let (request, mut stream) = resolver.resolve_request().await.unwrap();
                    let mut text = format!("{} {} ", request.method(), request.uri()).into_bytes();
                    while let Ok(Some(mut data)) = stream.recv_data().await {
                        let length = data.remaining();
                        text.extend(data.copy_to_bytes(length));
                    }
                    let answer = |status| hyper::Response::builder().status(status).body(()).unwrap();
                    stream.send_response(answer(103)).await.unwrap();
                    stream.send_response(answer(200)).await.unwrap();
                    stream.send_data(text.into()).await.unwrap();
                    stream.finish().await.unwrap();
                }
            });
        }
    });
    port.recv().unwrap()
}

fn text(response: Result<Response, Error>) -> String {
    String::from_utf8(response.unwrap().body).unwrap()
}

#[test]
fn an_offer_is_taken() {
    let (url, old) = serve_old(serve_new());
    let client = Client::default();
    let get = Request::get(url.clone(), None);
    assert_eq!(text(client.fetch(&get)), "old");
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(text(client.fetch(&get)), format!("GET {url} "));
    let post = Request { method: "POST".into(), body: Some(b"body".to_vec().into()), ..get.clone() };
    assert_eq!(text(client.fetch(&post)), format!("POST {url} body"));
    assert_eq!(old.load(Ordering::SeqCst), 1);
    // Others were not told.
    let plain = Request { credentials: Credentials::Omit, ..get };
    assert_eq!(text(client.fetch(&plain)), "old");
}

#[test]
fn an_offer_that_leads_nowhere_costs_little() {
    // Nothing reads from this one.
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (url, _) = serve_old(silent.local_addr().unwrap().port());
    let client = Client::default();
    let get = Request::get(url, None);
    assert_eq!(text(client.fetch(&get)), "old");
    std::thread::sleep(Duration::from_millis(20));
    let start = Instant::now();
    assert_eq!(text(client.fetch(&get)), "old");
    assert!(start.elapsed() < Duration::from_secs(2));
    // The next one does not try again.
    std::thread::sleep(Duration::from_millis(20));
    let start = Instant::now();
    assert_eq!(text(client.fetch(&get)), "old");
    assert!(start.elapsed() < Duration::from_millis(150));
}
