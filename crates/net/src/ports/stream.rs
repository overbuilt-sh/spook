//! Connections to TURN servers over TCP, for networks that let nothing else out.

use super::{Server, turn};
use crate::policies::Space;
use crate::transport::encryption;
use rustls::pki_types::ServerName;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// How long a server may take for a connection.
const PATIENCE: Duration = Duration::from_secs(8);

/// What came from the server with this number. Nothing means that it is gone.
pub type Came = (usize, Option<Vec<u8>>);

/// Passes messages on in both directions until either side is gone.
pub async fn run(
    server: Server,
    space: Space,
    is_secret: bool,
    number: usize,
    mut out: Receiver<Vec<u8>>,
    into: Sender<Came>,
) {
    let open = async {
        let addresses = super::look_up(&server, space).await;
        let stream = reach(&addresses).await?;
        let _ = stream.set_nodelay(true);
        if !is_secret {
            return Ok(Box::new(stream) as Box<dyn Both>);
        }
        let mut config = (*encryption().simple).clone();
        // That is not HTTP.
        config.alpn_protocols.clear();
        let name = ServerName::try_from(server.host.clone()).map_err(io::Error::other)?;
        let stream = TlsConnector::from(Arc::new(config)).connect(name, stream).await?;
        io::Result::Ok(Box::new(stream) as Box<dyn Both>)
    };
    if let Ok(Ok(stream)) = timeout(PATIENCE, open).await {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let write = async {
            while let Some(bytes) = out.recv().await {
                writer.write_all(&bytes).await?;
                writer.flush().await?;
            }
            writer.shutdown().await
        };
        tokio::select! {
            _ = write => {}
            () = read(&mut reader, number, &into) => {}
        }
    }
    let _ = into.send((number, None)).await;
}

trait Both: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

async fn reach(addresses: &[SocketAddr]) -> io::Result<TcpStream> {
    for address in addresses {
        // The other version of the protocol gets its turn as well.
        if let Ok(Ok(stream)) = timeout(PATIENCE / 3, TcpStream::connect(address)).await {
            return Ok(stream);
        }
    }
    Err(io::ErrorKind::HostUnreachable.into())
}

async fn read(reader: &mut (impl AsyncRead + Unpin), number: usize, into: &Sender<Came>) {
    let mut bytes = Vec::new();
    loop {
        match turn::whole(&bytes) {
            Ok(Some(length)) => {
                let rest = bytes.split_off(length);
                let message = std::mem::replace(&mut bytes, rest);
                if into.send((number, Some(message))).await.is_err() {
                    return;
                }
            }
            Ok(None) => match reader.read_buf(&mut bytes).await {
                Ok(1..) => {}
                _ => return,
            },
            Err(()) => return,
        }
    }
}
