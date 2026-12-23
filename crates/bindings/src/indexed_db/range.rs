//! <https://w3c.github.io/IndexedDB/#keyrange>

use super::keys;
use crate::html::structured_clone::Found;
use crate::webidl::Member::{Get, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_databases::{Direction, Key, Range};
use spook_js::{JsResult, Value};

struct KeyRange(Range);

impl State for KeyRange {}

/// What a query asks for. Nothing means everything, unless `is_required`:
/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key-range>
pub fn convert(cx: &mut Cx, value: Value, is_required: bool) -> JsResult<Range> {
    if let Some(range) = cx.state_of::<KeyRange>(value) {
        return Ok(range.0.clone());
    }
    if value.is_nullish() && !is_required {
        return Ok(Range::default());
    }
    keys::required(cx, value).map(Range::only)
}

pub fn direction(cx: &mut Cx, value: Option<Value>) -> JsResult<Direction> {
    let Some(value) = value else { return Ok(Direction::Next) };
    Ok(match cx.text(value)?.as_str() {
        "next" => Direction::Next,
        "nextunique" => Direction::NextUnique,
        "prev" => Direction::Prev,
        "prevunique" => Direction::PrevUnique,
        _ => return cx.type_error("There is no such direction"),
    })
}

/// What `getAll()` and its like want.
pub struct Query {
    pub range: Range,
    pub direction: Direction,
    /// 0 if there is no limit.
    pub most: usize,
}

fn count(cx: &mut Cx, value: Option<Value>) -> JsResult<usize> {
    let count = value.map(|value| cx.whole(value)).transpose()?.unwrap_or(0);
    if u32::try_from(count).is_err() { cx.type_error("The count is out of range") } else { Ok(count) }
}

/// The options of `getAllRecords()`, or of the others if the first argument is
/// no key.
pub fn options(cx: &mut Cx) -> JsResult<[Option<Value>; 3]> {
    let options = cx.dict(0)?;
    Ok([cx.member(options, "count")?, cx.member(options, "direction")?, cx.member(options, "query")?])
}

pub fn query_of(cx: &mut Cx, [most, to, query]: [Option<Value>; 3]) -> JsResult<Query> {
    let (most, direction) = (count(cx, most)?, direction(cx, to)?);
    Ok(Query { range: convert(cx, query.unwrap_or_default(), false)?, direction, most })
}

/// <https://w3c.github.io/IndexedDB/#create-a-request-to-retrieve-multiple-items>
pub fn query(cx: &mut Cx) -> JsResult<Query> {
    let first = cx.arg(0);
    // <https://w3c.github.io/IndexedDB/#is-a-potentially-valid-key-range>
    let is_options =
        first.is_object() && !cx.is(first, "IDBKeyRange") && keys::convert(cx, first)? == Found::Nothing;
    if is_options {
        let options = options(cx)?;
        return query_of(cx, options);
    }
    let most = count(cx, Some(cx.arg(1)).filter(|value| !value.is_undefined()))?;
    Ok(Query { range: convert(cx, first, false)?, direction: Direction::Next, most })
}

fn make(cx: &mut Cx, range: Range) -> JsResult {
    cx.create("IDBKeyRange", KeyRange(range))
}

fn end(cx: &mut Cx, name: &'static str, of: fn(&Range) -> &Option<(Key, bool)>) -> JsResult {
    let range = cx.state::<KeyRange>()?;
    cx.cached(name, |cx| match of(&range.0) {
        Some((key, _)) => keys::value(cx, key),
        None => Ok(Value::Undefined),
    })
}

fn is_open(cx: &mut Cx, of: fn(&Range) -> &Option<(Key, bool)>) -> JsResult {
    // Without an end, there is nothing that it would have.
    Ok(of(&cx.state::<KeyRange>()?.0).as_ref().is_none_or(|(_, is_open)| *is_open).into())
}

pub const KEY_RANGE: Interface = interface("IDBKeyRange").everywhere().members(&[
    Get("lower", |cx| end(cx, "lower", |range| &range.lower)),
    Get("upper", |cx| end(cx, "upper", |range| &range.upper)),
    Get("lowerOpen", |cx| is_open(cx, |range| &range.lower)),
    Get("upperOpen", |cx| is_open(cx, |range| &range.upper)),
    Static("only", 1, |cx| {
        let key = keys::required(cx, cx.arg(0))?;
        make(cx, Range::only(key))
    }),
    Static("lowerBound", 1, |cx| {
        let lower = Some((keys::required(cx, cx.arg(0))?, cx.bool(1)));
        make(cx, Range { lower, upper: None })
    }),
    Static("upperBound", 1, |cx| {
        let upper = Some((keys::required(cx, cx.arg(0))?, cx.bool(1)));
        make(cx, Range { lower: None, upper })
    }),
    Static("bound", 2, |cx| {
        let (lower, upper) = (keys::required(cx, cx.arg(0))?, keys::required(cx, cx.arg(1))?);
        let (is_lower_open, is_upper_open) = (cx.bool(2), cx.bool(3));
        let order = lower.to_bytes().cmp(&upper.to_bytes());
        if order.is_gt() || (order.is_eq() && (is_lower_open || is_upper_open)) {
            return cx.throw("DataError", "The range would be empty");
        }
        make(cx, Range { lower: Some((lower, is_lower_open)), upper: Some((upper, is_upper_open)) })
    }),
    Method("includes", 1, |cx| {
        let key = keys::required(cx, cx.arg(0))?;
        Ok(cx.state::<KeyRange>()?.0.includes(&key).into())
    }),
]);
