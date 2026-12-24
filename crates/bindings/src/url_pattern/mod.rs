//! Patterns for addresses: <https://urlpattern.spec.whatwg.org/>

mod init;
mod pattern;

use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
pub use init::Init;
use init::{HASH, HOSTNAME, NAMES, PATHNAME, PORT, PROTOCOL, SEARCH, parts_of};
use pattern::{Component, Groups, Options};
use spook_js::regexp::MatchError;
use spook_js::{JsResult, ObjectId, Value};
use spook_storage::List;
use std::sync::Arc;
use url::Url;

/// Why something is no pattern.
pub type Invalid = &'static str;

/// What addresses have to be like.
#[derive(Debug)]
pub struct UrlPattern {
    parts: [Component; 8],
    ignores_case: bool,
}

impl UrlPattern {
    /// <https://urlpattern.spec.whatwg.org/#url-pattern-create>
    pub fn new(init: &Init, ignores_case: bool) -> Result<Self, Invalid> {
        let mut parts = init.complete(true)?.map(|part| part.unwrap_or_else(|| "*".to_owned()));
        let is_usual = matches!(
            (parts[PROTOCOL].as_str(), parts[PORT].as_str()),
            ("http" | "ws", "80") | ("https" | "wss", "443") | ("ftp", "21")
        );
        if is_usual {
            parts[PORT].clear();
        }
        Self::compile(parts, ignores_case)
    }

    fn compile(parts: [String; 8], ignores_case: bool) -> Result<Self, Invalid> {
        let [protocol, username, password, hostname, port, pathname, search, hash] = parts;
        let plain = Options::default();
        let after = Options { ignores_case, ..plain };
        let protocol = Component::new(&protocol, init::protocol, &plain)?;
        let host = Options { delimiter: Some('.'), ..plain };
        let is_address = ["[", "{[", "\\["].iter().any(|start| hostname.starts_with(start));
        let encode_host = if is_address { init::address } else { init::hostname };
        let pathname = if init::may_be_special(&protocol) {
            let options = Options { delimiter: Some('/'), prefix: Some('/'), ignores_case };
            Component::new(&pathname, init::pathname, &options)?
        } else {
            Component::new(&pathname, init::opaque_path, &after)?
        };
        let parts = [
            protocol,
            Component::new(&username, init::username, &plain)?,
            Component::new(&password, init::password, &plain)?,
            Component::new(&hostname, encode_host, &host)?,
            Component::new(&port, init::port, &plain)?,
            pathname,
            Component::new(&search, init::search, &after)?,
            Component::new(&hash, init::hash, &after)?,
        ];
        Ok(Self { parts, ignores_case })
    }

    /// Reads a pattern like `https://*.example/:name`.
    pub fn parse(text: &str, base: Option<&str>, ignores_case: bool) -> Result<Self, Invalid> {
        let mut init = Init::parse(text)?;
        if base.is_none() && init.parts[PROTOCOL].is_none() {
            return Err("this pattern is relative, but has no base URL");
        }
        init.base = base.map(str::to_owned);
        Self::new(&init, ignores_case)
    }

    pub fn has_regexp(&self) -> bool {
        self.parts.iter().any(|part| part.has_regexp)
    }

    /// `patience` goes down by one for every 16384 steps that this takes, and
    /// nothing matches once it is used up.
    pub fn matches(&self, url: &Url, patience: &mut u32) -> bool {
        let mut is_over = || {
            *patience = patience.saturating_sub(1);
            *patience == 0
        };
        matches!(self.find(&parts_of(url), &mut is_over), Ok(Some(_)))
    }

    /// Adds what [`Self::read`] needs to make the same pattern again.
    pub fn write(&self, out: &mut List) {
        out.push(("ignoreCase".to_owned(), self.ignores_case.to_string()));
        out.extend(
            NAMES.into_iter().zip(&self.parts).map(|(name, part)| (name.to_owned(), part.text.clone())),
        );
    }

    /// `first` is what was next.
    pub fn read(first: (String, String), rest: &mut impl Iterator<Item = (String, String)>) -> Option<Self> {
        if first.0 != "ignoreCase" {
            return None;
        }
        let mut parts: [String; 8] = Default::default();
        for (name, part) in NAMES.into_iter().zip(&mut parts) {
            *part = rest.next().filter(|(found, _)| found == name)?.1;
        }
        Self::compile(parts, first.1 == "true").ok()
    }

