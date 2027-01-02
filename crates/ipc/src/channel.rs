//! A connection between two processes that also carries open files.

use crate::{Error, MAX_MESSAGE, decode, encode};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

/// An open file, or memory, that another process can be given.
pub type Handle = OwnedFd;

/// How many handles a message can bring.
const MAX_HANDLES: usize = 4;
/// The length of the message, and how many handles come with it.
const HEADER: usize = 5;

/// How many bytes can be on their way in a [`Channel::wide_pair`].
const WIDE: usize = 1 << 20;

/// One end. It can be split, so that one thread reads and another one writes.
pub struct Channel {
    pub sender: Sender,
    pub receiver: Receiver,
}

/// The other side hears of it when this is let go, even if there still is the
/// [`Receiver`].
pub struct Sender(UnixStream);

pub struct Receiver(UnixStream, usize);

impl Channel {
    /// This end, and the other one to give to a process.
    pub fn pair() -> Result<(Self, Handle), Error> {
        let (own, other) = UnixStream::pair()?;
        Ok((Self::new(own)?, other.into()))
    }

    /// The same for a lot at once. Without this, macOS passes on 8 KB at a time.
    pub fn wide_pair() -> Result<(Self, Handle), Error> {
        let (own, other) = Self::pair()?;
        for end in [own.sender.0.as_fd(), other.as_fd()] {
            // It works with less room as well.
            let _ = set_socket_send_buffer_size(end, WIDE);
            let _ = set_socket_recv_buffer_size(end, WIDE);
        }
        Ok((own, other))
    }

    /// The end that this process was given.
    pub fn from_handle(handle: Handle) -> Result<Self, Error> {
        Self::new(handle.into())
    }

    fn new(stream: UnixStream) -> Result<Self, Error> {
        Ok(Self { sender: Sender(stream.try_clone()?), receiver: Receiver(stream, MAX_MESSAGE) })
    }
}

impl Sender {
    /// Waits while the other side does not read, so this is not for threads
    /// that have to go on.
    pub fn send(&mut self, message: &impl Serialize, handles: &[BorrowedFd]) -> Result<(), Error> {
        let bytes = encode(message)?;
        if handles.len() > MAX_HANDLES {
            return Err(Error::Broken("a message has too many handles"));
        }
        let mut header = [0; HEADER];
        let length = u32::try_from(bytes.len()).map_err(|_| Error::Broken("a message is too long"))?;
        header[..4].copy_from_slice(&length.to_le_bytes());
        header[4] = handles.len() as u8;
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_HANDLES))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !handles.is_empty() && !control.push(SendAncillaryMessage::ScmRights(handles)) {
            return Err(Error::Broken("a message has too many handles"));
        }
        let sent = loop {
            let parts = [IoSlice::new(&header), IoSlice::new(&bytes)];
            match sendmsg(&self.0, &parts, &mut control, SendFlags::empty()) {
                Err(rustix::io::Errno::INTR) => {}
                sent => break sent.map_err(std::io::Error::from)?,
            }
        };
        // The handles are on their way with the first byte.
        if sent < HEADER {
            self.0.write_all(&header[sent..])?;
        }
        self.0.write_all(&bytes[sent.saturating_sub(HEADER)..])?;
        Ok(())
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        // This only fails if the other side is gone already.
        let _ = self.0.shutdown(Shutdown::Write);
    }
}

impl Receiver {
    /// How long messages can be at most, if that is not [`MAX_MESSAGE`].
    pub fn allow(&mut self, bytes: usize) {
        self.1 = bytes;
    }

    /// Waits for the next message.
    pub fn receive<T: DeserializeOwned>(&mut self) -> Result<(T, Vec<Handle>), Error> {
        let mut header = [0; HEADER];
        let mut handles = Vec::new();
        let mut filled = 0;
        // Only the header is read here, as handles of the next message could
        // get lost otherwise.
        while filled < HEADER {
            let count = self.receive_part(&mut header[filled..], &mut handles)?;
            if count == 0 {
                return Err(Error::Closed);
            }
            filled += count;
        }
        let [a, b, c, d, count] = header;
        let length = u32::from_le_bytes([a, b, c, d]) as usize;
        if length > self.1 {
            return Err(Error::Broken("a message is too long"));
        }
        if count as usize != handles.len() {
            return Err(Error::Broken("handles are missing or were not announced"));
        }
        // Memory is only taken for what is really there.
        let mut bytes = Vec::new();
        (&self.0).take(length as u64).read_to_end(&mut bytes)?;
        if bytes.len() < length {
            return Err(Error::Closed);
        }
        Ok((decode(&bytes)?, handles))
    }

