//! <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes>

use crate::dom::mutation;
use crate::webidl::{Cx, Reflect};
use spook_js::{JsResult, Value};

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers>
pub fn parse_integer(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: i64 = digits[..end].parse().ok()?;
    Some(if negative { -number } else { number })
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values>
pub fn parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let mut end = 0;
    let mut seen = (false, false);
    for (at, c) in text.char_indices() {
        let before = text[..at].chars().next_back();
        let fits = match c {
            '0'..='9' => {
                seen.0 = true;
                true
            }
            '+' | '-' => matches!(before, None | Some('e' | 'E')),
            '.' => !text[..at].contains(['.', 'e', 'E']),
            'e' | 'E' => seen.0 && !std::mem::replace(&mut seen.1, true),
            _ => false,
        };
        if !fits {
            break;
        }
        end = at + 1;
    }
    // An exponent without digits does not count.
    (1..=end).rev().find_map(|end| text[..end].parse().ok()).filter(|n: &f64| n.is_finite())
}

fn unsigned(text: Option<&str>) -> Option<u32> {
    text.and_then(parse_integer).filter(|n| (0..=2_147_483_647).contains(n)).map(|n| n as u32)
}

pub fn get(cx: &mut Cx, attribute: &str, kind: Reflect) -> JsResult {
    let node = cx.this_node()?;
    let value = mutation::attr(cx, node, attribute);
    let value = value.as_deref();
    let number = |n: f64| Ok(n.into());
    match kind {
        Reflect::Str => cx.new_string(value.unwrap_or("")),
        Reflect::NullableStr => cx.nullable(value),
        Reflect::Bool => Ok(value.is_some().into()),
        Reflect::Long(default) => {
            let n = value.and_then(parse_integer).and_then(|n| i32::try_from(n).ok());
            number(f64::from(n.unwrap_or(default)))
        }
        Reflect::ULong(default) => number(f64::from(unsigned(value).unwrap_or(default))),
        Reflect::Positive(default) => {
            number(f64::from(unsigned(value).filter(|n| *n > 0).unwrap_or(default)))
        }
        Reflect::NonNegative(default) => number(unsigned(value).map_or(f64::from(default), f64::from)),
        Reflect::Clamped(low, default, high) => {
            let n = value.and_then(parse_integer).filter(|n| *n >= 0);
            number(n.map_or(f64::from(default), |n| n.clamp(low.into(), high.into()) as f64))
        }
        Reflect::Double(default) => number(value.and_then(parse_float).unwrap_or(default)),
        Reflect::Url => {
            let Some(value) = value else { return cx.new_string("") };
            let url = cx.world.resolve(node, value);
            cx.new_string(url.as_ref().map_or(value, |url| url.as_str()))
        }
        Reflect::Enum(known, missing, invalid) => {
            let found = value.map(|v| known.iter().find(|k| k.eq_ignore_ascii_case(v)).unwrap_or(&invalid));
            cx.new_string(found.unwrap_or(&missing))
        }
        Reflect::NullableEnum(known, invalid) => {
            let found = value.map(|v| *known.iter().find(|k| k.eq_ignore_ascii_case(v)).unwrap_or(&invalid));
            cx.nullable(found)
        }
    }
}

pub fn set(cx: &mut Cx, attribute: &str, kind: Reflect) -> JsResult {
    let node = cx.this_node()?;
    let text = match kind {
        Reflect::Str | Reflect::Url | Reflect::Enum(..) => cx.string(0)?,
        Reflect::NullableStr | Reflect::NullableEnum(..) => match cx.nullable_string(0)? {
            Some(text) => text,
            None => {
                mutation::remove_attr(cx, node, attribute);
                return Ok(Value::Undefined);
            }
        },
        Reflect::Bool => {
            if cx.bool(0) {
                mutation::set_attr(cx, node, attribute, "");
            } else {
                mutation::remove_attr(cx, node, attribute);
            }
            return Ok(Value::Undefined);
        }
        Reflect::Long(_) => cx.long(0)?.to_string(),
        Reflect::NonNegative(_) => {
            let n = cx.long(0)?;
            if n < 0 {
                return cx.throw("IndexSizeError", "The value must not be negative");
            }
            n.to_string()
        }
        Reflect::ULong(default) | Reflect::Clamped(_, default, _) => {
            let n = cx.ulong(0)?;
            (if n > 2_147_483_647 { default } else { n }).to_string()
        }
        Reflect::Positive(default) => {
            let n = cx.ulong(0)?;
            if n == 0 {
                return cx.throw("IndexSizeError", "The value must not be zero");
            }
            (if n > 2_147_483_647 { default } else { n }).to_string()
        }
        Reflect::Double(_) => {
            let n = cx.double(0)?;
            cx.text(n.into())?
        }
    };
    mutation::set_attr(cx, node, attribute, &text);
    Ok(Value::Undefined)
}
