//! Bodies, which arrive in pieces.

use super::decode::Decoder;
use super::pool::{Arriving, Connection};
use super::{PATIENCE, network};
use crate::dictionaries::Dictionary;
use crate::{Contents, ContentsReader, Error, Upload};
use hyper::body::{Body as _, Bytes, Frame, SizeHint};
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// The body of a request, which goes out piece by piece.
pub struct Once {
    source: Source,
    size: usize,
    passed: usize,
    upload: Option<Upload>,
}

type Piece = io::Result<Option<Bytes>>;

/// Where the next piece comes from.
enum Source {
    Nothing,
    Memory(ContentsReader),
    Disk(ContentsReader),
    /// Another thread waits for the disk.
    Reading(JoinHandle<(ContentsReader, Piece)>),
}

impl Once {
    /// How much goes at once.
    const PIECE: usize = 1 << 16;

    pub fn new(body: Option<&Contents>, upload: Option<Upload>) -> Self {
        let source = match body.filter(|body| !body.is_empty()) {
            None => Source::Nothing,
            Some(body) if body.memory().is_some() => Source::Memory(body.reader()),
            Some(body) => Source::Disk(body.reader()),
        };
        Self { source, size: body.map_or(0, Contents::len), passed: 0, upload }
    }

    /// The next piece, which counts as sent. This fails if a file was changed.
    pub fn poll_piece(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        let piece = loop {
            match std::mem::replace(&mut self.source, Source::Nothing) {
                Source::Nothing => return Poll::Ready(None),
                Source::Memory(mut reader) => {
                    let piece = reader.next_piece(Self::PIECE);
                    self.source = Source::Memory(reader);
                    break piece;
                }
                Source::Disk(mut reader) => {
                    self.source = Source::Reading(tokio::task::spawn_blocking(move || {
                        let piece = reader.next_piece(Self::PIECE);
                        (reader, piece)
                    }));
                }
                Source::Reading(mut task) => match Pin::new(&mut task).poll(cx) {
                    Poll::Pending => {
                        self.source = Source::Reading(task);
                        return Poll::Pending;
                    }
                    Poll::Ready(Ok((reader, piece))) => {
                        self.source = Source::Disk(reader);
                        break piece;
                    }
                    Poll::Ready(Err(error)) => break Err(io::Error::other(error)),
                },
            }
        };
        if !matches!(piece, Ok(Some(_))) {
            self.source = Source::Nothing;
        }
        if let Ok(Some(piece)) = &piece {
            self.passed += piece.len();
            if let Some(upload) = &self.upload {
                upload.reached(self.passed);
            }
        }
        Poll::Ready(piece.transpose())
    }
}

impl hyper::body::Body for Once {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        self.poll_piece(cx).map(|piece| piece.map(|piece| piece.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        self.passed >= self.size
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.size.saturating_sub(self.passed) as u64)
    }
}

/// The body of an answer. Dropping it before the end stops the server.
pub struct Body {
    incoming: Option<Arriving>,
    /// Other requests may have this afterwards.
    connection: Option<Connection>,
    decoders: Vec<Decoder>,
    /// How much more there may be.
    left: u64,
    /// How long nothing may arrive.
    patience: Duration,
    /// Since when somebody waits for the next piece, maybe not all the time.
    waits: Option<Instant>,
    ends_with_connection: bool,
    /// How many bytes there were by now, before they are decompressed.
    pub arrived: Arc<AtomicUsize>,
}

impl Body {
    pub(super) fn new(incoming: Arriving, connection: Connection, ends_with_connection: bool) -> Self {
        Self {
            incoming: Some(incoming),
            connection: Some(connection),
            decoders: Vec::new(),
            left: crate::MAX_BODY,
            patience: PATIENCE,
            waits: None,
            ends_with_connection,
            arrived: Arc::default(),
        }
    }

    /// For files, which nobody keeps in memory. Has to come before `decode`.
    pub fn allow_any_size(&mut self) {
        self.left = u64::MAX;
    }

    /// For what goes on until somebody stops it.
    pub fn allow_anything(&mut self) {
        self.allow_any_size();
        self.patience = Duration::MAX;
    }

    /// Undoes a `Content-Encoding`. The server may have used a dictionary only if
    /// it was offered one.
    pub fn decode(&mut self, header: &str, dictionary: Option<&Dictionary>) {
        self.decoders = Decoder::all(header, self.left, dictionary);
    }

