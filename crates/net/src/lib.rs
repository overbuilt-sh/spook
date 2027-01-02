//! Resource loading.
//!
//! Everything received here is untrusted. Responses are bounded in size and
//! time, a page from the network can never read local files, and what a page
//! may know about other origins is decided here.
//!
//! Reference: <https://fetch.spec.whatwg.org/>

mod cache;
mod clear;
mod client;
mod contents;
mod control;
mod cookies;
mod cors;
mod data;
mod dictionaries;
mod events;
mod file;
pub mod files;
mod framing;
mod http;
mod lent;
mod message;
mod metadata;
mod mime;
mod navigated;
mod policy;
pub mod ports;
pub mod private;
pub mod record;
mod resume;
mod server_timing;
mod service;
mod site;
mod socket;
mod strict;
pub mod trace;
mod transport;
mod types;
mod upload;
pub mod wire;

pub use client::{Client, Event, Loading};
pub use contents::{Bit, Builder as ContentsBuilder, Contents, ContentsReader, Inside, in_milliseconds};
pub use control::{Control, Controller, Reply, Said, Writer, relay};
pub use cookies::{Access, Change, Cookie, Cookies, SameSite, default_path, registrable};
pub use cors::is_simple;
pub use data::{base64 as from_base64, fetch as read_data};
pub use events::{EventStream, StreamMessage, StreamNews};
pub use file::{FILE_KINDS, kind_of, kind_of_file};
pub use files::Files;
pub use framing::allows_around;
pub use lent::{Lender, Lent, Ticket};
pub use message::{
    CacheMode, Credentials, KeptBlob, Load, Mode, Priority, Redirect, Request, Response, ResponseKind, Rest,
    Revisit, Routed, Times, Way,
};
pub use mime::MimeType;
pub use navigated::Navigated;
pub use policy::may_use;
pub use resume::StartsAgain;
pub use server_timing::Metric;
pub use service::{
    Changed, Done, Ended, Loads, Prefix, ScriptCookie, ScriptCookies, Tell, TellSocket, TellStream,
};
pub use site::{Place, is_same_site, site, site_of};
pub use socket::{End, Limits, Message, News, Order as SocketOrder, Reason, Received, Socket};
pub use spook_policy as policies;
pub use spook_policy::is_local;
pub use strict::StrictHosts;
pub use transport::trust_only;
pub use types::is_javascript;
pub use upload::Upload;
pub use url::{Origin, Url};

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;
use std::io::Read;

/// The same on each Mac: nobody has to know more about the computer.
#[cfg(target_os = "macos")]
macro_rules! platform {
    () => {
        "Macintosh; Intel Mac OS X 10_15_7"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! platform {
    () => {
        "X11; Linux x86_64"
    };
}

/// What sites get as the name of the browser. Some large ones send a page for
/// very old browsers to any name that they do not know, whatever it can do, so
/// this has the form of Safari's, as in the "WebKit" mode of the HTML standard.
/// Our own name is at its end.
pub const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (",
    platform!(),
    ") AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3 Safari/605.1.15 Spook/",
    env!("CARGO_PKG_VERSION")
);

/// The largest response body accepted.
pub const MAX_BODY: u64 = 32 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum Error {
    UnsupportedScheme(String),
    /// A page from the network asked for a local file.
    LocalFileBlocked,
    /// Another origin does not allow a page to see this.
    CrossOrigin(Cow<'static, str>),
    /// A policy forbids this.
    Blocked(Cow<'static, str>),
    TooLarge,
    File(#[serde(with = "wire::io_error")] std::io::Error),
    Network(String),
    /// The server may be another one than it should be, so it was told nothing.
    Insecure(Distrust, String),
    /// The answer is a page of another site, which another process has to show. It
    /// gets the answer with this number, see [`Request::answer`].
    Elsewhere(u64),
}

/// Why a server is not trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Distrust {
    /// Its certificate is too old.
    Expired,
    /// Its certificate is for a time that has yet to come.
    NotYetValid,
    /// Its certificate is for other names.
    WrongName,
    /// Nobody that is trusted has signed its certificate.
    UnknownIssuer,
    /// Whoever signed its certificate took that back.
    Revoked,
    /// It only knows ways to encrypt that are not safe anymore.
    OldEncryption,
    Other,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedScheme(scheme) => write!(f, "“{scheme}:” addresses are not supported"),
            Self::LocalFileBlocked => f.write_str("a web page may not open local files"),
            Self::CrossOrigin(reason) | Self::Blocked(reason) => f.write_str(reason),
            Self::TooLarge => f.write_str("the response is too large"),
            Self::File(error) => error.fmt(f),
            Self::Network(message) | Self::Insecure(_, message) => f.write_str(message),
            Self::Elsewhere(_) => f.write_str("this is for another process"),
        }
    }
}

impl std::error::Error for Error {}

/// Holds a request to the policies of who asks, for those that are answered
/// without the network.
pub fn prepare(request: &mut Request) -> Result<(), Error> {
    let first_url = request.url.clone();
    policy::prepare(request, &first_url, false)
}

fn read_bounded(reader: impl Read) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    reader.take(MAX_BODY + 1).read_to_end(&mut body).map_err(|e| Error::Network(e.to_string()))?;
    if body.len() as u64 > MAX_BODY { Err(Error::TooLarge) } else { Ok(body) }
}
