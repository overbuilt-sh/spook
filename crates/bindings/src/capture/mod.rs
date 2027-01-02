//! Cameras, microphones and what the user shares of the screen:
//! <https://w3c.github.io/mediacapture-main/>
//!
//! Known gaps: pictures are not cut or scaled to sizes that a camera does not
//! have, tracks cannot be sent to workers, and copies of a track change its
//! settings together.

mod constraints;
mod devices;
pub mod recorder;
mod screen;
pub mod stream;
mod tape;
pub mod track;

pub use devices::{DEVICE_INFO, INPUT_INFO, MEDIA_DEVICES, OF_NAVIGATOR, devices_changed};
pub use recorder::{BLOB_EVENT, RECORDER, Recorders};
pub use stream::{STREAM, Stream};
pub use track::{OVERCONSTRAINED, TRACK, TRACK_EVENT, Track, Tracks, permits_changed};

use crate::webidl::Cx;
use spook_net::policies::Feature;

/// Whether a document may use cameras, microphones or the screen at all.
pub fn is_allowed(cx: &Cx, feature: Feature) -> bool {
    cx.window().is_secure && cx.policies().permits(feature, None)
}