    fn find(
        &self,
        parts: &[String; 8],
        interrupt: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Vec<Groups>>, MatchError> {
        self.parts.iter().zip(parts).map(|(own, part)| own.find(part, interrupt)).collect()
    }
}

struct PatternState(Arc<UrlPattern>);

impl State for PatternState {}

enum Input {
    Text(String),
    Parts(Init),
}

/// Reads the dictionary `URLPatternInit`.
fn read_init(cx: &mut Cx, object: Option<ObjectId>) -> JsResult<Init> {
    let mut init = Init { base: cx.member_string(object, "baseURL")?, ..Init::default() };
    for part in [HASH, HOSTNAME, 2, PATHNAME, PORT, PROTOCOL, SEARCH, 1] {
        init.parts[part] = cx.member_string(object, NAMES[part])?;
    }
    Ok(init)
}

fn read_input(cx: &mut Cx) -> JsResult<Input> {
    let given = cx.arg(0);
    if given.is_nullish() || given.is_object() {
        let object = cx.dict(0)?;
        return Ok(Input::Parts(read_init(cx, object)?));
    }
    Ok(Input::Text(cx.string(0)?))
}

fn construct(cx: &mut Cx) -> JsResult {
    let input = read_input(cx)?;
    let given = cx.arg(1);
    let has_base = cx.arg_count() > 2 || !(given.is_nullish() || given.is_object());
    let base = if has_base { Some(cx.string(1)?) } else { None };
    let options = cx.dict(if has_base { 2 } else { 1 })?;
    let ignores_case = cx.member(options, "ignoreCase")?.is_some_and(|value| cx.vm.to_boolean(value));
    let pattern = match input {
        Input::Text(text) => UrlPattern::parse(&text, base.as_deref(), ignores_case),
        Input::Parts(_) if base.is_some() => Err("the base URL belongs into the first argument"),
        Input::Parts(init) => UrlPattern::new(&init, ignores_case),
    };
    match pattern {
        Ok(pattern) => cx.construct(PatternState(Arc::new(pattern))),
        Err(reason) => no_pattern(cx, reason),
    }
}

/// Everything that other interfaces take for a pattern:
/// <https://urlpattern.spec.whatwg.org/#build-a-url-pattern-from-a-web-idl-value>
pub fn compatible(cx: &mut Cx, value: Value, base: &Url) -> JsResult<Arc<UrlPattern>> {
    if let Some(pattern) = cx.state_of::<PatternState>(value) {
        return Ok(pattern.0.clone());
    }
    let pattern = if let Value::Object(object) = value {
        let mut init = read_init(cx, Some(object))?;
        init.base.get_or_insert_with(|| base.to_string());
        UrlPattern::new(&init, false)
    } else {
        UrlPattern::parse(&cx.text(value)?, Some(base.as_str()), false)
    };
    pattern.map(Arc::new).or_else(|reason| no_pattern(cx, reason))
}

fn no_pattern<T>(cx: &mut Cx, reason: Invalid) -> JsResult<T> {
    cx.type_error(&format!("This is no pattern for addresses: {reason}"))
}

/// What an address is made of, and what each group found in it.
type Found = (Input, Option<String>, [String; 8], Vec<Groups>);

/// <https://urlpattern.spec.whatwg.org/#url-pattern-match>
fn find(cx: &mut Cx) -> JsResult<Option<Found>> {
    let pattern = cx.state::<PatternState>()?.0.clone();
    let input = read_input(cx)?;
    let base = if cx.has(1) { Some(cx.string(1)?) } else { None };
    let parts = match (&input, &base) {
        (Input::Parts(_), Some(_)) => {
            return cx.type_error("The base URL belongs into the first argument");
        }
        (Input::Parts(init), None) => {
            init.complete(false).ok().map(|parts| parts.map(Option::unwrap_or_default))
        }
        (Input::Text(text), None) => Url::parse(text).ok().map(|url| parts_of(&url)),
        (Input::Text(text), Some(base)) => {
            Url::parse(base).ok().and_then(|base| base.join(text).ok()).map(|url| parts_of(&url))
        }
    };
    let Some(parts) = parts else { return Ok(None) };
    match pattern.find(&parts, &mut || cx.vm.should_stop()) {
        Ok(found) => Ok(found.map(|groups| (input, base, parts, groups))),
        Err(MatchError::Interrupted) => Err(cx.vm.terminate()),
        Err(MatchError::TooComplex) => cx.throw("OperationError", "The pattern is too complex"),
    }
}

fn exec(cx: &mut Cx) -> JsResult {
    let Some((input, base, parts, groups)) = find(cx)? else { return Ok(Value::Null) };
    let result = cx.vm.new_object();
    cx.hold(&[result.into()]);
    let mut inputs = match input {
        Input::Text(text) => vec![cx.new_string(&text)?],
        Input::Parts(init) => {
            let object = cx.vm.new_object();
            cx.hold(&[object.into()]);
            for (name, value) in
                std::iter::once(("baseURL", &init.base)).chain(NAMES.into_iter().zip(&init.parts))
            {
                if let Some(value) = value {
                    let value = cx.new_string(value)?;
                    cx.put(object, name, value);
                }
            }
            vec![object.into()]
        }
    };
    if let Some(base) = base {
        inputs.push(cx.new_string(&base)?);
    }
    let inputs = cx.vm.new_array(inputs);
    cx.put(result, "inputs", inputs.into());
    for ((name, part), groups) in NAMES.into_iter().zip(parts).zip(groups) {
        let (own, list) = (cx.vm.new_object(), cx.vm.new_object());
        cx.put(result, name, own.into());
        cx.put(own, "groups", list.into());
        for (name, value) in groups {
            let value = value.map_or(Ok(Value::Undefined), |value| cx.new_string(&value))?;
            cx.put(list, &name, value);
        }
        let part = cx.new_string(&part)?;
        cx.put(own, "input", part);
    }
    Ok(result.into())
}

fn text(cx: &mut Cx, part: usize) -> JsResult {
    let state = cx.state::<PatternState>()?;
    cx.new_string(&state.0.parts[part].text)
}

pub const URL_PATTERN: Interface = interface("URLPattern").everywhere().constructor(0, construct).members(&[
    Get("protocol", |cx| text(cx, PROTOCOL)),
    Get("username", |cx| text(cx, 1)),
    Get("password", |cx| text(cx, 2)),
    Get("hostname", |cx| text(cx, HOSTNAME)),
    Get("port", |cx| text(cx, PORT)),
    Get("pathname", |cx| text(cx, PATHNAME)),
    Get("search", |cx| text(cx, SEARCH)),
    Get("hash", |cx| text(cx, HASH)),
    Get("hasRegExpGroups", |cx| Ok(cx.state::<PatternState>()?.0.has_regexp().into())),
    Method("test", 0, |cx| Ok(find(cx)?.is_some().into())),
    Method("exec", 0, exec),
]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_addresses() {
        let base = Url::parse("https://a.org/dir/page?x").unwrap();
        let matches = |pattern: &str, url: &str| {
            let pattern = UrlPattern::parse(pattern, Some(base.as_str()), false);
            pattern.ok().map(|pattern| pattern.matches(&base.join(url).unwrap(), &mut 8))
        };
        assert_eq!(matches("/*", "/any/thing?q"), Some(true));
        assert_eq!(matches("/logout", "/logout?next=1"), Some(true));
        assert_eq!(matches("/logout", "/logout/x"), Some(false));
        assert_eq!(matches("/item/:id", "/item/5"), Some(true));
        assert_eq!(matches("/item/:id", "/item/5/edit"), Some(false));
        assert_eq!(matches("/*/edit", "/item/5/edit"), Some(true));
        assert_eq!(matches("/*\\?*(^|&)add=*", "/x?add=1"), Some(true));
        assert_eq!(matches("/*\\?add=*", "/x?add=1"), Some(true));
        assert_eq!(matches("/*\\?add=*", "/x"), Some(false));
        assert_eq!(matches("/x?a=*", "/x?a=1"), Some(true));
        assert_eq!(matches("next", "/dir/next"), Some(true));
        assert_eq!(matches("https://a.org/*", "/x"), Some(true));
        assert_eq!(matches("https://b.org/*", "/x"), Some(false));
        assert_eq!(matches("https://*.org/*", "/x"), Some(true));
        assert_eq!(matches("/a{/b}?", "/a"), Some(true));
        assert_eq!(matches("/a{/b}?", "/a/b"), Some(true));
        assert_eq!(matches("/a{/b", "/a/b"), None);
    }
}
