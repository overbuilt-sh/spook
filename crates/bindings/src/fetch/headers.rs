//! <https://fetch.spec.whatwg.org/#headers-class>

use crate::webidl::Member::{Iterable, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};

/// <https://fetch.spec.whatwg.org/#headers-guard>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    None,
    Immutable,
    Request,
    RequestNoCors,
    Response,
}

pub type List = Vec<(String, String)>;

pub struct Headers {
    pub list: RefCell<List>,
    pub guard: Cell<Guard>,
}

impl State for Headers {}

pub fn object(cx: &mut Cx, list: List, guard: Guard) -> JsResult {
    cx.create("Headers", Headers { list: RefCell::new(list), guard: Cell::new(guard) })
}

pub fn list(cx: &Cx, headers: Value) -> List {
    cx.state_of::<Headers>(headers).map(|h| h.list.borrow().clone()).unwrap_or_default()
}

/// All values of a name, joined.
pub fn get(list: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> =
        list.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// <https://www.rfc-editor.org/rfc/rfc9110#name-tokens>
pub fn is_token(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\r', '\n'])
}

pub fn is_value(value: &str) -> bool {
    // Characters stand for bytes.
    !value.contains(['\0', '\r', '\n']) && value.chars().all(|c| u32::from(c) < 256)
}

/// <https://fetch.spec.whatwg.org/#forbidden-request-header>
fn is_forbidden(name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let is_method = matches!(name.as_str(), "x-http-method" | "x-http-method-override" | "x-method-override");
    name.starts_with("proxy-")
        || name.starts_with("sec-")
        || matches!(
            name.as_str(),
            "accept-charset"
                | "accept-encoding"
                | "access-control-request-headers"
                | "access-control-request-method"
                | "access-control-request-private-network"
                | "available-dictionary"
                | "connection"
                | "content-length"
                | "cookie"
                | "cookie2"
                | "date"
                | "dictionary-id"
                | "dnt"
                | "expect"
                | "host"
                | "keep-alive"
                | "origin"
                | "referer"
                | "set-cookie"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "via"
        )
        || (is_method && value.split(',').any(|m| is_forbidden_method(trim(m))))
}

pub use spook_net::is_simple;

pub fn is_forbidden_method(method: &str) -> bool {
    ["CONNECT", "TRACE", "TRACK"].iter().any(|m| m.eq_ignore_ascii_case(method))
}

impl Headers {
    /// Whether a change is allowed, after checking name and value.
    fn check(&self, cx: &mut Cx, name: &str, value: &str) -> JsResult<bool> {
        if !is_token(name) {
            return cx.type_error("The name of the header is not valid");
        }
        if !is_value(value) {
            return cx.type_error("The value of the header is not valid");
        }
        Ok(match self.guard.get() {
            Guard::Immutable => return cx.type_error("These headers cannot be changed"),
            Guard::None => true,
            Guard::Request => !is_forbidden(name, value),
            Guard::RequestNoCors => {
                let is_range = name.eq_ignore_ascii_case("range");
                !is_forbidden(name, value) && is_simple(name, value) && !is_range
            }
            Guard::Response => !matches!(name.to_ascii_lowercase().as_str(), "set-cookie" | "set-cookie2"),
        })
    }

    pub fn append(&self, cx: &mut Cx, name: &str, value: &str) -> JsResult<()> {
        let value = trim(value);
        let mut whole = value.to_owned();
        // Together they have to be as simple.
        if self.guard.get() == Guard::RequestNoCors
            && let Some(before) = get(&self.list.borrow(), name)
        {
            whole = format!("{before}, {value}");
        }
        if self.check(cx, name, &whole)? {
            self.list.borrow_mut().push((name.to_owned(), value.to_owned()));
            self.forget_range();
        }
        Ok(())
    }

    /// What was changed is not what the browser asked for:
    /// <https://fetch.spec.whatwg.org/#concept-headers-remove-privileged-no-cors-request-headers>
    fn forget_range(&self) {
        if self.guard.get() == Guard::RequestNoCors {
            self.list.borrow_mut().retain(|(name, _)| !name.eq_ignore_ascii_case("range"));
        }
    }
}

/// Adds what a script gave: other headers, pairs, or an object.
pub fn fill(cx: &mut Cx, headers: Value, given: Value) -> JsResult<()> {
    let Some(state) = cx.state_of::<Headers>(headers) else { return Ok(()) };
    // Scripts can change how they are iterated.
    let is_usual =
        cx.is(given, "Headers") && cx.vm.iterator_method(given)? == cx.vm.iterator_method(headers)?;
    let pairs = match cx.state_of::<Headers>(given).filter(|_| is_usual) {
        Some(other) => other.list.borrow().clone(),
        None => crate::url_api::pairs(cx, given, true)?,
    };
    for (name, value) in pairs {
        state.append(cx, &name, &value)?;
    }
    Ok(())
}

pub const HEADERS: Interface = interface("Headers")
    .everywhere()
    .constructor(0, |cx| {
        let object = cx.construct(Headers { list: RefCell::default(), guard: Cell::new(Guard::None) })?;
        if cx.has(0) {
            fill(cx, object, cx.arg(0))?;
        }
        Ok(object)
    })
    .members(&[
        Method("append", 2, |cx| {
            let (name, value) = (cx.string(0)?, cx.string(1)?);
            cx.state::<Headers>()?.append(cx, &name, &value)?;
            Ok(Value::Undefined)
        }),
        Method("delete", 1, |cx| {
            let (name, state) = (cx.string(0)?, cx.state::<Headers>()?);
            // A type that any request can have, as only the name matters.
            let value = if name.eq_ignore_ascii_case("content-type") { "text/plain" } else { "" };
            if state.check(cx, &name, value)? {
                state.list.borrow_mut().retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
                state.forget_range();
            }
            Ok(Value::Undefined)
        }),
        Method("get", 1, |cx| {
            let (name, state) = (cx.string(0)?, cx.state::<Headers>()?);
            if !is_token(&name) {
                return cx.type_error("The name of the header is not valid");
            }
            let value = get(&state.list.borrow(), &name);
            cx.nullable(value.as_deref())
        }),
        Method("getSetCookie", 0, |cx| {
            let state = cx.state::<Headers>()?;
            let list = state.list.borrow();
            let cookies = list.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"));
            let cookies = cookies.map(|(_, v)| cx.vm.new_string(v)).collect();
            Ok(cx.vm.new_array(cookies).into())
        }),
        Method("has", 1, |cx| {
            let (name, state) = (cx.string(0)?, cx.state::<Headers>()?);
            if !is_token(&name) {
                return cx.type_error("The name of the header is not valid");
            }
            let found = state.list.borrow().iter().any(|(n, _)| n.eq_ignore_ascii_case(&name));
            Ok(found.into())
        }),
        Method("set", 2, |cx| {
            let (name, value, state) = (cx.string(0)?, cx.string(1)?, cx.state::<Headers>()?);
            let value = trim(&value);
            if state.check(cx, &name, value)? {
                let mut list = state.list.borrow_mut();
                let at = list.iter().position(|(n, _)| n.eq_ignore_ascii_case(&name)).unwrap_or(list.len());
                list.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
                let at = at.min(list.len());
                list.insert(at, (name, value.to_owned()));
                drop(list);
                state.forget_range();
            }
            Ok(Value::Undefined)
        }),
        Iterable(|cx| {
            let state = cx.state::<Headers>()?;
            let sorted = sorted(&state.list.borrow());
            Ok(sorted.iter().map(|(n, v)| (cx.vm.new_string(n), cx.vm.new_string(v))).collect())
        }),
    ]);

/// <https://fetch.spec.whatwg.org/#concept-header-list-sort-and-combine>
pub fn sorted(list: &[(String, String)]) -> List {
    let mut names: Vec<String> = list.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
    names.sort();
    names.dedup();
    let mut out = List::new();
    for name in names {
        if name == "set-cookie" {
            let cookies = list.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"));
            out.extend(cookies.map(|(_, v)| (name.clone(), v.clone())));
        } else if let Some(value) = get(list, &name) {
            out.push((name, value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_some_headers_are_simple() {
        assert!(is_simple("Content-Type", "text/plain;charset=UTF-8"));
        assert!(!is_simple("Content-Type", "application/json"));
        assert!(!is_simple("X-Own", "1"));
        assert!(is_forbidden("Sec-Fetch-Site", ""));
        assert!(is_forbidden("X-HTTP-Method", "get, trace"));
        assert!(!is_forbidden("X-Own", ""));
    }
}
