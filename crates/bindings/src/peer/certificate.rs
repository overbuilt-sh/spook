//! <https://w3c.github.io/webrtc-pc/#rtccertificate-interface>

use crate::jobs;
use crate::streams::{new_promise, reject, resolve};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_calls::link::Certificate;
use spook_js::{JsResult, Value};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

/// How long one is good if nothing is said, and at most, in milliseconds.
const MONTH: f64 = 30.0 * 24.0 * 3600.0 * 1000.0;
const YEAR: f64 = 365.0 * 24.0 * 3600.0 * 1000.0;

pub struct Own {
    pub certificate: Certificate,
    expires: f64,
}

impl State for Own {}

impl Own {
    pub fn is_over(&self) -> bool {
        self.expires <= now()
    }
}

fn now() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_millis() as f64
}

/// `RTCPeerConnection.generateCertificate()`
pub fn generate(cx: &mut Cx) -> JsResult {
    let given = cx.arg(0);
    let options = given.as_object();
    let name = match options {
        Some(_) => cx.member_string(options, "name")?,
        None => Some(cx.text(given)?),
    };
    let Some(name) = name else { return cx.type_error("The algorithm has no name") };
    let curve = cx.member_string(options, "namedCurve")?;
    let lasts = match cx.member(options, "expires")? {
        Some(value) => (cx.whole(value)? as f64).min(YEAR),
        None => MONTH,
    };
    if !name.eq_ignore_ascii_case("ECDSA") || curve.as_deref() != Some("P-256") {
        return cx.throw("NotSupportedError", "Certificates are only made with ECDSA and P-256");
    }
    let promise = new_promise(cx);
    jobs::start(cx, vec![promise], Certificate::generate, move |cx, values, made| {
        let made = made.flatten().map(|certificate| {
            let own = Own { certificate, expires: now() + lasts };
            cx.create("RTCCertificate", own).unwrap_or_default()
        });
        match made {
            Some(object) => resolve(cx, values[0], object),
            None => {
                let error = cx.new_exception("OperationError", "No certificate could be made");
                reject(cx, values[0], error);
            }
        }
    });
    Ok(promise)
}

pub const CERTIFICATE: Interface = interface("RTCCertificate").members(&[
    Get("expires", |cx| Ok(cx.state::<Own>()?.expires.into())),
    Method("getFingerprints", 0, |cx| {
        let own = cx.state::<Own>()?;
        let fingerprint = own.certificate.fingerprint();
        let mut text = String::new();
        for (index, byte) in fingerprint.bytes.iter().enumerate() {
            let _ = write!(text, "{}{byte:02x}", if index == 0 { "" } else { ":" });
        }
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        for (name, text) in [("algorithm", &fingerprint.algorithm), ("value", &text)] {
            let value: Value = cx.new_string(text)?;
            cx.put(object, name, value);
        }
        Ok(cx.vm.new_array(vec![object.into()]).into())
    }),
]);
