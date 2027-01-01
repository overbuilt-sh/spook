//! What both sides tell each other: <https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class>,
//! <https://w3c.github.io/webrtc-pc/#rtcicecandidate-interface>

use super::{nullable, word};
use crate::dom::events;
use crate::webidl::Member::{self, Get, Method};
use crate::webidl::{Cx, Field, Interface, State, interface};
use spook_calls::candidate::Candidate;
use spook_calls::session::Kind;
use spook_js::{JsResult, ObjectId, Value};

const KINDS: [(&str, Kind); 4] = [
    ("offer", Kind::Offer),
    ("pranswer", Kind::Pranswer),
    ("answer", Kind::Answer),
    ("rollback", Kind::Rollback),
];

pub fn name_of(kind: Kind) -> &'static str {
    KINDS.iter().find(|it| it.1 == kind).map_or("", |it| it.0)
}

pub struct Shown {
    pub kind: Kind,
    pub sdp: String,
}

impl State for Shown {}

/// Reads a dictionary with a description. It may leave out what it is.
pub fn read(cx: &mut Cx, index: usize) -> JsResult<(Option<Kind>, String)> {
    let dict = cx.dict(index)?;
    let sdp = cx.member_string(dict, "sdp")?.unwrap_or_default();
    let name = word(cx, dict, "type", &KINDS.map(|it| it.0))?;
    Ok((name.and_then(|name| KINDS.iter().find(|it| it.0 == name)).map(|it| it.1), sdp))
}

/// A plain object with a description.
pub fn plain(cx: &mut Cx, kind: Kind, sdp: &str) -> JsResult {
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    for (name, text) in [("type", name_of(kind)), ("sdp", sdp)] {
        let text = cx.new_string(text)?;
        cx.put(object, name, text);
    }
    Ok(object.into())
}

pub const SESSION_DESCRIPTION: Interface = interface("RTCSessionDescription")
    .constructor(1, |cx| match read(cx, 0)? {
        (Some(kind), sdp) => cx.construct(Shown { kind, sdp }),
        _ => cx.type_error("The description has no type"),
    })
    .members(&[
        Get("type", |cx| {
            let kind = cx.state::<Shown>()?.kind;
            cx.new_string(name_of(kind))
        }),
        Get("sdp", |cx| {
            let shown = cx.state::<Shown>()?;
            cx.new_string(&shown.sdp)
        }),
        Method("toJSON", 0, |cx| {
            let shown = cx.state::<Shown>()?;
            plain(cx, shown.kind, &shown.sdp)
        }),
    ]);

/// An `RTCIceCandidate`, or what stands for one.
#[derive(Clone, Debug, Default)]
pub struct Given {
    pub text: String,
    pub mid: Option<String>,
    pub index: Option<u16>,
    pub fragment: Option<String>,
    pub relay_protocol: Option<&'static str>,
    pub url: Option<String>,
}

impl State for Given {}

