//! Decompressing a body while it arrives:
//! <https://www.rfc-editor.org/rfc/rfc9110#section-8.4.1>

use crate::Error;
use brotli_decompressor::DecompressorWriter;
use flate2::write::{DeflateDecoder, GzDecoder, ZlibDecoder};
use ruzstd::decoding::FrameDecoder;
use std::io::{self, Write};

/// The largest window of a Zstandard frame on the web:
/// <https://www.rfc-editor.org/rfc/rfc9659#section-3>
const MAX_WINDOW: u64 = 8 << 20;
/// The most that one block of Zstandard decompresses to.
const MAX_BLOCK: usize = 128 << 10;

/// Takes what was decompressed, but not more than there may be: a few bytes
/// can stand for gigabytes.
struct Sink {
    ready: Vec<u8>,
    left: usize,
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.left = self.left.checked_sub(bytes.len()).ok_or(io::ErrorKind::FileTooLarge)?;
        self.ready.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Coding {
    Gzip(GzDecoder<Sink>),
    /// Which of two formats this is shows with the first byte.
    Deflate(Option<Sink>),
    Zlib(ZlibDecoder<Sink>),
    Raw(DeflateDecoder<Sink>),
    Brotli(Box<DecompressorWriter<Sink>>),
    Zstandard(Box<Zstandard>),
}

/// Undoes one coding.
pub struct Decoder {
    coding: Coding,
    has_input: bool,
    has_output: bool,
}

impl Decoder {
    /// The decoders for a `Content-Encoding`, in the order to use them. There
    /// are none if any is unknown, as the body can only be passed on then.
    pub fn all(header: &str, limit: u64) -> Vec<Self> {
        let names = header.split(',').map(str::trim).filter(|name| !name.is_empty());
        let known: Option<Vec<Option<Self>>> = names.map(|name| Self::new(name, limit)).collect();
        // Nobody needs that many, and each takes memory.
        known.filter(|list| list.len() <= 5).into_iter().flatten().flatten().rev().collect()
    }

    /// `Some(None)` is a coding that changes nothing.
    fn new(name: &str, limit: u64) -> Option<Option<Self>> {
        let sink = Sink { ready: Vec::new(), left: usize::try_from(limit).unwrap_or(usize::MAX) };
        let coding = match name.to_ascii_lowercase().as_str() {
            "gzip" | "x-gzip" => Coding::Gzip(GzDecoder::new(sink)),
            "deflate" => Coding::Deflate(Some(sink)),
            "br" => Coding::Brotli(Box::new(DecompressorWriter::new(sink, 16 << 10))),
            "zstd" => Coding::Zstandard(Box::new(Zstandard::new(sink))),
            "identity" => return Some(None),
            _ => return None,
        };
        Some(Some(Self { coding, has_input: false, has_output: false }))
    }

    /// Everything that can be known with these bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        self.has_input = true;
        if let Coding::Deflate(sink) = &mut self.coding
            && let Some(sink) = sink.take()
        {
            // Servers disagree about what this name means.
            let is_zlib = bytes[0] & 0x0f == 8 && bytes[0] >> 4 <= 7;
            self.coding = match is_zlib {
                true => Coding::Zlib(ZlibDecoder::new(sink)),
                false => Coding::Raw(DeflateDecoder::new(sink)),
            };
        }
        let ready = match &mut self.coding {
            Coding::Gzip(decoder) => feed(decoder, bytes).map(|()| &mut decoder.get_mut().ready),
            Coding::Zlib(decoder) => feed(decoder, bytes).map(|()| &mut decoder.get_mut().ready),
            Coding::Raw(decoder) => feed(decoder, bytes).map(|()| &mut decoder.get_mut().ready),
            Coding::Brotli(decoder) => feed(&mut **decoder, bytes).map(|()| &mut decoder.get_mut().ready),
            Coding::Zstandard(decoder) => decoder.push(bytes).map(|()| &mut decoder.sink.ready),
            Coding::Deflate(_) => return Ok(Vec::new()),
        };
        let ready = std::mem::take(ready.map_err(failure)?);
        self.has_output |= !ready.is_empty();
        Ok(ready)
    }

