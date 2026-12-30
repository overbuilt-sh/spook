//! <https://url.spec.whatwg.org/#api>

use crate::fetch::blob::Blob;
use crate::webidl::Member::{Attr, Get, Iterable, Lasting, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use url::{Url, form_urlencoded, quirks};

/// A part of an address by the name it has in `URL`, `Location` and links.
pub fn part(url: &Url, name: &str) -> String {
    match name {
        "origin" => return quirks::origin(url),
        "protocol" => quirks::protocol(url),
        "username" => quirks::username(url),
        "password" => quirks::password(url),
        "host" => quirks::host(url),
        "hostname" => quirks::hostname(url),
        "port" => quirks::port(url),
        "pathname" => quirks::pathname(url),
        "search" => quirks::search(url),
        "hash" => quirks::hash(url),
        _ => url.as_str(),
    }
    .to_owned()
}

/// Changes a part. Values that do not fit change nothing.
pub fn set_part(url: &mut Url, name: &str, value: &str) {
    match name {
        "protocol" => _ = quirks::set_protocol(url, value),
        "username" => _ = quirks::set_username(url, value),
        "password" => _ = quirks::set_password(url, value),
        "host" => _ = quirks::set_host(url, value),
        "hostname" => _ = quirks::set_hostname(url, value),
        "port" => _ = quirks::set_port(url, value),
        "pathname" => quirks::set_pathname(url, value),
        "search" => quirks::set_search(url, value),
        "hash" => quirks::set_hash(url, value),
        _ => {}
    }
}

struct UrlState(RefCell<Url>);
impl State for UrlState {}

/// The address in a `URL` object.
pub fn address_of(cx: &Cx, value: Value) -> Option<Url> {
    Some(cx.state_of::<UrlState>(value)?.0.borrow().clone())
}

/// The address and base that a constructor or function was given.
fn parse(cx: &mut Cx) -> JsResult<Option<Url>> {
    let text = cx.string(0)?;
    if !cx.has(1) {
        return Ok(Url::parse(&text).ok());
    }
    let base = cx.string(1)?;
    Ok(Url::parse(&base).ok().and_then(|base| base.join(&text).ok()))
}

fn this_url(cx: &mut Cx, name: &str) -> JsResult {
    let state = cx.state::<UrlState>()?;
    let text = part(&state.0.borrow(), name);
    cx.new_string(&text)
}

fn set_this(cx: &mut Cx, name: &str) -> JsResult {
    let (value, state) = (cx.string(0)?, cx.state::<UrlState>()?);
    set_part(&mut state.0.borrow_mut(), name, &value);
    if name == "search" {
        refresh_params(cx)?;
    }
    Ok(Value::Undefined)
}

/// The query changed, which `searchParams` has to show.
fn refresh_params(cx: &mut Cx) -> JsResult<()> {
    let state = cx.state::<UrlState>()?;
    let params = params_object(cx)?;
    if let Some(params) = cx.state_of::<Params>(params) {
        *params.list.borrow_mut() = state.0.borrow().query_pairs().into_owned().collect();
    }
    Ok(())
}

fn params_object(cx: &mut Cx) -> JsResult {
    cx.cached("searchParams", |cx| {
        let (url, owner) = (cx.state::<UrlState>()?, cx.this);
        let list = url.0.borrow().query_pairs().into_owned().collect();
        cx.create("URLSearchParams", Params { list: RefCell::new(list), url: owner })
    })
}

macro_rules! part {
    ($name:literal) => {
        Attr($name, |cx| this_url(cx, $name), |cx| set_this(cx, $name))
    };
}

pub const URL: Interface = interface("URL")
    .everywhere()
    .aliases(&["webkitURL"])
    .constructor(1, |cx| match parse(cx)? {
        Some(url) => cx.construct(UrlState(RefCell::new(url))),
        None => cx.type_error("The address is not valid"),
    })
    .members(&[
        Static("parse", 1, |cx| match parse(cx)? {
            Some(url) => cx.create("URL", UrlState(RefCell::new(url))),
            None => Ok(Value::Null),
        }),
        Static("canParse", 1, |cx| Ok(parse(cx)?.is_some().into())),
        Lasting(&Static("createObjectURL", 1, |cx| {
            let (object, window) = (cx.arg(0), cx.window());
            let is_source = cx.is(object, "MediaSource");
            let blob = match cx.state_of::<Blob>(object) {
                Some(blob) => (*blob).clone(),
                // The address of nothing, which only players know better.
                None if is_source => Blob::default(),
                None => return cx.type_error("The argument is not a Blob or a MediaSource"),
            };
            let policies = cx.world.info(window.document.get()).policies().inherit();
            match cx.world.commons.shared.blobs.add(&cx.world.post, window.owner(), policies, blob) {
                Some(address) => {
                    if is_source {
                        cx.world.players.name(address.clone(), object, window.realm);
                    }
                    cx.new_string(&address)
                }
                None => cx.throw("OperationError", "The system has no random numbers"),
            }
        })),
        Lasting(&Static("revokeObjectURL", 1, |cx| {
            let address = cx.string(0)?;
            let owner = cx.window().owner();
            cx.world.commons.shared.blobs.remove(&address, &owner);
            cx.world.players.forget(&address);
            Ok(Value::Undefined)
        })),
        Attr(
            "href",
            |cx| this_url(cx, "href"),
            |cx| {
                let (value, state) = (cx.string(0)?, cx.state::<UrlState>()?);
                let Ok(url) = Url::parse(&value) else { return cx.type_error("The address is not valid") };
                *state.0.borrow_mut() = url;
                refresh_params(cx)?;
                Ok(Value::Undefined)
            },
        ),
        Get("origin", |cx| this_url(cx, "origin")),
        part!("protocol"),
        part!("username"),
        part!("password"),
        part!("host"),
        part!("hostname"),
        part!("port"),
        part!("pathname"),
        part!("search"),
        Get("searchParams", params_object),
        part!("hash"),
        Method("toString", 0, |cx| this_url(cx, "href")),
        Method("toJSON", 0, |cx| this_url(cx, "href")),
    ]);

type List = Vec<(String, String)>;

pub struct Params {
    pub list: RefCell<List>,
    /// The `URL` whose query this is, if any.
    url: Value,
}

impl State for Params {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.url);
    }
}

