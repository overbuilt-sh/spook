//! Calls between pages: <https://w3c.github.io/webrtc-pc/>
//!
//! Known gaps: only data and sound go over connections so far, statistics
//! have nothing that only the other side knows, channels stay in the window that made them, and certificates are
//! always ECDSA and cannot be stored.

mod certificate;
mod channel;
mod config;
mod connection;
mod description;
mod error;
mod line;
mod live;
mod sight;
mod stats;
mod transceiver;
mod transports;
mod voice;

pub use certificate::CERTIFICATE;
pub use channel::{DATA_CHANNEL, DATA_CHANNEL_EVENT};
pub use connection::CONNECTION;
pub use description::{ICE_CANDIDATE, ICE_ERROR_EVENT, ICE_EVENT, SESSION_DESCRIPTION};
pub use error::{CallProblem, RTC_ERROR, RTC_ERROR_EVENT};
pub use live::Peers;
pub use stats::REPORT;
pub use transceiver::{RECEIVER, SENDER, TRACK_EVENT, TRANSCEIVER};
pub use transports::{DTLS_TRANSPORT, ICE_PAIR, ICE_TRANSPORT, SCTP_TRANSPORT};

use crate::webidl::Cx;
use spook_js::{JsResult, ObjectId, Value};

/// One of several words in a dictionary.
fn word(
    cx: &mut Cx,
    dict: Option<ObjectId>,
    name: &str,
    words: &[&'static str],
) -> JsResult<Option<&'static str>> {
    let Some(given) = cx.member_string(dict, name)? else { return Ok(None) };
    match words.iter().find(|word| **word == given) {
        Some(word) => Ok(Some(word)),
        None => cx.type_error(&format!("'{given}' is no value for '{name}'")),
    }
}

/// `[EnforceRange] unsigned short`, or a smaller number.
fn small(cx: &mut Cx, dict: Option<ObjectId>, name: &str, most: u16) -> JsResult<Option<u16>> {
    let Some(given) = cx.member(dict, name)? else { return Ok(None) };
    match u16::try_from(cx.whole(given)?) {
        Ok(number) if number <= most => Ok(Some(number)),
        _ => cx.type_error(&format!("The number for '{name}' is too large")),
    }
}

/// A text that may also be null.
fn nullable(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult<Option<String>> {
    match cx.member(dict, name)? {
        None | Some(Value::Null) => Ok(None),
        Some(value) => cx.text(value).map(Some),
    }
}

/// <https://webidl.spec.whatwg.org/#dfn-create-frozen-array>
fn frozen(cx: &mut Cx, values: Vec<Value>) -> JsResult {
    let array = cx.vm.new_array(values);
    cx.hold(&[array.into()]);
    cx.freeze(array)?;
    Ok(array.into())
}