    /// Checks that nothing is missing at the end. What is cut off counts as
    /// complete with the older codings, as in other browsers.
    pub fn finish(&mut self) -> Result<(), Error> {
        let is_complete = match &mut self.coding {
            Coding::Brotli(decoder) => decoder.close().is_ok(),
            Coding::Zstandard(decoder) => decoder.is_complete(),
            // Counters often answer with nothing at all, but compressed.
            Coding::Gzip(decoder) => self.has_output || decoder.try_finish().is_ok(),
            Coding::Zlib(decoder) => self.has_output || decoder.try_finish().is_ok(),
            Coding::Raw(decoder) => self.has_output || decoder.try_finish().is_ok(),
            Coding::Deflate(_) => false,
        };
        if is_complete || !self.has_input {
            Ok(())
        } else {
            Err(failure(io::ErrorKind::UnexpectedEof.into()))
        }
    }
}

fn failure(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::FileTooLarge => Error::TooLarge,
        _ => Error::Network(format!("the response cannot be decompressed: {error}")),
    }
}

fn feed(decoder: &mut impl Write, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match decoder.write(bytes)? {
            // Whatever follows the end means nothing.
            0 => break,
            count => bytes = &bytes[count..],
        }
    }
    decoder.flush()
}

/// The library reads whole blocks, so this finds out where they end, and hands
/// them over one by one.
struct Zstandard {
    decoder: FrameDecoder,
    sink: Sink,
    waiting: Vec<u8>,
    state: Frame,
    buffer: Vec<u8>,
}

enum Frame {
    /// Between two frames.
    Outside,
    Inside {
        has_checksum: bool,
    },
    /// In one that is to be ignored, with this much to go.
    Skipped(usize),
}