impl Params {
    pub fn text(&self) -> String {
        form_urlencoded::Serializer::new(String::new()).extend_pairs(self.list.borrow().iter()).finish()
    }

    /// Writes the list into the address it belongs to.
    fn update(&self, cx: &Cx) {
        if let Some(url) = cx.state_of::<UrlState>(self.url) {
            let text = self.text();
            url.0.borrow_mut().set_query(Some(text.as_str()).filter(|t| !t.is_empty()));
        }
    }
}

/// Pairs of strings from an iterable of pairs, or from an object's properties:
/// `(sequence<sequence<USVString>> or record<USVString, USVString>)`, or the same
/// with `ByteString`.
pub fn pairs(cx: &mut Cx, value: Value, are_bytes: bool) -> JsResult<List> {
    let check = |cx: &mut Cx, text: String| {
        if are_bytes && text.chars().any(|c| u32::from(c) > 255) {
            return cx.type_error("The text has characters above U+00FF");
        }
        Ok(text)
    };
    let Value::Object(object) = value else { return cx.type_error("The value is not an object") };
    let mut list = List::new();
    if !cx.vm.iterator_method(value)?.is_nullish() {
        for pair in cx.vm.values_of(value)? {
            let is_list = pair.is_object();
            let items = if is_list { cx.vm.values_of(pair)? } else { Vec::new() };
            let [name, value] = items[..] else { return cx.type_error("An item is not a pair") };
            let name = cx.text(name)?;
            let name = check(cx, name)?;
            let value = cx.text(value)?;
            list.push((name, check(cx, value)?));
        }
        return Ok(list);
    }
    for key in cx.vm.own_keys(object)? {
        if !cx.vm.has_enumerable(object, key)? {
            continue;
        }
        if cx.vm.is_symbol(key) {
            return cx.type_error("A symbol cannot be a name");
        }
        let name = cx.vm.key_name(key).to_string();
        let name = check(cx, name)?;
        let value = cx.vm.get(object, key)?;
        let value = cx.text(value)?;
        let value = check(cx, value)?;
        match list.iter_mut().find(|(known, _)| *known == name) {
            Some((_, known)) => *known = value,
            None => list.push((name, value)),
        }
    }
    Ok(list)
}

