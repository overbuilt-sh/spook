//! Documents that go elsewhere after a while, because of a `<meta>` or a
//! header: <https://html.spec.whatwg.org/multipage/semantics.html#shared-declarative-refresh-steps>

use super::script::ReadyState;
use super::{location, navigable, timers};
use crate::webidl::{Cx, world_of};
use spook_dom::NodeId;
use spook_js::Value;
use spook_net::Url;

/// What a document will do once it is loaded.
#[derive(Debug, Default)]
pub enum Refresh {
    #[default]
    None,
    /// After so many seconds.
    Planned(u32, Url),
    /// Only the first one counts.
    Started,
}

/// A `<meta>` was put into a document.
pub fn meta(cx: &mut Cx, node: NodeId) {
    let (content, document) = {
        let tree = cx.world.document.borrow();
        let Some(element) = tree.element(node) else { return };
        let is_refresh = element.attr("http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh"));
        let Some(content) = element.attr("content").filter(|_| is_refresh) else { return };
        (content.to_owned(), tree.owner(node))
    };
    // Those in shadow trees do not count.
    if cx.world.document.borrow().root_of(node) == document {
        plan(cx, document, &content);
    }
}

/// Takes in what a header or a `<meta>` says.
pub fn plan(cx: &mut Cx, document: NodeId, content: &str) {
    let info = cx.world.info(document);
    let Some(window) = cx.world.window_for(document) else { return };
    if !matches!(*info.refresh.borrow(), Refresh::None) || !window.scripts_run() {
        return;
    }
    let Some((time, address)) = parse(content) else { return };
    let url = match address {
        Some(address) => cx.world.resolve(document, address),
        None => Some(info.url.borrow().clone()),
    };
    let Some(url) = url.filter(|url| url.scheme() != "javascript") else { return };
    *info.refresh.borrow_mut() = Refresh::Planned(time, url);
    if info.ready.get() == ReadyState::Complete {
        cx.in_realm(window.realm, |cx| start(cx, document));
    }
}

/// The document is loaded, so the time runs. Its window is the current one.
pub fn start(cx: &mut Cx, document: NodeId) {
    let info = cx.world.info(document);
    let Refresh::Planned(time, _) = *info.refresh.borrow() else { return };
    let run = cx.vm.new_function_from("", 0, |vm, _| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let mut cx = Cx::new(vm, &world);
        let window = cx.window();
        let info = world.info(window.document.get());
        let planned = info.refresh.replace(Refresh::Started);
        if let Refresh::Planned(_, url) = planned {
            // Nothing else would show what is new at the same address.
            let is_own = *info.url.borrow() == url;
            if is_own && !window.navigable.is_initial.get() {
                location::reload(&mut cx);
                return Ok(Value::Undefined);
            }
            navigable::navigate(&mut cx, &window.navigable, url, true);
        }
        Ok(Value::Undefined)
    });
    timers::start(cx, run.into(), Vec::new(), f64::from(time) * 1000.0, false);
}

/// The seconds and the address, if there is one.
fn parse(content: &str) -> Option<(u32, Option<&str>)> {
    const SPACE: [char; 5] = [' ', '\t', '\n', '\r', '\x0c'];
    let rest = content.trim_start_matches(SPACE);
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = &rest[..rest.len() - after.len()];
    if digits.is_empty() && !after.starts_with('.') {
        return None;
    }
    let time = if digits.is_empty() { 0 } else { digits.parse().unwrap_or(u32::MAX) };
    let rest = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if !rest.is_empty() && !rest.starts_with([';', ',']) && !rest.starts_with(SPACE) {
        return None;
    }
    let rest = rest.trim_start_matches(SPACE);
    let rest = rest.strip_prefix([';', ',']).unwrap_or(rest).trim_start_matches(SPACE);
    if rest.is_empty() {
        return Some((time, None));
    }
    let named = rest.get(..3).filter(|name| name.eq_ignore_ascii_case("url"));
    let named = named.and_then(|_| rest[3..].trim_start_matches(SPACE).strip_prefix('='));
    let address = match named {
        Some(address) => address.trim_start_matches(SPACE),
        // An address that only starts like the name is not in quotes.
        None => return Some((time, Some(unquoted(rest)))),
    };
    Some((time, Some(unquoted(address))))
}

fn unquoted(address: &str) -> &str {
    let quote = address.chars().next().filter(|c| matches!(c, '"' | '\''));
    quote.map_or(address, |quote| address[1..].split(quote).next().unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_say_when_and_where() {
        for (content, expected) in [
            ("", None),
            ("x", None),
            ("1x;url=foo", None),
            ("-1", None),
            ("5", Some((5, None))),
            (" 5.9. ;", Some((5, None))),
            (".5; a", Some((0, Some("a")))),
            ("1; URL = 'a\"b'c", Some((1, Some("a\"b")))),
            ("1,'a'", Some((1, Some("a")))),
            ("1 urlfoo", Some((1, Some("urlfoo")))),
            ("1;;url=foo", Some((1, Some(";url=foo")))),
            ("99999999999", Some((u32::MAX, None))),
        ] {
            assert_eq!(parse(content), expected, "{content:?}");
        }
    }
}
