//! Messages as bytes, and back: <https://www.rfc-editor.org/rfc/rfc6455#section-5>,
//! compressed as in <https://www.rfc-editor.org/rfc/rfc7692#section-7>.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use serde::{Deserialize, Serialize};

/// The largest message that a page can get.
const MAX_MESSAGE: usize = 256 << 20;

/// Why a connection ends early, as in the codes of a close frame.
pub const PROTOCOL_ERROR: u16 = 1002;
const NOT_TEXT: u16 = 1007;
const TOO_LARGE: u16 = 1009;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
}

impl Message {
    /// How many bytes it has.
    pub fn size(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Binary(bytes) => bytes.len(),
        }
    }
}

/// A code and the reason for it.
pub type Reason = (u16, String);

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Message(Message),
    Ping(Vec<u8>),
    Pong,
    Close(Option<Reason>),
}

/// What both sides agreed on to make messages smaller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deflate {
    /// Whether the server starts each message anew.
    pub server_forgets: bool,
    /// Whether we have to.
    pub client_forgets: bool,
}

/// A message of which a part is here.
struct Partial {
    is_text: bool,
    is_compressed: bool,
    bytes: Vec<u8>,
}

/// Finds messages in what arrives.
pub struct Reader {
    input: Vec<u8>,
    /// How much of that was read.
    at: usize,
    partial: Option<Partial>,
    inflate: Option<(Decompress, bool)>,
}

impl Reader {
    pub fn new(input: Vec<u8>, deflate: Option<Deflate>) -> Self {
        let inflate = deflate.map(|deflate| (Decompress::new(false), deflate.server_forgets));
        Self { input, at: 0, partial: None, inflate }
    }

    /// Where more goes that arrives.
    pub fn input(&mut self) -> &mut Vec<u8> {
        self.input.drain(..self.at);
        self.at = 0;
        &mut self.input
    }

    /// The next frame or message that is complete, or the code to end with.
    pub fn next(&mut self) -> Result<Option<Frame>, u16> {
        loop {
            let Some((head, start, length)) = self.head()? else { return Ok(None) };
            let Some(payload) = self.input.get(start..start + length) else { return Ok(None) };
            let (is_last, code) = (head & 0x80 != 0, head & 0x0f);
            let is_compressed = head & 0x40 != 0;
            self.at = start + length;
            match code {
                0 => {
                    let partial = self.partial.as_mut().filter(|_| !is_compressed).ok_or(PROTOCOL_ERROR)?;
                    partial.bytes.extend_from_slice(payload);
                }
                1 | 2 => {
                    if self.partial.is_some() || (is_compressed && self.inflate.is_none()) {
                        return Err(PROTOCOL_ERROR);
                    }
                    let bytes = payload.to_vec();
                    self.partial = Some(Partial { is_text: code == 1, is_compressed, bytes });
                }
                8..=10 => {
                    if !is_last || is_compressed || length > 125 {
                        return Err(PROTOCOL_ERROR);
                    }
                    return Ok(Some(match code {
                        8 => Frame::Close(reason(payload)?),
                        9 => Frame::Ping(payload.to_vec()),
                        _ => Frame::Pong,
                    }));
                }
                _ => return Err(PROTOCOL_ERROR),
            }
            if is_last && let Some(partial) = self.partial.take() {
                return self.finish(partial).map(|message| Some(Frame::Message(message)));
            }
        }
    }