pub const SEARCH_PARAMS: Interface = interface("URLSearchParams")
    .everywhere()
    .constructor(0, |cx| {
        let list = match cx.arg(0) {
            Value::Undefined => List::new(),
            value @ Value::Object(_) => pairs(cx, value, false)?,
            value => {
                let text = cx.text(value)?;
                let text = text.strip_prefix('?').unwrap_or(&text);
                form_urlencoded::parse(text.as_bytes()).into_owned().collect()
            }
        };
        cx.construct(Params { list: RefCell::new(list), url: Value::Undefined })
    })
    .members(&[
        Get("size", |cx| Ok(cx.state::<Params>()?.list.borrow().len().into())),
        Method("append", 2, |cx| {
            let (name, value, state) = (cx.string(0)?, cx.string(1)?, cx.state::<Params>()?);
            state.list.borrow_mut().push((name, value));
            state.update(cx);
            Ok(Value::Undefined)
        }),
        Method("delete", 1, |cx| {
            let name = cx.string(0)?;
            let value = if cx.has(1) { Some(cx.string(1)?) } else { None };
            let state = cx.state::<Params>()?;
            state
                .list
                .borrow_mut()
                .retain(|(n, v)| *n != name || value.as_ref().is_some_and(|value| v != value));
            state.update(cx);
            Ok(Value::Undefined)
        }),
        Method("get", 1, |cx| {
            let (name, state) = (cx.string(0)?, cx.state::<Params>()?);
            let list = state.list.borrow();
            cx.nullable(list.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str()))
        }),
        Method("getAll", 1, |cx| {
            let (name, state) = (cx.string(0)?, cx.state::<Params>()?);
            let list = state.list.borrow();
            let values = list.iter().filter(|(n, _)| *n == name).map(|(_, v)| cx.vm.new_string(v)).collect();
            Ok(cx.vm.new_array(values).into())
        }),
        Method("has", 1, |cx| {
            let name = cx.string(0)?;
            let value = if cx.has(1) { Some(cx.string(1)?) } else { None };
            let state = cx.state::<Params>()?;
            let fits =
                |(n, v): &(String, String)| *n == name && value.as_ref().is_none_or(|value| v == value);
            let found = state.list.borrow().iter().any(fits);
            Ok(found.into())
        }),
        Method("set", 2, |cx| {
            let (name, value, state) = (cx.string(0)?, cx.string(1)?, cx.state::<Params>()?);
            {
                let mut list = state.list.borrow_mut();
                match list.iter().position(|(n, _)| *n == name) {
                    Some(at) => {
                        list[at].1 = value;
                        let mut index = 0;
                        list.retain(|(n, _)| {
                            index += 1;
                            *n != name || index == at + 1
                        });
                    }
                    None => list.push((name, value)),
                }
            }
            state.update(cx);
            Ok(Value::Undefined)
        }),
        Method("sort", 0, |cx| {
            let state = cx.state::<Params>()?;
            // By UTF-16 code units, which differs from the order of characters.
            state.list.borrow_mut().sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            state.update(cx);
            Ok(Value::Undefined)
        }),
        Method("toString", 0, |cx| {
            let text = cx.state::<Params>()?.text();
            cx.new_string(&text)
        }),
        Iterable(|cx| {
            let state = cx.state::<Params>()?;
            let list = state.list.borrow();
            Ok(list.iter().map(|(n, v)| (cx.vm.new_string(n), cx.vm.new_string(v))).collect())
        }),
    ]);
