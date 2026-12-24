//! <https://compression.spec.whatwg.org/>

use super::text::around;
use super::transform::{self, Transformer};
use super::{new_promise, promise_of, reject, resolve};
use crate::html::encoding::new_bytes;
use crate::jobs;
use crate::webidl::{Cx, Interface, interface};
use brotli::CompressorWriter;
use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc};
use flate2::write::{DeflateEncoder, GzDecoder, GzEncoder, ZlibEncoder};
use flate2::{Compression, Decompress, FlushDecompress, Status};
use spook_js::{Error, JsResult, Value};
use std::cell::RefCell;
use std::io::{self, Write};

/// Chunks from this size on are given to another thread.
const LARGE: usize = 16 << 10;
/// How much room for results there is at least.
const ROOM: usize = 16 << 10;
/// What takes about as long as the other formats, and is smaller.
const BROTLI_QUALITY: u32 = 5;
const BROTLI_WINDOW: u32 = 22;

type Brotli = BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>;

/// Something that changes bytes while they pass.
enum Coder {
    Deflate(ZlibEncoder<Vec<u8>>),
    DeflateRaw(DeflateEncoder<Vec<u8>>),
    Gzip(GzEncoder<Vec<u8>>),
    Brotli(Box<CompressorWriter<Vec<u8>>>),
    /// With whether the end was there.
    Inflate(Decompress, bool),
    Gunzip(Box<GzDecoder<Vec<u8>>>),
    Unbrotli(Box<Brotli>, bool),
}

impl Coder {
    fn compress(format: &str) -> Option<Self> {
        let level = Compression::default();
        Some(match format {
            "deflate" => Self::Deflate(ZlibEncoder::new(Vec::new(), level)),
            "deflate-raw" => Self::DeflateRaw(DeflateEncoder::new(Vec::new(), level)),
            "gzip" => Self::Gzip(GzEncoder::new(Vec::new(), level)),
            "brotli" => {
                let coder = CompressorWriter::new(Vec::new(), 4096, BROTLI_QUALITY, BROTLI_WINDOW);
                Self::Brotli(Box::new(coder))
            }
            _ => return None,
        })
    }

    fn decompress(format: &str) -> Option<Self> {
        Some(match format {
            "deflate" => Self::Inflate(Decompress::new(true), false),
            "deflate-raw" => Self::Inflate(Decompress::new(false), false),
            "gzip" => Self::Gunzip(Box::new(GzDecoder::new(Vec::new()))),
            "brotli" => {
                let new = StandardAlloc::default;
                let state = BrotliState::new(new(), new(), new());
                Self::Unbrotli(Box::new(state), false)
            }
            _ => return None,
        })
    }

    /// What is known with these bytes, and whether they were fine. Even if
    /// not, what came before the mistake counts.
    fn push(&mut self, bytes: &[u8]) -> (Vec<u8>, io::Result<()>) {
        let mut out = Vec::new();
        let result = match self {
            Self::Deflate(coder) => coder.write_all(bytes),
            Self::DeflateRaw(coder) => coder.write_all(bytes),
            Self::Gzip(coder) => coder.write_all(bytes),
            Self::Brotli(coder) => coder.write_all(bytes),
            // This takes nothing after the end, which is a mistake here.
            Self::Gunzip(coder) => coder.write_all(bytes).and_then(|()| coder.flush()),
            Self::Inflate(coder, is_done) => inflate(coder, is_done, bytes, &mut out),
            Self::Unbrotli(coder, is_done) => unbrotli(coder, is_done, bytes, &mut out),
        };
        (self.take().unwrap_or(out), result)
    }

    /// The rest.
    fn finish(&mut self) -> (Vec<u8>, io::Result<()>) {
        let result = match self {
            Self::Deflate(coder) => coder.try_finish(),
            Self::DeflateRaw(coder) => coder.try_finish(),
            Self::Gzip(coder) => coder.try_finish(),
            Self::Brotli(coder) => {
                let empty = CompressorWriter::new(Vec::new(), 1, 0, 10);
                return (std::mem::replace(&mut **coder, empty).into_inner(), Ok(()));
            }
            Self::Gunzip(coder) => coder.try_finish(),
            Self::Inflate(_, true) | Self::Unbrotli(_, true) => Ok(()),
            Self::Inflate(..) | Self::Unbrotli(..) => Err(io::ErrorKind::UnexpectedEof.into()),
        };
        (self.take().unwrap_or_default(), result)
    }

    fn take(&mut self) -> Option<Vec<u8>> {
        Some(std::mem::take(match self {
            Self::Deflate(coder) => coder.get_mut(),
            Self::DeflateRaw(coder) => coder.get_mut(),
            Self::Gzip(coder) => coder.get_mut(),
            Self::Brotli(coder) => coder.get_mut(),
            Self::Gunzip(coder) => coder.get_mut(),
            Self::Inflate(..) | Self::Unbrotli(..) => return None,
        }))
    }
}

fn inflate(
    coder: &mut Decompress,
    is_done: &mut bool,
    mut bytes: &[u8],
    out: &mut Vec<u8>,
) -> io::Result<()> {
    while !*is_done {
        out.reserve(ROOM.max(bytes.len()));
        let before = (coder.total_in(), coder.total_out());
        let status = coder.decompress_vec(bytes, out, FlushDecompress::None)?;
        bytes = &bytes[(coder.total_in() - before.0) as usize..];
        *is_done = status == Status::StreamEnd;
        // It can stop early with input and room left, so only this tells.
        if before == (coder.total_in(), coder.total_out()) {
            break;
        }
    }
    nothing_left(bytes)
}

