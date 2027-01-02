//! <https://webidl.spec.whatwg.org/#idl-DOMException>

use crate::webidl::Member::{Const, Get};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};

#[derive(Clone, Debug)]
pub struct DomException {
    pub name: String,
    pub message: String,
    pub limits: Limits,
    pub closing: Closing,
    /// What an `OverconstrainedError` is about.
    pub constraint: String,
    /// What an `RTCError` says.
    pub call: Option<crate::peer::CallProblem>,
}

/// What a `WebSocketError` says about the end of a connection.
#[derive(Clone, Debug, Default)]
pub struct Closing {
    pub code: Option<u16>,
    pub reason: String,
}

/// What a `QuotaExceededError` says about what there is and what was wanted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub quota: Option<f64>,
    pub requested: Option<f64>,
}

impl State for DomException {
    fn error(&self) -> Option<(&str, &str)> {
        Some((&self.name, &self.message))
    }
}

impl DomException {
    pub fn new(name: &str, message: &str) -> Self {
        Self {
            name: name.to_owned(),
            message: message.to_owned(),
            limits: Limits::default(),
            closing: Closing::default(),
            constraint: String::new(),
            call: None,
        }
    }

    /// The object for this, with the interface that errors of this name have.
    pub fn make(self, cx: &mut Cx) -> JsResult {
        const OWN: [&str; 3] = ["OverconstrainedError", "QuotaExceededError", "WebSocketError"];
        let own = OWN.into_iter().find(|name| *name == self.name);
        cx.create(own.unwrap_or("DOMException"), self)
    }
}

/// <https://webidl.spec.whatwg.org/#quotaexceedederror>
pub const QUOTA_EXCEEDED_ERROR: Interface = interface("QuotaExceededError")
    .everywhere()
    .extends("DOMException")
    .constructor(0, |cx| {
        let message = cx.string_or(0, "")?;
        let options = cx.dict(1)?;
        let mut limits = Limits::default();
        for (name, slot) in [("quota", &mut limits.quota), ("requested", &mut limits.requested)] {
            *slot = cx.member(options, name)?.map(|value| cx.finite(value)).transpose()?;
            if slot.is_some_and(|value| value < 0.0) {
                return cx.vm.throw_range(&format!("The {name} cannot be negative"));
            }
        }
        if let Limits { quota: Some(quota), requested: Some(requested) } = limits
            && requested < quota
        {
            return cx.vm.throw_range("The quota has room for what was requested");
        }
        cx.construct_error(DomException { limits, ..DomException::new("QuotaExceededError", &message) })
    })
    .members(&[
        Get("quota", |cx| Ok(cx.state::<DomException>()?.limits.quota.map_or(Value::Null, Value::from))),
        Get("requested", |cx| {
            Ok(cx.state::<DomException>()?.limits.requested.map_or(Value::Null, Value::from))
        }),
    ]);

pub const DOM_EXCEPTION: Interface =
    interface("DOMException").everywhere().constructor(0, construct).members(&[
        Get("name", |cx| {
            let state = cx.state::<DomException>()?;
            cx.new_string(&state.name)
        }),
        Get("message", |cx| {
            let state = cx.state::<DomException>()?;
            cx.new_string(&state.message)
        }),
        Get("code", |cx| {
            let state = cx.state::<DomException>()?;
            let index = NAMES.iter().position(|(_, name)| *name == state.name);
            Ok((index.map_or(0, |index| index + 1) as f64).into())
        }),
        Const("INDEX_SIZE_ERR", 1.0),
        Const("DOMSTRING_SIZE_ERR", 2.0),
        Const("HIERARCHY_REQUEST_ERR", 3.0),
        Const("WRONG_DOCUMENT_ERR", 4.0),
        Const("INVALID_CHARACTER_ERR", 5.0),
        Const("NO_DATA_ALLOWED_ERR", 6.0),
        Const("NO_MODIFICATION_ALLOWED_ERR", 7.0),
        Const("NOT_FOUND_ERR", 8.0),
        Const("NOT_SUPPORTED_ERR", 9.0),
        Const("INUSE_ATTRIBUTE_ERR", 10.0),
        Const("INVALID_STATE_ERR", 11.0),
        Const("SYNTAX_ERR", 12.0),
        Const("INVALID_MODIFICATION_ERR", 13.0),
        Const("NAMESPACE_ERR", 14.0),
        Const("INVALID_ACCESS_ERR", 15.0),
        Const("VALIDATION_ERR", 16.0),
        Const("TYPE_MISMATCH_ERR", 17.0),
        Const("SECURITY_ERR", 18.0),
        Const("NETWORK_ERR", 19.0),
        Const("ABORT_ERR", 20.0),
        Const("URL_MISMATCH_ERR", 21.0),
        Const("QUOTA_EXCEEDED_ERR", 22.0),
        Const("TIMEOUT_ERR", 23.0),
        Const("INVALID_NODE_TYPE_ERR", 24.0),
        Const("DATA_CLONE_ERR", 25.0),
    ]);

/// By code, starting at 1.
const NAMES: [(u8, &str); 25] = [
    (1, "IndexSizeError"),
    (2, ""),
    (3, "HierarchyRequestError"),
    (4, "WrongDocumentError"),
    (5, "InvalidCharacterError"),
    (6, ""),
    (7, "NoModificationAllowedError"),
    (8, "NotFoundError"),
    (9, "NotSupportedError"),
    (10, "InUseAttributeError"),
    (11, "InvalidStateError"),
    (12, "SyntaxError"),
    (13, "InvalidModificationError"),
    (14, "NamespaceError"),
    (15, "InvalidAccessError"),
    (16, ""),
    (17, "TypeMismatchError"),
    (18, "SecurityError"),
    (19, "NetworkError"),
    (20, "AbortError"),
    (21, "URLMismatchError"),
    (22, "QuotaExceededError"),
    (23, "TimeoutError"),
    (24, "InvalidNodeTypeError"),
    (25, "DataCloneError"),
];

fn construct(cx: &mut Cx) -> JsResult {
    let message = cx.string_or(0, "")?;
    let name = cx.string_or(1, "Error")?;
    cx.construct_error(DomException::new(&name, &message))
}
