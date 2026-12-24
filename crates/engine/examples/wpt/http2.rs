//! A port that speaks HTTP/2, in front of one that speaks HTTP/1.1. WebSockets
//! can be streams of its connections: <https://www.rfc-editor.org/rfc/rfc8441>

use hyper::body::Incoming;
use hyper::ext::Protocol;
use hyper::header::{CONNECTION, HOST, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode, Version};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::ServerConfig;
use std::error::Error;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type Failure = Box<dyn Error + Send + Sync>;

/// The ports that requests and WebSockets are for.
#[derive(Clone, Copy)]
pub struct Behind {
    pub requests: u16,
    pub sockets: u16,
}

/// Serves on this port until the process ends.
pub fn serve(
    listener: std::net::TcpListener,
    config: &ServerConfig,
    behind: Behind,
) -> Result<(), Box<dyn Error>> {
    let mut config = config.clone();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    listener.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let Ok(listener) = TcpListener::from_std(listener) else { return };
            loop {
                let Ok((stream, _)) = listener.accept().await else { continue };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let Ok(stream) = acceptor.accept(stream).await else { return };
                    let mut server = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
                    server.enable_connect_protocol();
                    let service = service_fn(move |request| pass_on(request, behind));
                    let _ = server.serve_connection(TokioIo::new(stream), service).await;
                });
            }
        });
    });
    Ok(())
}

/// These are only about one connection of HTTP/1.1.
fn remove_own(headers: &mut HeaderMap) {
    for name in ["connection", "keep-alive", "transfer-encoding", "upgrade"] {
        headers.remove(name);
    }
    headers.remove(SEC_WEBSOCKET_ACCEPT);
}

async fn pass_on(mut request: Request<Incoming>, behind: Behind) -> Result<Response<Incoming>, Failure> {
    let is_socket = request.extensions_mut().remove::<Protocol>().is_some();
    if let Some(host) = request.uri().authority().map(|host| HeaderValue::try_from(host.as_str())) {
        request.headers_mut().insert(HOST, host?);
    }
    *request.uri_mut() = request.uri().path_and_query().map_or("/", |path| path.as_str()).parse()?;
    *request.version_mut() = Version::HTTP_11;
    let stream = TcpStream::connect(("127.0.0.1", if is_socket { behind.sockets } else { behind.requests }));
    let stream = stream.await?;
    stream.set_nodelay(true)?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection.with_upgrades());
    if !is_socket {
        let mut answer = sender.send_request(request).await?;
        remove_own(answer.headers_mut());
        return Ok(answer);
    }
    let near = hyper::upgrade::on(&mut request);
    *request.method_mut() = Method::GET;
    let headers = request.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(SEC_WEBSOCKET_KEY, HeaderValue::from_static("dGhlIHNhbXBsZSBub25jZQ=="));
    let mut answer = sender.send_request(request).await?;
    remove_own(answer.headers_mut());
    if answer.status() == StatusCode::SWITCHING_PROTOCOLS {
        *answer.status_mut() = StatusCode::OK;
        let far = hyper::upgrade::on(&mut answer);
        tokio::spawn(async move {
            if let (Ok(near), Ok(far)) = tokio::join!(near, far) {
                let (mut near, mut far) = (TokioIo::new(near), TokioIo::new(far));
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            }
        });
    }
    Ok(answer)
}
