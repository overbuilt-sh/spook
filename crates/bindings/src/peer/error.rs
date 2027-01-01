//! <https://w3c.github.io/webrtc-pc/#rtcerror-interface>

use super::word;
use crate::dom::events;
use crate::dom::exception::DomException;
use crate::webidl::Member::{self, Get};
use crate::webidl::{Cx, Field, Interface, interface};
use spook_js::Value;

const DETAILS: [&str; 7] = [
    "data-channel-failure",
    "dtls-failure",
    "fingerprint-failure",
    "sctp-failure",
    "sdp-syntax-error",
    "hardware-encoder-not-available",
    "hardware-encoder-error",
];

/// What went wrong with a call.
#[derive(Clone, Debug, Default)]
pub struct CallProblem {
    pub detail: &'static str,
    pub sdp_line: Option<f64>,
    pub sctp_cause: Option<f64>,
    pub received_alert: Option<f64>,
    pub sent_alert: Option<f64>,
}

impl CallProblem {
    pub fn new(detail: &'static str) -> Self {
        Self { detail, ..Self::default() }
    }

    pub fn make(self, cx: &mut Cx, message: &str) -> Value {
        let error = DomException { call: Some(self), ..DomException::new("OperationError", message) };
        cx.create("RTCError", error).unwrap_or_default()
    }
}

/// Fires an event with an error at one of the objects of a connection.
pub fn fire(cx: &mut Cx, target: Value, problem: CallProblem, message: &str) {
    let error = problem.make(cx, message);
    cx.hold(&[error]);
    let event = events::create(cx, "RTCErrorEvent", "error", [false; 3], &[("error", error)]);
    events::dispatch(cx, target, event);
}

fn problem(cx: &mut Cx) -> spook_js::JsResult<CallProblem> {
    Ok(cx.state::<DomException>()?.call.clone().unwrap_or_default())
}

pub const RTC_ERROR: Interface = interface("RTCError")
    .extends("DOMException")
    .constructor(1, |cx| {
        let init = cx.dict(0)?;
        let message = cx.string_or(1, "")?;
        let Some(detail) = word(cx, init, "errorDetail", &DETAILS)? else {
            return cx.type_error("The error needs an errorDetail");
        };
        let mut call = CallProblem::new(detail);
        for (name, slot) in [("sdpLineNumber", &mut call.sdp_line), ("sctpCauseCode", &mut call.sctp_cause)] {
            if let Some(value) = cx.member(init, name)? {
                *slot = Some(f64::from(cx.vm.to_int32(value)?));
            }
        }
        for (name, slot) in [("receivedAlert", &mut call.received_alert), ("sentAlert", &mut call.sent_alert)]
        {
            if let Some(value) = cx.member(init, name)? {
                *slot = Some(f64::from(cx.vm.to_uint32(value)?));
            }
        }
        cx.construct_error(DomException { call: Some(call), ..DomException::new("OperationError", &message) })
    })
    .members(&[
        Get("errorDetail", |cx| {
            let detail = problem(cx)?.detail;
            cx.new_string(detail)
        }),
        Get("sdpLineNumber", |cx| Ok(problem(cx)?.sdp_line.map_or(Value::Null, Value::from))),
        Get("sctpCauseCode", |cx| Ok(problem(cx)?.sctp_cause.map_or(Value::Null, Value::from))),
        Get("receivedAlert", |cx| Ok(problem(cx)?.received_alert.map_or(Value::Null, Value::from))),
        Get("sentAlert", |cx| Ok(problem(cx)?.sent_alert.map_or(Value::Null, Value::from))),
    ]);

pub const RTC_ERROR_EVENT: Interface =
    events::event("RTCErrorEvent", &[Member::Field("error", Field::RequiredOf("RTCError"))]);