    fn receive_part(&self, buffer: &mut [u8], handles: &mut Vec<Handle>) -> Result<usize, Error> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_HANDLES))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let received = loop {
            match recvmsg(&self.0, &mut [IoSliceMut::new(buffer)], &mut control, RecvFlags::empty()) {
                Err(rustix::io::Errno::INTR) => {}
                received => break received.map_err(std::io::Error::from)?,
            }
        };
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(all) = message {
                handles.extend(all);
            }
        }
        // Programs that this process starts have no business with them.
        for handle in handles.iter() {
            fcntl_setfd(handle.as_fd(), FdFlags::CLOEXEC).map_err(std::io::Error::from)?;
        }
        if received.flags.contains(ReturnFlags::CTRUNC) || handles.len() > MAX_HANDLES {
            return Err(Error::Broken("a message has too many handles"));
        }
        Ok(received.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Seek;

    fn both() -> (Channel, Channel) {
        let (own, other) = Channel::pair().unwrap();
        (own, Channel::from_handle(other).unwrap())
    }

    #[test]
    fn messages_arrive_in_order() {
        let (mut own, mut other) = both();
        // More than fits into the connection at once.
        let long = "long ".repeat(1 << 20);
        let sent = long.clone();
        let writer = std::thread::spawn(move || {
            own.sender.send(&"first", &[]).unwrap();
            own.sender.send(&sent, &[]).unwrap();
            own.sender.send(&"last", &[]).unwrap();
        });
        for expected in ["first", &long, "last"] {
            assert!(other.receiver.receive::<String>().unwrap().0 == expected);
        }
        writer.join().unwrap();
        assert!(matches!(other.receiver.receive::<String>(), Err(Error::Closed)));
    }

    #[test]
    fn open_files_come_with_their_message() {
        let (mut own, mut other) = both();
        let path = std::env::temp_dir().join(format!("spook-ipc-{}", std::process::id()));
        let mut file = File::options().read(true).write(true).create_new(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(b"content").unwrap();
        file.rewind().unwrap();
        own.sender.send(&1, &[]).unwrap();
        own.sender.send(&2, &[file.as_fd()]).unwrap();
        own.sender.send(&3, &[]).unwrap();
        assert!(matches!(other.receiver.receive::<i32>(), Ok((1, handles)) if handles.is_empty()));
        let (number, mut handles) = other.receiver.receive::<i32>().unwrap();
        assert_eq!((number, handles.len()), (2, 1));
        let mut text = String::new();
        File::from(handles.remove(0)).read_to_string(&mut text).unwrap();
        assert_eq!(text, "content");
        assert!(matches!(other.receiver.receive::<i32>(), Ok((3, handles)) if handles.is_empty()));
    }

    #[test]
    fn rules_are_kept() {
        let broken = |bytes: &[u8]| {
            let (mut own, mut other) = both();
            own.sender.0.write_all(bytes).unwrap();
            drop(own);
            other.receiver.receive::<String>().unwrap_err()
        };
        assert!(matches!(broken(&[0xff, 0xff, 0xff, 0xff, 0]), Error::Broken("a message is too long")));
        assert!(matches!(broken(&[1, 0, 0, 0, 1, 0]), Error::Broken(why) if why.starts_with("handles")));
        assert!(matches!(broken(&[1, 0, 0, 0, 0, 9]), Error::Broken(why) if why.ends_with("no sense")));
        assert!(matches!(broken(&[9, 0, 0, 0, 0, 8, b'a']), Error::Closed));
        assert!(matches!(broken(&[9, 0]), Error::Closed));
        let (mut own, _other) = both();
        let file = File::open("/dev/null").unwrap();
        assert!(own.sender.send(&1, &[file.as_fd(); MAX_HANDLES + 1]).is_err());
    }
}
