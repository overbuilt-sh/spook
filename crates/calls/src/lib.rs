//! Calls between pages, without sockets, threads or scripts.
//!
//! See `docs/decisions/0025-calls.md`.

pub mod candidate;
pub mod codecs;
pub mod link;
pub mod painter;
pub mod picture;
pub mod sdp;
pub mod session;
pub mod sound;
