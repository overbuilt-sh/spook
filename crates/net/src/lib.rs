//! Resource loading.
//!
//! Everything received here is untrusted. Responses are bounded in size and
//! time, a page from the network can never read local files, and what a page
//! may know about other origins is decided here.
//!
//! Reference: <https://fetch.spec.whatwg.org/>
//!
//! Not supported yet: caching, and streaming of anything but files.

mod clear;
mod cookies;
mod cors;
mod data;
mod file;
mod http;
mod message;
mod metadata;
mod policy;
pub mod record;
mod site;
mod slots;
mod socket;
mod strict;
mod types;

pub use cookies::{Access, Change, Cookie, Cookies, SameSite, default_path, registrable};
pub use cors::is_simple;
pub use file::kind_of;
pub use http::trust_only;
pub use message::{Credentials, Load, Mode, Redirect, Request, Response, ResponseKind, Rest, Times};
pub use policy::may_use;
pub use site::{Place, is_same_site, site, site_of};
pub use socket::{End, Message, News, Received, Socket};
pub use spook_policy as policies;
pub use spook_policy::is_local;
pub use strict::StrictHosts;
pub use types::is_javascript;
pub use url::{Origin, Url};

use std::fmt;
use std::io::Read;

pub const USER_AGENT: &str = concat!("Mozilla/5.0 (compatible; Spook/", env!("CARGO_PKG_VERSION"), ")");

/// The largest response body accepted.
const MAX_BODY: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    UnsupportedScheme(String),
    /// A page from the network asked for a local file.
    LocalFileBlocked,
    /// Another origin does not allow a page to see this.
    CrossOrigin(&'static str),
    /// A policy forbids this.
    Blocked(&'static str),
    TooLarge,
    File(std::io::Error),
    Network(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedScheme(scheme) => write!(f, "“{scheme}:” addresses are not supported"),
            Self::LocalFileBlocked => f.write_str("a web page may not open local files"),
            Self::CrossOrigin(reason) | Self::Blocked(reason) => f.write_str(reason),
            Self::TooLarge => f.write_str("the response is too large"),
            Self::File(error) => error.fmt(f),
            Self::Network(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub use data::fetch as read_data;

/// Loads something, blocking until it is complete.
/// <https://fetch.spec.whatwg.org/#main-fetch>
pub fn fetch(request: &Request, cookies: &Cookies) -> Result<Response, Error> {
    let mut request = request.clone();
    prepare(&mut request)?;
    let response = answer(&request, cookies)?;
    types::check(&request, &response)?;
    policy::check(&request, &response)?;
    Ok(response)
}

/// Holds a request to the policies of who asks, for those that are answered
/// without the network.
pub fn prepare(request: &mut Request) -> Result<(), Error> {
    let first_url = request.url.clone();
    policy::prepare(request, &first_url, false)
}

fn answer(request: &Request, cookies: &Cookies) -> Result<Response, Error> {
    match request.url.scheme() {
        "http" | "https" => http::fetch(request, cookies),
        "data" => data::fetch(&request.url),
        "file" => {
            if request.client.as_ref().is_some_and(|client| client.scheme() != "file") {
                return Err(Error::LocalFileBlocked);
            }
            if matches!(request.mode, Mode::Cors | Mode::SameOrigin) {
                return Err(Error::CrossOrigin("local files may not read each other"));
            }
            let mut response = file::fetch(&request.url)?;
            // A page that someone downloaded may show other files, but not know
            // what is in them.
            if request.mode == Mode::NoCors && request.client.is_some() {
                response.kind = ResponseKind::Opaque;
            }
            Ok(response)
        }
        scheme => Err(Error::UnsupportedScheme(scheme.to_owned())),
    }
}

fn read_bounded(reader: impl Read) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    reader.take(MAX_BODY + 1).read_to_end(&mut body).map_err(|e| Error::Network(e.to_string()))?;
    if body.len() as u64 > MAX_BODY { Err(Error::TooLarge) } else { Ok(body) }
}
