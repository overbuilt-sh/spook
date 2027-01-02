//! What the two sides say.

use serde::{Deserialize, Serialize};
use spook_net::policies::{Report, Space, Violation};
use spook_net::{
    Changed, End, Error, Limits, Load, Place, Request, Response, Said, ScriptCookie, Ticket, Url, ports, wire,
};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::SocketAddr;
use std::time::SystemTime;

/// Larger bodies go in several messages.
pub const PIECE: usize = 1 << 20;
/// The largest body that a page can send, or message of a socket.
pub const MAX_BODY: usize = 512 << 20;
/// Loads, sockets, streams and questions, each with numbers of their own kind.
/// Whoever begins something counts up.
pub type Id = u64;

/// What the pages say.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// A part of the body of the message that comes next.
    Part(#[serde(with = "wire::vec")] Vec<u8>),
    Load {
        id: Id,
        request: Box<Request>,
        /// Whether the parts before are its body.
        has_body: bool,
        /// Who may answer it instead of a server.
        controller: Controlled,
    },
    /// Nobody wants it any more.
    StopLoad(Id),
    /// Lets it go on when the process ends.
    KeepLoad(Id),
    /// This much of a file was read.
    TookFile(Id, usize),
    StopFile(Id),
    /// Something that a service worker says about a request, by the number that
    /// it was asked with.
    Said(Id, Said),
    Preconnect {
        url: Url,
        place: Option<Place>,
        with_credentials: bool,
        reach: Space,
    },
    PrepareName {
        url: Url,
        place: Option<Place>,
    },
    OpenSocket {
        id: Id,
        request: Box<Request>,
        origin: String,
        protocols: Vec<String>,
        limits: Limits,
    },
    /// The parts before are the message.
    SendToSocket {
        id: Id,
        is_text: bool,
    },
    CloseSocket(Id, Option<(u16, String)>),
    TookFromSocket(Id, usize),
    KeepCookies(Id),
    DropSocket(Id),
    Listen {
        id: Id,
        request: Box<Request>,
    },
    /// The oldest message of a stream was read.
    TookFromStream(Id),
    DropStream(Id),
    /// The next part of a body, like [`Self::Part`], from a file of the user.
    PartOfFile {
        number: u64,
        start: u64,
        size: u64,
    },
    /// Such a file is not needed any more.
    EndFile(u64),
    /// Opens ports for a call.
    OpenPorts(Id, Box<ports::Settings>),
    FindAddress {
        id: Id,
        number: u64,
        host: String,
        port: u16,
    },
    SendPacket {
        id: Id,
        from: SocketAddr,
        to: SocketAddr,
        #[serde(with = "wire::vec")]
        bytes: Vec<u8>,
    },
    /// So many bytes of packets were read, the oldest ones first.
    TookPackets(Id, usize),
    ClosePorts(Id),
    /// Tells from now on when cookies change.
    WatchCookies,
    /// The parts before are the text.
    WriteArea(String),
    ForgetArea(String),
    /// The page waits for the answer.
    Question(Id, Question),
}

/// See [`spook_net::Control`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Controlled {
    Unknown,
    Nobody,
    /// Somebody in the process that asks.
    Here,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Question {
    CookieText(Url, Place),
    Cookies(Url, Place),
    SetCookie(Url, Place, String),
    CookieChanges(Vec<(Url, Place)>, u64),
    StorageToClear,
    /// Whether everything that was said before is done.
    Finish,
    NoteChallenge(Url),
    /// The parts before are a body for the process that will show this address.
    LeaveBody(Url),
    Area(String),
    AreaSizes,
    /// One of [`spook_storage::DIRECTORIES`], by its index.
    Archive(u8, ArchiveQuestion),
    /// About a file or directory that the user gave to the page.
    File(u64, FileQuestion),
}

/// See [`spook_net::Lender`].
#[derive(Debug, Serialize, Deserialize)]
pub enum FileQuestion {
    Read { start: u64, size: u64 },
    Look(Vec<String>),
    List(Vec<String>),
}