    /// The next piece, or `None` at the end. Nothing is lost if this is dropped
    /// before there is one.
    pub async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            let Some(incoming) = &mut self.incoming else { return Ok(None) };
            let waited = self.waits.get_or_insert_with(Instant::now).elapsed();
            let patience = self.patience.saturating_sub(waited);
            let next = tokio::time::timeout(patience, poll_fn(|cx| poll(incoming, cx))).await;
            self.waits = None;
            let bytes = match next.map_err(|_| Error::Network("the server stopped answering".into()))? {
                Next::Data(bytes) => bytes,
                // Many servers do not say goodbye when they are done.
                Next::Failed(_, true) if self.ends_with_connection => return self.end(),
                Next::Failed(error, _) => return Err(error),
                Next::End => return self.end(),
            };
            self.arrived.fetch_add(bytes.len(), Ordering::Relaxed);
            let bytes = self.pass(bytes)?;
            if !bytes.is_empty() {
                return Ok(Some(bytes));
            }
        }
    }

    /// Reads a short rest that nobody needs, so that the connection can be
    /// used again.
    pub fn skip(mut self) {
        const SHORT: u64 = 1 << 16;
        self.left = SHORT;
        self.decoders.clear();
        if self.connection.as_ref().is_some_and(|connection| !connection.is_multiplexed()) {
            super::runtime().spawn(async move { while let Ok(Some(_)) = self.next().await {} });
        }
    }

    fn end(&mut self) -> Result<Option<Bytes>, Error> {
        self.incoming = None;
        self.connection = None;
        self.decoders.iter_mut().try_for_each(Decoder::finish)?;
        Ok(None)
    }

    fn pass(&mut self, mut bytes: Bytes) -> Result<Bytes, Error> {
        for decoder in &mut self.decoders {
            bytes = decoder.push(&bytes)?.into();
        }
        self.left = self.left.checked_sub(bytes.len() as u64).ok_or(Error::TooLarge)?;
        Ok(bytes)
    }
}

enum Next {
    Data(Bytes),
    /// And whether it was only cut off.
    Failed(Error, bool),
    End,
}

fn poll(incoming: &mut Arriving, cx: &mut Context<'_>) -> Poll<Next> {
    loop {
        return Poll::Ready(match incoming {
            Arriving::Stream(stream) => match ready!(Pin::new(stream).poll_frame(cx)) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(bytes) => Next::Data(bytes),
                    Err(_) => continue,
                },
                Some(Err(error)) => {
                    let is_cut_off = is_cut_off(&error);
                    Next::Failed(network(error), is_cut_off)
                }
                None => Next::End,
            },
            Arriving::Packets(stream) => match ready!(stream.poll_data(cx)) {
                Some(Ok(bytes)) => Next::Data(bytes),
                Some(Err(error)) => Next::Failed(error, false),
                None => Next::End,
            },
        });
    }
}

fn is_cut_off(error: &hyper::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        if error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof) {
            return true;
        }
        source = error.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::pool::Group;
    use super::super::{Message, PATIENCE, Transport, runtime};
    use crate::Error;
    use hyper::{HeaderMap, Method};
    use spook_policy::Space;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    use url::Url;

    /// Some answers come in pieces, with minutes between them.
    #[test]
    fn only_silence_ends_an_answer_early() {
        const SHORT: Duration = Duration::from_secs(1);
        const PIECES: usize = 5;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(listener.accept().unwrap().0);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut head).unwrap() > 0);
            }
            let stream = reader.get_mut();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n").unwrap();
            for _ in 0..PIECES {
                std::thread::sleep(SHORT * 3 / 10);
                stream.write_all(b"x").unwrap();
            }
            // The rest never comes, until the other side has enough.
            let _ = reader.read_line(&mut head);
        });
        runtime().block_on(async {
            let (method, headers) = (Method::GET, HeaderMap::new());
            let message = Message { method, url, headers, body: None, upload: None, urgency: 3 };
            let transport = Transport::default();
            let mut answer = transport.send(&message, &Group::default(), Space::Loopback).await.unwrap();
            // As long as before the answer, and as in other browsers.
            assert_eq!([answer.body.patience, PATIENCE], [Duration::from_secs(300); 2]);
            answer.body.patience = SHORT;
            let start = Instant::now();
            for _ in 0..PIECES {
                assert_eq!(answer.body.next().await.unwrap().as_deref(), Some(&b"x"[..]));
            }
            // All of them took longer than one may.
            assert!(start.elapsed() > SHORT);
            let start = Instant::now();
            let end = answer.body.next().await;
            assert!(matches!(end, Err(Error::Network(_))) && start.elapsed() >= SHORT * 9 / 10);
        });
    }
}