impl Zstandard {
    fn new(sink: Sink) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(MAX_WINDOW);
        Self { decoder, sink, waiting: Vec::new(), state: Frame::Outside, buffer: Vec::new() }
    }

    fn is_complete(&self) -> bool {
        self.waiting.is_empty() && matches!(self.state, Frame::Outside)
    }

    fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.waiting.extend_from_slice(bytes);
        let waiting = std::mem::take(&mut self.waiting);
        let mut rest = waiting.as_slice();
        while let Some(count) = self.step(rest)? {
            rest = &rest[count..];
        }
        self.waiting = rest.to_vec();
        Ok(())
    }

    /// Reads one header or block. Returns how long that was, or `None` if it
    /// is not all there.
    /// <https://www.rfc-editor.org/rfc/rfc8878#section-3.1>
    fn step(&mut self, bytes: &[u8]) -> io::Result<Option<usize>> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        match self.state {
            Frame::Outside => {
                let Some((magic, rest)) = bytes.split_first_chunk::<4>() else { return Ok(None) };
                let magic = u32::from_le_bytes(*magic);
                if magic & 0xffff_fff0 == 0x184d_2a50 {
                    let Some((length, _)) = rest.split_first_chunk::<4>() else { return Ok(None) };
                    self.state = Frame::Skipped(u32::from_le_bytes(*length) as usize);
                    return Ok(Some(8));
                }
                if magic != 0xfd2f_b528 {
                    return Err(invalid());
                }
                let Some(&descriptor) = rest.first() else { return Ok(None) };
                let is_single = descriptor & 0x20 != 0;
                let dictionary = [0, 1, 2, 4][usize::from(descriptor & 3)];
                let size = [usize::from(is_single), 2, 4, 8][usize::from(descriptor >> 6)];
                let length = 5 + usize::from(!is_single) + dictionary + size;
                let Some(header) = bytes.get(..length) else { return Ok(None) };
                self.decoder.reset(header).map_err(io::Error::other)?;
                self.state = Frame::Inside { has_checksum: descriptor & 4 != 0 };
                Ok(Some(length))
            }
            Frame::Skipped(0) => {
                self.state = Frame::Outside;
                Ok(Some(0))
            }
            Frame::Skipped(left) => {
                let count = left.min(bytes.len());
                self.state = Frame::Skipped(left - count);
                Ok((count > 0).then_some(count))
            }
            Frame::Inside { has_checksum } => {
                let &[a, b, c, ..] = bytes else { return Ok(None) };
                let header = u32::from_le_bytes([a, b, c, 0]);
                let is_last = header & 1 != 0;
                // One repeated byte only has that.
                let content = if header >> 1 & 3 == 1 { 1 } else { (header >> 3) as usize };
                if content > MAX_BLOCK {
                    return Err(invalid());
                }
                let length = 3 + content + if is_last && has_checksum { 4 } else { 0 };
                let Some(mut block) = bytes.get(..length) else { return Ok(None) };
                self.buffer.resize(MAX_BLOCK, 0);
                loop {
                    let (_, count) =
                        self.decoder.decode_from_to(block, &mut self.buffer).map_err(io::Error::other)?;
                    self.sink.write_all(&self.buffer[..count])?;
                    block = &[];
                    if count == 0 {
                        break;
                    }
                }
                if is_last {
                    self.state = Frame::Outside;
                }
                Ok(Some(length))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;

    /// "hello hello hello hello " 200 times, with a checksum.
    fn text() -> Vec<u8> {
        b"hello hello hello hello ".repeat(200)
    }

    fn decode(name: &str, bytes: &[u8], step: usize, limit: u64) -> Result<Vec<u8>, Error> {
        let mut decoders = Decoder::all(name, limit);
        assert_eq!(decoders.len(), name.split(',').count());
        let mut out = Vec::new();
        for piece in bytes.chunks(step) {
            let mut piece = piece.to_vec();
            for decoder in &mut decoders {
                piece = decoder.push(&piece)?;
            }
            out.extend(piece);
        }
        decoders.iter_mut().try_for_each(Decoder::finish)?;
        Ok(out)
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn zstandard(bytes: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
    }

    #[test]
    fn pieces_of_any_size_can_be_read() {
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(&text()).unwrap();
        let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(&text()).unwrap();
        let twice = [zstandard(&text()), vec![0x50, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 9, 9]].concat();
        let all = [
            ("gzip", gzip(&text())),
            ("deflate", zlib.finish().unwrap()),
            ("deflate", raw.finish().unwrap()),
            ("zstd", twice),
            ("gzip, zstd", zstandard(&gzip(&text()))),
        ];
        for (name, bytes) in all {
            for step in [1, 7, 100_000] {
                assert_eq!(decode(name, &bytes, step, 1 << 20).unwrap(), text(), "{name} by {step}");
            }
        }
    }

    #[test]
    fn brotli_is_read() {
        // An uncompressed block, and an empty one at the end.
        let bytes = [0x0b, 0x02, 0x80, b'h', b'e', b'l', b'l', b'o', 0x03];
        assert_eq!(decode("br", &bytes, 1, 100).unwrap(), b"hello");
        assert!(decode("br", &bytes[..6], 1, 100).is_err());
    }

    #[test]
    fn what_arrived_can_be_used_at_once() {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"first").unwrap();
        encoder.flush().unwrap();
        let mut decoder = Decoder::all("gzip", 100).remove(0);
        assert_eq!(decoder.push(encoder.get_ref()).unwrap(), b"first");
    }

    #[test]
    fn small_bodies_cannot_fill_the_memory() {
        let zeros = vec![0; 4 << 20];
        for (name, bytes) in [("gzip", gzip(&zeros)), ("zstd", zstandard(&zeros))] {
            assert!(matches!(decode(name, &bytes, 1000, 1 << 20), Err(Error::TooLarge)), "{name}");
        }
    }

    #[test]
    fn nothing_can_be_compressed() {
        assert_eq!(decode("gzip", &gzip(b""), 1, 100).unwrap(), b"");
        assert!(decode("gzip", &gzip(b"")[..9], 1, 100).is_err());
        assert_eq!(decode("deflate", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1], 1, 100).unwrap(), b"");
        assert_eq!(decode("br", &[0x3b], 1, 100).unwrap(), b"");
        assert_eq!(decode("br", &[0x06], 1, 100).unwrap(), b"");
    }

    #[test]
    fn nonsense_is_an_error() {
        for name in ["gzip", "br", "zstd"] {
            assert!(decode(name, b"this is not compressed", 100, 1 << 20).is_err(), "{name}");
        }
        assert!(Decoder::all("gzip, unheard-of", 100).is_empty());
        assert!(decode("gzip", b"", 1, 1).unwrap().is_empty());
    }
}