fn unbrotli(coder: &mut Brotli, is_done: &mut bool, bytes: &[u8], out: &mut Vec<u8>) -> io::Result<()> {
    let (mut left, mut read, mut written, mut total) = (bytes.len(), 0, 0, 0);
    while !*is_done {
        out.resize(written + ROOM.max(written), 0);
        let mut room = out.len() - written;
        let result = BrotliDecompressStream(
            &mut left,
            &mut read,
            bytes,
            &mut room,
            &mut written,
            out,
            &mut total,
            coder,
        );
        match result {
            BrotliResult::NeedsMoreOutput => {}
            BrotliResult::NeedsMoreInput => break,
            BrotliResult::ResultSuccess => *is_done = true,
            BrotliResult::ResultFailure => {
                out.truncate(written);
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    out.truncate(written);
    nothing_left(&bytes[read..])
}

fn nothing_left(bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() { Ok(()) } else { Err(io::ErrorKind::InvalidData.into()) }
}

/// Empty while another thread uses it, during which no other chunk comes.
pub struct Compress(RefCell<Option<Coder>>);

fn pass_on(cx: &mut Cx, stream: Value, (out, result): (Vec<u8>, io::Result<()>)) -> JsResult {
    if !out.is_empty() {
        let chunk = new_bytes(cx, out)?;
        transform::enqueue(cx, stream, chunk)?;
    }
    match result {
        Ok(()) => Ok(Value::Undefined),
        Err(_) => cx.type_error("The data is not in this format"),
    }
}

/// Returns a promise.
pub fn write(cx: &mut Cx, stream: Value, state: &std::rc::Rc<Compress>, chunk: Value) -> Value {
    let is_shared = chunk.as_object().is_some_and(|object| cx.vm.is_shared_buffer(object));
    let bytes = cx.vm.buffer_source_bytes(chunk).filter(|_| !is_shared);
    let Some(bytes) = bytes else {
        let result = cx.type_error("The chunk must be an ArrayBuffer or a view of one");
        return promise_of(cx, result);
    };
    let Some(mut coder) = state.0.take() else { return new_promise(cx) };
    if bytes.len() < LARGE {
        let made = coder.push(&bytes);
        state.0.replace(Some(coder));
        let result = pass_on(cx, stream, made);
        return promise_of(cx, result);
    }
    let (promise, state) = (new_promise(cx), state.clone());
    let work = move || {
        let made = coder.push(&bytes);
        (coder, made)
    };
    jobs::start(cx, vec![promise, stream], work, move |cx, values, result| {
        let result = match result {
            Some((coder, made)) => {
                state.0.replace(Some(coder));
                pass_on(cx, values[1], made)
            }
            None => cx.type_error("The browser failed at this"),
        };
        match result {
            Ok(value) => resolve(cx, values[0], value),
            Err(Error::Exception(error)) => reject(cx, values[0], error),
            Err(Error::Terminated) => {}
        }
    });
    promise
}

pub fn flush(cx: &mut Cx, stream: Value, state: &Compress) -> JsResult {
    let Some(mut coder) = state.0.take() else { return Ok(Value::Undefined) };
    pass_on(cx, stream, coder.finish())
}

fn construct(cx: &mut Cx, coder: fn(&str) -> Option<Coder>) -> JsResult {
    let format = cx.string(0)?;
    let Some(coder) = coder(&format) else {
        return cx.type_error("This is not the name of a compression format");
    };
    around(cx, Transformer::Compress(Compress(RefCell::new(Some(coder))).into()))
}

pub const COMPRESSION_STREAM: Interface = interface("CompressionStream")
    .everywhere()
    .constructor(1, |cx| construct(cx, Coder::compress))
    .members(super::text::SIDES);

pub const DECOMPRESSION_STREAM: Interface = interface("DecompressionStream")
    .everywhere()
    .constructor(1, |cx| construct(cx, Coder::decompress))
    .members(super::text::SIDES);

#[cfg(test)]
mod tests {
    use super::*;

    const FORMATS: [&str; 4] = ["deflate", "deflate-raw", "gzip", "brotli"];

    fn run(mut coder: Coder, bytes: &[u8], step: usize) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        for piece in bytes.chunks(step) {
            let (out, result) = coder.push(piece);
            all.extend(out);
            result?;
        }
        let (out, result) = coder.finish();
        all.extend(out);
        result.map(|()| all)
    }

    #[test]
    fn everything_comes_back() {
        let text: Vec<u8> = (0..60_000_u32).flat_map(|n| (n % 977).to_string().into_bytes()).collect();
        for format in FORMATS {
            for (text, step) in [(&text[..], 1 << 20), (&text, 1000), (&text[..500], 1), (&[], 1)] {
                let small = run(Coder::compress(format).unwrap(), text, step).unwrap();
                let decode = |bytes: &[u8]| run(Coder::decompress(format).unwrap(), bytes, step);
                assert!(text.len() < 500 || small.len() < text.len());
                assert_eq!(decode(&small).unwrap(), text, "{format} by {step}");
                assert!(decode(&small[..small.len() - 1]).is_err(), "{format} by {step}, cut off");
                assert!(decode(&[&small[..], &[0]].concat()).is_err(), "{format} by {step}, and more");
            }
        }
    }
}
