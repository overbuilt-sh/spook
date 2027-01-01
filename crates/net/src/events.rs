//! Streams of messages that a server sends, which go on after interruptions.
//!
//! <https://html.spec.whatwg.org/multipage/server-sent-events.html>

use crate::client::Content;
use crate::{CacheMode, Client, Error, Load, Loading, Request, Response};
use std::any::Any;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// How long to wait before asking again, unless the server says otherwise.
const PAUSE: Duration = Duration::from_secs(3);
/// The longest pause after servers could not be reached several times.
const LONGEST: Duration = Duration::from_secs(60);
/// How large a message may be, in bytes.
const MAX_MESSAGE: usize = 32 << 20;
/// How many kilobytes may wait for whoever listens.
const MAX_WAITING: usize = 4096;

/// What happens to a stream.
#[derive(Debug)]
pub enum StreamNews {
    Open,
    Message(StreamMessage),
    /// The connection ended, and there will be another.
    Interrupted,
    /// Nothing more comes, as this is no stream or may not be seen.
    Failed,
}

/// The server is only read further once enough of these were dropped.
#[derive(Debug)]
pub struct StreamMessage {
    /// The name of the event, which is empty for most.
    pub kind: String,
    pub data: String,
    pub id: String,
    /// Where it came from, after redirects.
    pub origin: String,
    _room: Room,
}

/// What makes room for more once it is dropped.
type Room = Option<Box<dyn Any + Send>>;

impl StreamMessage {
    /// One from elsewhere, where they hear of it when `room` is dropped.
    pub fn new([kind, data, id, origin]: [String; 4], room: impl Any + Send) -> Self {
        Self { kind, data, id, origin, _room: Some(Box::new(room)) }
    }
}

