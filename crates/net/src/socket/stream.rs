//! Connections of sockets, with or without encryption.

use crate::Error;
use spook_policy::Space;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};
use url::Url;

pub enum Stream {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
}

fn encryption() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let make = || {
        let mut roots = RootCertStore::empty();
        match crate::transport::trusted() {
            Some(certificate) => _ = roots.add(certificate),
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the provider has the versions of the protocol");
        // Nothing else can turn into a socket.
        let mut config = config.with_root_certificates(roots).with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(config)
    };
    CONFIG.get_or_init(make).clone()
}

/// Connects to a server, if it is not deeper in the network than `reach`.
pub async fn connect(url: &Url, reach: Space) -> Result<Stream, Error> {
    let network = |error: &dyn std::fmt::Display| Error::Network(error.to_string());
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let port = url.port_or_known_default().unwrap_or(80);
    let host_here = if crate::transport::is_here(host) { "127.0.0.1" } else { host };
    let all = tokio::net::lookup_host((host_here, port)).await.map_err(|error| network(&error))?;
    let addresses: Vec<_> = all.filter(|address| Space::of(address.ip()) <= reach).collect();
    if addresses.is_empty() {
        return Err(Error::Blocked("a page from the internet may not reach into this network"));
    }
    let stream = TcpStream::connect(addresses.as_slice()).await;
    let stream = stream.map_err(|error| network(&error))?;
    let _ = stream.set_nodelay(true);
    if url.scheme() == "http" {
        return Ok(Stream::Plain(stream));
    }
    let name =
        ServerName::try_from(host.trim_end_matches('.').to_owned()).map_err(|error| network(&error))?;
    let stream = TlsConnector::from(encryption()).connect(name, stream).await;
    Ok(Stream::Secure(Box::new(stream.map_err(|error| network(&error))?)))
}

macro_rules! either {
    ($this:expr, $stream:ident => $do:expr) => {
        match $this.get_mut() {
            Stream::Plain($stream) => $do,
            Stream::Secure($stream) => $do,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_read(cx, buffer))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        either!(self, stream => Pin::new(stream).poll_write(cx, bytes))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self, stream => Pin::new(stream).poll_shutdown(cx))
    }
}
