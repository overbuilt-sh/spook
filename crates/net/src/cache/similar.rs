//! Which parts of the query an answer does not depend on, as its server says:
//! <https://httpwg.org/http-extensions/draft-ietf-httpbis-no-vary-search.html>

use super::all;
use url::form_urlencoded;

/// What `No-Vary-Search` says. If any of it is not understood, all counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    any_order: bool,
    /// Whether only what is named matters, or all but that.
    only_named: bool,
    named: Vec<String>,
}

enum Value {
    Is(bool),
    Names(Vec<String>),
}

impl Rule {
    pub fn of(headers: &[(String, String)]) -> Option<Self> {
        let header = all(headers, "no-vary-search")?;
        let (mut any_order, mut params, mut except) = (false, Value::Is(false), None);
        let mut rest = header.trim();
        while !rest.is_empty() {
            let end = rest.find(|c: char| !c.is_ascii_lowercase() && c != '-').unwrap_or(rest.len());
            let (name, after) = rest.split_at(end);
            let (value, after) = match after.strip_prefix('=') {
                Some(after) => value(after)?,
                None => (Value::Is(true), after),
            };
            match (name, value) {
                ("key-order", Value::Is(is)) => any_order = is,
                ("params", value) => params = value,
                ("except", Value::Names(names)) => except = Some(names),
                _ => return None,
            }
            let after = after.trim_start();
            rest = match after.strip_prefix(',') {
                Some(next) if !next.trim_start().is_empty() => next.trim_start(),
                None if after.is_empty() => after,
                _ => return None,
            };
        }
        let (only_named, named) = match (params, except) {
            (Value::Is(true), except) => (true, except.unwrap_or_default()),
            (_, Some(_)) => return None,
            (Value::Is(false), None) => (false, Vec::new()),
            (Value::Names(names), None) => (false, names),
        };
        (any_order || only_named || !named.is_empty()).then_some(Self { any_order, only_named, named })
    }

    /// Whether two addresses that only differ in their queries get the same.
    pub fn joins(&self, a: &str, b: &str) -> bool {
        self.parts(a) == self.parts(b)
    }

    fn parts(&self, url: &str) -> Vec<(String, String)> {
        let query = url.split_once('?').map_or("", |(_, query)| query);
        let parts = form_urlencoded::parse(query.as_bytes()).into_owned();
        let mut parts: Vec<_> =
            parts.filter(|(name, _)| self.named.contains(name) == self.only_named).collect();
        if self.any_order {
            // Those of the same name stay as they are.
            parts.sort_by(|a, b| a.0.cmp(&b.0));
        }
        parts
    }
}

/// `?0`, `?1`, or strings in parentheses, and what comes after.
fn value(text: &str) -> Option<(Value, &str)> {
    if let Some(rest) = text.strip_prefix("?1") {
        return Some((Value::Is(true), rest));
    }
    if let Some(rest) = text.strip_prefix("?0") {
        return Some((Value::Is(false), rest));
    }
    let mut rest = text.strip_prefix('(')?.trim_start();
    let mut names = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix(')') {
            return Some((Value::Names(names), after));
        }
        let (name, after) = rest.strip_prefix('"')?.split_once('"')?;
        if name.contains('\\') || !(after.starts_with(' ') || after.starts_with(')')) {
            return None;
        }
        // They are written as in a query.
        let name = name.replace('&', "%26").replace('=', "%3D");
        let name = form_urlencoded::parse(name.as_bytes()).next().map(|(name, _)| name.into_owned());
        names.push(name.unwrap_or_default());
        rest = after.trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(header: &str) -> Option<Rule> {
        Rule::of(&[("no-vary-search".to_owned(), header.to_owned())])
    }

    #[test]
    fn queries_are_the_same_where_a_server_says_so() {
        let same = |header: &str, a: &str, b: &str| rule(header).unwrap().joins(a, b);
        assert!(same("key-order", "/?a=1&b=2", "/?b=2&a=1"));
        assert!(!same("key-order", "/?a=1&a=2", "/?a=2&a=1"));
        assert!(!same("key-order", "/?a=1&b=2", "/?b=2"));
        assert!(same("params", "/?a=1", "/"));
        assert!(same("params=(\"a\" \"b+c\")", "/?a=1&b%20c=2&d=3", "/?d=3"));
        assert!(!same("params=(\"a\")", "/?a=1&b=2", "/?a=1&b=3"));
        assert!(same("params=?1, except=(\"id\")", "/?id=1&x=2", "/?x=3&id=1"));
        assert!(!same("params, except=(\"id\")", "/?id=1", "/?id=2"));
        assert!(same("params=(\"x\"),key-order", "/?x=1&b=2&a=1", "/?a=1&b=2&x=2"));
    }

    #[test]
    fn what_is_not_understood_does_not_count() {
        for header in [
            "",
            "key-order=?0",
            "params=()",
            "params=(\"a\"), except=(\"b\")",
            "except=(\"a\")",
            "params=(a)",
            "params=(\"a\"\"b\")",
            "params=\"a\"",
            "params,",
            "params;a",
            "PARAMS",
        ] {
            assert_eq!(rule(header), None, "{header}");
        }
    }
}