impl Given {
    pub fn read(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<Self> {
        let text = cx.member_string(dict, "candidate")?.unwrap_or_default();
        let index = match cx.member(dict, "sdpMLineIndex")? {
            None | Some(Value::Null) => None,
            Some(value) => Some(cx.vm.to_uint32(value)? as u16),
        };
        let mid = nullable(cx, dict, "sdpMid")?;
        let fragment = nullable(cx, dict, "usernameFragment")?;
        Ok(Self { text, mid, index, fragment, ..Self::default() })
    }

    /// What the text says, if it can be read.
    fn parts(&self) -> Option<Candidate> {
        Candidate::read(&self.text)
    }
}

/// An attribute that is null if the text does not say it.
fn part(cx: &mut Cx, get: impl FnOnce(Candidate) -> Option<String>) -> JsResult {
    let text = cx.state::<Given>()?.parts().and_then(get);
    cx.nullable(text.as_deref())
}

fn number(number: Option<impl Into<f64>>) -> Value {
    number.map_or(Value::Null, |number| number.into().into())
}

pub const ICE_CANDIDATE: Interface = interface("RTCIceCandidate")
    .constructor(0, |cx| {
        let dict = cx.dict(0)?;
        let mut given = Given::read(cx, dict)?;
        if let Some(Value::Null) | None = cx.member(dict, "relayProtocol")? {
        } else {
            given.relay_protocol = word(cx, dict, "relayProtocol", &["udp", "tcp", "tls"])?;
        }
        given.url = nullable(cx, dict, "url")?;
        if given.mid.is_none() && given.index.is_none() {
            return cx.type_error("A candidate needs an sdpMid or an sdpMLineIndex");
        }
        if given.fragment.is_none() {
            given.fragment = given.parts().and_then(|it| it.fragment);
        }
        cx.construct(given)
    })
    .members(&[
        Get("candidate", |cx| {
            let given = cx.state::<Given>()?;
            cx.new_string(&given.text)
        }),
        Get("sdpMid", |cx| {
            let given = cx.state::<Given>()?;
            cx.nullable(given.mid.as_deref())
        }),
        Get("sdpMLineIndex", |cx| Ok(number(cx.state::<Given>()?.index))),
        Get("foundation", |cx| part(cx, |it| Some(it.foundation))),
        Get("component", |cx| {
            part(cx, |it| match it.component {
                1 => Some("rtp".to_owned()),
                2 => Some("rtcp".to_owned()),
                _ => None,
            })
        }),
        Get("priority", |cx| Ok(number(cx.state::<Given>()?.parts().map(|it| it.priority)))),
        Get("address", |cx| part(cx, |it| Some(it.address))),
        Get("protocol", |cx| {
            part(cx, |it| Some(it.protocol).filter(|it| matches!(it.as_str(), "udp" | "tcp")))
        }),
        Get("port", |cx| Ok(number(cx.state::<Given>()?.parts().map(|it| it.port)))),
        Get("type", |cx| part(cx, |it| Some(it.kind.name().to_owned()))),
        Get("tcpType", |cx| part(cx, |it| it.tcp_kind)),
        Get("relatedAddress", |cx| part(cx, |it| it.related.map(|it| it.0))),
        Get("relatedPort", |cx| {
            Ok(number(cx.state::<Given>()?.parts().and_then(|it| it.related).map(|it| it.1)))
        }),
        Get("usernameFragment", |cx| {
            let given = cx.state::<Given>()?;
            cx.nullable(given.fragment.as_deref())
        }),
        Get("relayProtocol", |cx| {
            let protocol = cx.state::<Given>()?.relay_protocol;
            cx.nullable(protocol)
        }),
        Get("url", |cx| {
            let given = cx.state::<Given>()?;
            cx.nullable(given.url.as_deref())
        }),
        Method("toJSON", 0, |cx| {
            let given = cx.state::<Given>()?;
            let object = cx.vm.new_object();
            cx.hold(&[object.into()]);
            let text = cx.new_string(&given.text)?;
            cx.put(object, "candidate", text);
            let mid = cx.nullable(given.mid.as_deref())?;
            cx.put(object, "sdpMid", mid);
            cx.put(object, "sdpMLineIndex", number(given.index));
            let fragment = cx.nullable(given.fragment.as_deref())?;
            cx.put(object, "usernameFragment", fragment);
            Ok(object.into())
        }),
    ]);

pub const ICE_EVENT: Interface = events::event(
    "RTCPeerConnectionIceEvent",
    &[
        Member::Field("candidate", Field::Of("RTCIceCandidate")),
        // A text, or null.
        Member::Field("url", Field::Any),
    ],
);

pub const ICE_ERROR_EVENT: Interface = events::event(
    "RTCPeerConnectionIceErrorEvent",
    &[
        Member::Field("address", Field::Any),
        Member::Field("port", Field::Any),
        Member::Field("url", Field::Str("")),
        Member::Field("errorCode", Field::Long(0)),
        Member::Field("errorText", Field::Str("")),
    ],
);