    /// The first byte of a frame, and where its content is. That may not be
    /// here yet.
    fn head(&self) -> Result<Option<(u8, usize, usize)>, u16> {
        let [head, length, rest @ ..] = &self.input[self.at..] else { return Ok(None) };
        // Two bits mean nothing, and servers do not mask.
        if head & 0x30 != 0 || length & 0x80 != 0 {
            return Err(PROTOCOL_ERROR);
        }
        let more = match length {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let Some(bytes) = rest.get(..more) else { return Ok(None) };
        let length = match more {
            0 => u64::from(*length),
            _ => bytes.iter().fold(0, |length, byte| length << 8 | u64::from(*byte)),
        };
        let there = self.partial.as_ref().map_or(0, |partial| partial.bytes.len());
        match usize::try_from(length) {
            Ok(length) if length <= MAX_MESSAGE - there.min(MAX_MESSAGE) => {
                Ok(Some((*head, self.at + 2 + more, length)))
            }
            _ => Err(TOO_LARGE),
        }
    }

    fn finish(&mut self, partial: Partial) -> Result<Message, u16> {
        let mut bytes = partial.bytes;
        if partial.is_compressed
            && let Some((inflate, forgets)) = &mut self.inflate
        {
            // The end that compressors leave away.
            bytes.extend([0, 0, 0xff, 0xff]);
            bytes = decompress(inflate, &bytes)?;
            if *forgets {
                inflate.reset(false);
            }
        }
        if !partial.is_text {
            return Ok(Message::Binary(bytes));
        }
        String::from_utf8(bytes).map(Message::Text).map_err(|_| NOT_TEXT)
    }
}

fn decompress(inflate: &mut Decompress, bytes: &[u8]) -> Result<Vec<u8>, u16> {
    let mut out = Vec::with_capacity(bytes.len() * 3);
    let start = inflate.total_in();
    loop {
        if out.len() > MAX_MESSAGE {
            return Err(TOO_LARGE);
        }
        out.reserve(4096);
        let done = (inflate.total_in() - start) as usize;
        let status = inflate.decompress_vec(&bytes[done..], &mut out, FlushDecompress::Sync);
        match status.map_err(|_| PROTOCOL_ERROR)? {
            // Some end their data for good, and start again with the next message.
            Status::StreamEnd => {
                inflate.reset(false);
                return Ok(out);
            }
            _ if inflate.total_in() - start == bytes.len() as u64 && out.len() < out.capacity() => {
                return Ok(out);
            }
            // Nothing more comes, but this is not the end.
            Status::BufError if out.len() < out.capacity() => return Err(PROTOCOL_ERROR),
            _ => {}
        }
    }
}

/// <https://www.rfc-editor.org/rfc/rfc6455#section-7.4>
fn reason(payload: &[u8]) -> Result<Option<Reason>, u16> {
    let (code, text) = match payload {
        [] => return Ok(None),
        [first, second, text @ ..] => (u16::from_be_bytes([*first, *second]), text),
        [_] => return Err(PROTOCOL_ERROR),
    };
    if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
        return Err(PROTOCOL_ERROR);
    }
    let text = std::str::from_utf8(text).map_err(|_| PROTOCOL_ERROR)?;
    Ok(Some((code, text.to_owned())))
}

/// Makes frames of messages.
pub struct Writer {
    deflate: Option<(Compress, bool)>,
}

impl Writer {
    pub fn new(deflate: Option<Deflate>) -> Self {
        let make = |deflate: Deflate| (Compress::new(Compression::fast(), false), deflate.client_forgets);
        Self { deflate: deflate.map(make) }
    }

    pub fn message(&mut self, message: &Message, out: &mut Vec<u8>) {
        let (code, bytes) = match message {
            Message::Text(text) => (1, text.as_bytes()),
            Message::Binary(bytes) => (2, bytes.as_slice()),
        };
        match &mut self.deflate {
            Some((deflate, forgets)) if !bytes.is_empty() => {
                let bytes = compress(deflate, bytes);
                if *forgets {
                    deflate.reset();
                }
                frame(0xc0 | code, &bytes, out);
            }
            _ => frame(0x80 | code, bytes, out),
        }
    }
}

fn compress(deflate: &mut Compress, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / 2 + 64);
    let start = deflate.total_in();
    loop {
        out.reserve(4096);
        let done = (deflate.total_in() - start) as usize;
        let status = deflate.compress_vec(&bytes[done..], &mut out, FlushCompress::Sync);
        let is_all = (deflate.total_in() - start) as usize == bytes.len();
        // This only fails for a compressor that was finished.
        if status.is_err() || (is_all && out.len() < out.capacity()) {
            break;
        }
    }
    out.truncate(out.len().saturating_sub(4));
    out
}

pub fn pong(payload: &[u8], out: &mut Vec<u8>) {
    frame(0x8a, payload, out);
}