/// See [`spook_storage::Archive`].
#[derive(Debug, Serialize, Deserialize)]
pub enum ArchiveQuestion {
    Open(String, Option<String>),
    Remove(String, Option<String>),
    PutAside(String, Option<String>),
    Draft(String),
    Replace(String),
    Size(String),
    Sizes,
    Parts(String),
}

impl ArchiveQuestion {
    /// The storage key that it is about, if it is only one.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Sizes => None,
            Self::Open(key, _)
            | Self::Remove(key, _)
            | Self::PutAside(key, _)
            | Self::Draft(key)
            | Self::Replace(key)
            | Self::Size(key)
            | Self::Parts(key) => Some(key),
        }
    }
}

/// What the browser says.
#[derive(Debug, Serialize, Deserialize)]
pub enum Tell {
    /// The first message.
    Hello {
        version: u32,
        keeps_data: bool,
        has_archives: bool,
    },
    /// A part of the body of the message that comes next.
    Part(#[serde(with = "wire::vec")] Vec<u8>),
    Start {
        id: Id,
        response: Box<Response>,
        /// Whether the body is a file, which comes on its own.
        is_file: bool,
    },
    Data(Id, #[serde(with = "wire::vec")] Vec<u8>),
    /// The last count of encoded bytes, which may have changed since Start.
    End(Id, Result<(), Error>, Option<usize>),
    /// So many bytes of the body of the request were sent.
    Uploaded(Id, usize),
    /// What the policies of a request did not allow, or those around it.
    Noted {
        id: Id,
        is_around: bool,
        found: (Vec<Violation>, Vec<Report>),
    },
    File(Id, #[serde(with = "wire::vec")] Vec<u8>),
    /// It starts again, with this size if that is known.
    FileAgain(Id, Option<u64>),
    EndFile(Id, Result<(), String>),
    /// Asks whoever answers instead of a server. The first number is that of
    /// the load, the second that of this question.
    /// Without the body, but says whether there is one. The page has it.
    AskController(Id, Id, Box<Request>, bool),
    /// The answer to that is of no use any more.
    LeaveController(Id),
    Socket(Id, SocketNews),
    Stream(Id, StreamNews),
    /// One connection of a stream is over.
    StreamEnded(Id, Box<Load>),
    Ports(Id, PortNews),
    CookiesChanged,
    Answer(Id, Answer),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum SocketNews {
    Cookies,
    Open {
        protocol: String,
        extensions: String,
    },
    /// The parts before are the message.
    Message {
        is_text: bool,
    },
    Sent(usize),
    Closing,
    Closed(End),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum StreamNews {
    Open,
    /// The parts before are the text.
    Message {
        kind: String,
        id: String,
        origin: String,
    },
    Interrupted,
    Failed,
}

/// See [`ports::News`].
#[derive(Debug, Serialize, Deserialize)]
pub enum PortNews {
    Own(ports::Own),
    Problem {
        url: String,
        code: u16,
        text: String,
    },
    Gathered,
    Found {
        number: u64,
        address: SocketAddr,
    },
    Packet {
        from: SocketAddr,
        to: SocketAddr,
        #[serde(with = "wire::vec")]
        bytes: Vec<u8>,
    },
}

/// See [`spook_net::Inside`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Inside {
    Directory,
    File(Ticket, Option<SystemTime>),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Text(String),
    /// The parts before are the text.
    LongText,
    Flag(bool),
    Number(u64),
    Cookies(Vec<ScriptCookie>),
    /// And what was seen until now.
    Changes(Vec<Changed>, u64),
    Names(Vec<String>),
    AreaSizes(HashMap<String, u64>),
    Size(Option<u64>),
    Sizes(BTreeMap<String, u64>),
    Parts(Vec<(String, u64)>),
    /// Comes with an open file.
    File,
    /// The parts before are what was read.
    Bytes,
    Inside(Option<Inside>),
    Listed(Vec<(String, bool)>),
    Done,
    Failed(#[serde(with = "wire::io_error")] io::Error),
}