/// An open stream. Dropping this closes it.
#[derive(Debug)]
pub struct EventStream(#[allow(dead_code, reason = "this stops when dropped")] Loading);

impl EventStream {
    /// One that is elsewhere.
    pub fn new(loading: Loading) -> Self {
        Self(loading)
    }

    /// Asks for a stream, and again whenever it ends, which `ended` hears of.
    pub fn open(
        client: &Client,
        mut request: Request,
        ended: impl Fn(Load) + Send + 'static,
        mut tell: impl FnMut(StreamNews) + Send + 'static,
    ) -> Self {
        let client = client.clone();
        request.cache = CacheMode::NoStore;
        request.headers.push(("Accept".to_owned(), "text/event-stream".to_owned()));
        Self(Loading::of(async move {
            let room = Arc::new(Semaphore::new(MAX_WAITING));
            let (mut id, mut pause, mut failures) = (String::new(), PAUSE, 0_u32);
            loop {
                request.events = Some(id.clone());
                let load = Load::start(&request);
                match client.open(&request).await {
                    Ok((response, content)) if is_stream(&response) => {
                        failures = 0;
                        tell(StreamNews::Open);
                        let origin = response.url.origin().ascii_serialization();
                        let mut parser = Parser::new(id, pause);
                        read(&mut parser, content, &origin, &room, &mut tell).await;
                        ended(load.answered(&response));
                        (id, pause) = (parser.last_id, parser.pause);
                    }
                    // Only a network that fails may get better.
                    Err(Error::Network(_) | Error::Insecure(..)) => {
                        failures += 1;
                        ended(load.failed());
                    }
                    other => {
                        ended(load.end(&other.map(|(response, _)| response)));
                        return tell(StreamNews::Failed);
                    }
                }
                tell(StreamNews::Interrupted);
                let longer = pause.saturating_mul(1 << failures.saturating_sub(1).min(5));
                tokio::time::sleep(longer.min(LONGEST.max(pause))).await;
            }
        }))
    }
}

fn is_stream(response: &Response) -> bool {
    let kind = response.header("content-type").unwrap_or_default();
    let essence = kind.split(';').next().unwrap_or_default().trim();
    response.status == 200 && essence.eq_ignore_ascii_case("text/event-stream")
}

/// Passes on what arrives until the connection ends.
async fn read(
    parser: &mut Parser,
    mut content: Content,
    origin: &str,
    room: &Arc<Semaphore>,
    tell: &mut impl FnMut(StreamNews),
) {
    while let Ok(Some(bytes)) = content.next().await {
        let mut messages = Vec::new();
        let is_fine = parser.push(&bytes, &mut messages);
        for Parsed { kind, data, id } in messages {
            let size = (data.len() / 1024 + 1).min(MAX_WAITING) as u32;
            let room = room.clone().acquire_many_owned(size).await.ok();
            let message = StreamMessage::new([kind, data, id, origin.to_owned()], room);
            tell(StreamNews::Message(message));
        }
        if !is_fine {
            return;
        }
    }
}

#[derive(Debug, PartialEq)]
struct Parsed {
    kind: String,
    data: String,
    id: String,
}

/// <https://html.spec.whatwg.org/multipage/server-sent-events.html#event-stream-interpretation>
struct Parser {
    line: Vec<u8>,
    is_first: bool,
    /// Whether the last byte was a carriage return, which may be half of an end.
    was_return: bool,
    kind: String,
    /// Every line of it ends with a line feed.
    data: String,
    id: String,
    /// The one to ask the server to go on after.
    last_id: String,
    pause: Duration,
}

impl Parser {
    fn new(id: String, pause: Duration) -> Self {
        Self {
            line: Vec::new(),
            is_first: true,
            was_return: false,
            kind: String::new(),
            data: String::new(),
            last_id: id.clone(),
            id,
            pause,
        }
    }

    /// Reads more, and returns whether that was not too much for one message.
    fn push(&mut self, mut bytes: &[u8], messages: &mut Vec<Parsed>) -> bool {
        while let Some(&first) = bytes.first() {
            if std::mem::take(&mut self.was_return) && first == b'\n' {
                bytes = &bytes[1..];
                continue;
            }
            let end = bytes.iter().position(|byte| matches!(byte, b'\r' | b'\n'));
            self.line.extend_from_slice(&bytes[..end.unwrap_or(bytes.len())]);
            if self.line.len() + self.data.len() > MAX_MESSAGE {
                return false;
            }
            let Some(end) = end else { break };
            self.was_return = bytes[end] == b'\r';
            bytes = &bytes[end + 1..];
            let line = std::mem::take(&mut self.line);
            let is_first = std::mem::take(&mut self.is_first);
            let line = line.strip_prefix(b"\xef\xbb\xbf").filter(|_| is_first).unwrap_or(&line);
            messages.extend(self.read(&String::from_utf8_lossy(line)));
        }
        true
    }

    fn read(&mut self, line: &str) -> Option<Parsed> {
        if line.is_empty() {
            self.last_id.clone_from(&self.id);
            let (kind, mut data) = (std::mem::take(&mut self.kind), std::mem::take(&mut self.data));
            data.pop()?;
            return Some(Parsed { kind, data, id: self.id.clone() });
        }
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match name {
            "event" => value.clone_into(&mut self.kind),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => value.clone_into(&mut self.id),
            "retry" if value.bytes().all(|byte| byte.is_ascii_digit()) => {
                if let Ok(pause) = value.parse() {
                    self.pause = Duration::from_millis(pause);
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What arrives, whatever the pieces it comes in.
    fn parse(text: &str) -> (Vec<Parsed>, Parser) {
        let read = |size| {
            let (mut parser, mut messages) = (Parser::new("0".to_owned(), PAUSE), Vec::new());
            for piece in text.as_bytes().chunks(size) {
                assert!(parser.push(piece, &mut messages));
            }
            (messages, parser)
        };
        assert_eq!(read(1).0, read(1000).0);
        read(3)
    }

    fn parsed(kind: &str, data: &str, id: &str) -> Parsed {
        Parsed { kind: kind.to_owned(), data: data.to_owned(), id: id.to_owned() }
    }

    #[test]
    fn lines_make_messages() {
        let text = "\u{feff}data:a\r\ndata\r: no\ndata:  \u{e9}\n\n\nevent: x\rdata:b\r\rdata: cut off\n";
        assert_eq!(parse(text).0, [parsed("", "a\n\n \u{e9}", "0"), parsed("x", "b", "0")]);
        assert_eq!(parse("\u{feff}\u{feff}data:a\n\ndata:b\n\n").0, [parsed("", "b", "0")]);
    }

    #[test]
    fn ids_and_pauses_stay() {
        let (messages, parser) =
            parse("id:1\ndata:a\n\nid:\0\ndata:b\n\nid\ndata:c\n\nid:2\nretry:50\nretry:9x\nretry\n\nid:3\n");
        assert_eq!(messages, [parsed("", "a", "1"), parsed("", "b", "1"), parsed("", "c", "")]);
        assert_eq!((parser.last_id.as_str(), parser.pause), ("2", Duration::from_millis(50)));
    }

    #[test]
    fn messages_have_an_end() {
        let mut parser = Parser::new(String::new(), PAUSE);
        let line = [b"data:".as_slice(), &vec![b'a'; MAX_MESSAGE / 2], b"\n"].concat();
        assert!(parser.push(&line, &mut Vec::new()));
        assert!(!parser.push(&line, &mut Vec::new()));
    }
}