pub fn close(reason: Option<&Reason>, out: &mut Vec<u8>) {
    let mut payload = Vec::new();
    if let Some((code, text)) = reason {
        payload.extend(code.to_be_bytes());
        payload.extend(text.as_bytes());
    }
    frame(0x88, &payload, out);
}

/// Appends a frame. What clients send is mixed with a random number, so that no
/// script decides which bytes go over the wire.
fn frame(head: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(head);
    match payload.len() {
        length @ 0..126 => out.push(0x80 | length as u8),
        length @ 126..0x1_0000 => {
            out.push(0x80 | 126);
            out.extend((length as u16).to_be_bytes());
        }
        length => {
            out.push(0x80 | 127);
            out.extend((length as u64).to_be_bytes());
        }
    }
    let mut mask = [0; 4];
    getrandom::fill(&mut mask).expect("a system without random numbers has no encryption either");
    out.extend(mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(byte, mask)| byte ^ mask));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a server would send for frames of a client.
    fn unmask(mut bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while let [head, length, rest @ ..] = bytes {
            let (more, size) = match length & 0x7f {
                126 => (2, u64::from(u16::from_be_bytes([rest[0], rest[1]]))),
                127 => (8, u64::from_be_bytes(rest[..8].try_into().unwrap())),
                size => (0, u64::from(size)),
            };
            let (mask, content) = rest[more..].split_at(4);
            let (content, next) = content.split_at(size as usize);
            out.extend([*head, length & 0x7f]);
            out.extend(&rest[..more]);
            out.extend(content.iter().zip(mask.iter().cycle()).map(|(byte, mask)| byte ^ mask));
            bytes = next;
        }
        out
    }

    #[test]
    fn messages_come_back() {
        for forgets in [None, Some(false), Some(true)] {
            let deflate = forgets.map(|forgets| Deflate { server_forgets: forgets, client_forgets: forgets });
            let (mut writer, mut out) = (Writer::new(deflate), Vec::new());
            let messages = [
                Message::Text("Grüße".to_owned()),
                Message::Text(String::new()),
                Message::Binary((0..100_000_u64).map(|n| ((n * n) >> 3) as u8).collect()),
                Message::Text("a".repeat(300)),
            ];
            messages.iter().for_each(|message| writer.message(message, &mut out));
            close(Some(&(3000, "bye".to_owned())), &mut out);
            let (mut reader, mut found) = (Reader::new(Vec::new(), deflate), Vec::new());
            for piece in unmask(&out).chunks(1000) {
                reader.input().extend(piece);
                while let Some(frame) = reader.next().unwrap() {
                    found.push(frame);
                }
            }
            assert_eq!(found.pop(), Some(Frame::Close(Some((3000, "bye".to_owned())))));
            assert_eq!(found, messages.map(Frame::Message));
        }
    }

    #[test]
    fn pieces_make_messages() {
        let read = |bytes: &[u8]| {
            let (mut reader, mut found) = (Reader::new(bytes.to_vec(), None), Vec::new());
            loop {
                match reader.next() {
                    Ok(Some(frame)) => found.push(frame),
                    Ok(None) => return Ok(found),
                    Err(code) => return Err(code),
                }
            }
        };
        let pieces = b"\x01\x02ab\x89\x01p\x00\x01c\x80\x00";
        let message = Frame::Message(Message::Text("abc".to_owned()));
        assert_eq!(read(pieces), Ok(vec![Frame::Ping(b"p".to_vec()), message]));
        assert_eq!(read(b"\x88\x00"), Ok(vec![Frame::Close(None)]));
        for (wrong, code) in [
            (&b"\x81\x80\0\0\0\0"[..], 1002),
            (b"\x91\x00", 1002),
            (b"\xc1\x00", 1002),
            (b"\x80\x00", 1002),
            (b"\x01\x00\x01\x00", 1002),
            (b"\x09\x00", 1002),
            (b"\x88\x01a", 1002),
            (b"\x88\x02\x03\xed", 1002),
            (b"\x81\x01\xff", 1007),
            (b"\x82\x7f\xff\0\0\0\0\0\0\0", 1009),
        ] {
            assert_eq!(read(wrong), Err(code), "{wrong:?}");
        }
    }
}
