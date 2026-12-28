//! Files that go from one process to the other, as fast as that takes them.

use crate::lock;
use spook_net::StartsAgain;
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

/// How much of a file is on its way before the other side has to take it.
const WINDOW: usize = 4 << 20;
const PIECE: usize = 64 << 10;
/// How long to wait for more before whoever reads can look whether to go on.
const LOOK: Duration = Duration::from_millis(500);

/// What the side that has the file says.
pub enum Piece {
    Data(Vec<u8>),
    /// See [`StartsAgain`].
    Again(Option<u64>),
    End(Result<(), String>),
}

/// What the side that wants the file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    Bytes(usize),
    /// Nobody wants more.
    Stop,
}

/// How much is on its way, and whether nobody wants it any more.
#[derive(Default)]
pub struct Flow(Mutex<(usize, bool)>, Condvar);

impl Flow {
    pub fn hear(&self, taken: Taken) {
        let mut state = lock(&self.0);
        match taken {
            Taken::Bytes(bytes) => state.0 = state.0.saturating_sub(bytes),
            Taken::Stop => state.1 = true,
        }
        self.1.notify_all();
    }

    /// Waits for room. Returns false if nobody wants more.
    fn wait(&self, bytes: usize) -> bool {
        let is_full = |state: &mut (usize, bool)| state.0 >= WINDOW && !state.1;
        let mut state = self.1.wait_while(lock(&self.0), is_full).unwrap_or_else(PoisonError::into_inner);
        state.0 += bytes;
        !state.1
    }

    /// Reads a file and passes it on, which takes until all of it is on its way.
    /// `say` returns whether anyone is there.
    pub fn send(&self, mut file: impl Read, say: impl Fn(Piece) -> bool) {
        let mut buffer = vec![0; PIECE];
        let result = loop {
            match file.read(&mut buffer) {
                Ok(0) => break Ok(()),
                Ok(count) => {
                    if !self.wait(count) || !say(Piece::Data(buffer[..count].to_vec())) {
                        break Ok(());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    if lock(&self.0).1 {
                        break Ok(());
                    }
                }
                Err(error) if again(&error).is_some() => {
                    if !again(&error).is_some_and(|size| say(Piece::Again(size))) {
                        break Ok(());
                    }
                }
                Err(error) => break Err(error.to_string()),
            }
        };
        say(Piece::End(result));
    }
}

/// What size a file has now, if that is known, once it starts again.
fn again(error: &io::Error) -> Option<Option<u64>> {
    Some(error.get_ref()?.downcast_ref::<StartsAgain>()?.size)
}

/// Where the pieces of a file go to.
pub struct Inlet {
    pieces: mpsc::Sender<Result<Vec<u8>, io::Error>>,
    unread: Arc<AtomicUsize>,
}

/// A file that arrives.
pub struct Arriving {
    pieces: mpsc::Receiver<Result<Vec<u8>, io::Error>>,
    unread: Arc<AtomicUsize>,
    piece: Vec<u8>,
    at: usize,
    tell: Box<dyn Fn(Taken) + Send>,
}

/// A file from the other side, which hears from `tell` how that is read.
pub fn arriving(tell: impl Fn(Taken) + Send + 'static) -> (Inlet, Arriving) {
    let ((sender, pieces), unread) = (channel(), Arc::<AtomicUsize>::default());
    let inlet = Inlet { pieces: sender, unread: unread.clone() };
    (inlet, Arriving { pieces, unread, piece: Vec::new(), at: 0, tell: Box::new(tell) })
}

impl Inlet {
    /// Returns false if the other side sends more than it may. That nobody reads
    /// it any more is told to it elsewhere.
    #[must_use]
    pub fn push(&self, piece: Vec<u8>) -> bool {
        let unread = self.unread.fetch_add(piece.len(), Ordering::Relaxed) + piece.len();
        let _ = self.pieces.send(Ok(piece));
        unread <= 2 * WINDOW
    }

    /// What comes next is the first of it again.
    pub fn again(&self, size: Option<u64>) {
        let _ = self.pieces.send(Err(io::Error::other(StartsAgain { size })));
    }

    /// Dropping this without an error is the end as well.
    pub fn fail(self, reason: String) {
        let _ = self.pieces.send(Err(io::Error::other(reason)));
    }
}

impl Read for Arriving {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.at == self.piece.len() {
            // Nobody sends any more after the end.
            let piece = match self.pieces.recv_timeout(LOOK) {
                Ok(piece) => piece,
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(io::ErrorKind::Interrupted.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
            };
            (self.piece, self.at) = (piece?, 0);
            self.unread.fetch_sub(self.piece.len(), Ordering::Relaxed);
            (self.tell)(Taken::Bytes(self.piece.len()));
        }
        let count = (self.piece.len() - self.at).min(buffer.len());
        buffer[..count].copy_from_slice(&self.piece[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

impl Drop for Arriving {
    fn drop(&mut self) {
        (self.tell)(Taken::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_arrive_no_faster_than_they_are_read() {
        let flow = Arc::<Flow>::default();
        let own = flow.clone();
        let (inlet, mut file) = arriving(move |taken| own.hear(taken));
        let all: Vec<u8> = (0..3 * WINDOW).map(|at| (at / 1000) as u8).collect();
        let sent = all.clone();
        std::thread::spawn(move || {
            let inlet = Mutex::new(Some(inlet));
            flow.send(&sent[..], |piece| match piece {
                Piece::Data(data) => lock(&inlet).as_ref().is_some_and(|inlet| inlet.push(data)),
                Piece::Again(_) => false,
                Piece::End(_) => lock(&inlet).take().is_some(),
            });
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(file.unread.load(Ordering::Relaxed) <= WINDOW + PIECE);
        let mut seen = Vec::new();
        file.read_to_end(&mut seen).unwrap();
        assert!(seen == all);
    }

    /// The server had another version once the connection was back.
    #[test]
    fn files_that_start_again_say_so_on_the_other_side() {
        struct Broken(Vec<io::Result<&'static [u8]>>);
        impl Read for Broken {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let Some(next) = self.0.pop() else { return Ok(0) };
                next.map(|part| {
                    buffer[..part.len()].copy_from_slice(part);
                    part.len()
                })
            }
        }
        let again = Err(io::Error::other(StartsAgain { size: Some(3) }));
        let file = Broken(vec![Ok(b"new"), again, Err(io::ErrorKind::Interrupted.into()), Ok(b"old")]);
        let (inlet, mut arrived) = arriving(|_| ());
        Flow::default().send(file, |piece| match piece {
            Piece::Data(data) => inlet.push(data),
            Piece::Again(size) => {
                inlet.again(size);
                true
            }
            Piece::End(result) => result.is_ok(),
        });
        drop(inlet);
        let mut buffer = [0; 8];
        assert_eq!(arrived.read(&mut buffer).unwrap(), 3);
        assert_eq!(super::again(&arrived.read(&mut buffer).unwrap_err()), Some(Some(3)));
        assert_eq!((arrived.read(&mut buffer).unwrap(), &buffer[..3]), (3, &b"new"[..]));
        assert_eq!(arrived.read(&mut buffer).unwrap(), 0);
    }

    #[test]
    fn who_sends_too_much_is_found_out() {
        let (inlet, _file) = arriving(|_| ());
        assert!((0..8).all(|_| inlet.push(vec![0; 1 << 20])));
        assert!(!inlet.push(vec![0; 1]));
    }
}
