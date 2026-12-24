use unicode_normalization::UnicodeNormalization;

use super::*;
use crate::heap::MAX_STRING;
use crate::numeric::is_space;
use crate::string::StringBuilder;
use icu_casemap::CaseMapper;
use icu_locale_core::LanguageIdentifier;

pub(super) fn set_up(vm: &mut Vm) {
    let parent = vm.intrinsics().object_prototype;
    let empty = vm.heap.new_string(JsString::empty());
    let prototype = vm.heap.new_object(Some(parent), Kind::String(empty));
    let string = vm.constructor("String", 1, construct, prototype);
    vm.methods(
        string,
        &[("fromCharCode", 1, from_char_code), ("fromCodePoint", 1, from_code_point), ("raw", 1, raw)],
    );
    vm.methods(
        prototype,
        &[
            ("at", 1, at),
            ("charAt", 1, |vm, call| {
                Ok(match unit_of_call(vm, call, "charAt")? {
                    Some(unit) => vm.heap.unit_string(unit).into(),
                    None => vm.new_string(""),
                })
            }),
            ("charCodeAt", 1, |vm, call| {
                Ok(Value::Number(unit_of_call(vm, call, "charCodeAt")?.map_or(f64::NAN, f64::from)))
            }),
            ("codePointAt", 1, |vm, call| {
                let text = this_text(vm, call, "codePointAt")?;
                let position = vm.to_integer(call.arg(vm, 0))?;
                if unit_at(&text, position).is_none() {
                    return Ok(Value::Undefined);
                }
                Ok(text.code_point_at(position as usize).map_or(Value::Undefined, |(p, _)| Value::from(p)))
            }),
            ("concat", 1, |vm, call| {
                require_coercible(vm, call, "concat")?;
                let mut result = vm.to_string_id(call.this())?;
                for index in 0..call.len() {
                    let next = vm.to_string_id(call.arg(vm, index))?;
                    let Value::String(joined) = vm.concat(result, next)? else { continue };
                    result = joined;
                }
                Ok(result.into())
            }),
            ("endsWith", 1, ends_with),
            ("includes", 1, |vm, call| {
                let (text, needle, start) = search_arguments(vm, call, "includes")?;
                Ok(text.index_of(&needle, start).is_some().into())
            }),
            ("indexOf", 1, |vm, call| {
                let text = this_text(vm, call, "indexOf")?;
                let needle = vm.to_js_string(call.arg(vm, 0))?;
                let start = vm.to_integer(call.arg(vm, 1))?.clamp(0.0, text.len() as f64);
                Ok(position_or_minus_one(text.index_of(&needle, start as usize)))
            }),
            ("isWellFormed", 0, |vm, call| Ok(this_text(vm, call, "isWellFormed")?.is_well_formed().into())),
            ("lastIndexOf", 1, |vm, call| {
                let text = this_text(vm, call, "lastIndexOf")?;
                let needle = vm.to_js_string(call.arg(vm, 0))?;
                let start = vm.to_number(call.arg(vm, 1))?;
                let start = if start.is_nan() { usize::MAX } else { start.max(0.0) as usize };
                Ok(position_or_minus_one(text.last_index_of(&needle, start)))
            }),
            ("localeCompare", 1, |vm, call| {
                let text = this_text(vm, call, "localeCompare")?;
                let other = vm.to_js_string(call.arg(vm, 0))?;
                intl::locale_compare(vm, call, &text, &other)
            }),
            ("match", 1, |vm, call| {
                let symbol = vm.names.sym_match;
                match_with(vm, call, symbol, "", "match")
            }),
            ("matchAll", 1, match_all),
            ("normalize", 0, normalize),
            ("padEnd", 1, |vm, call| pad(vm, call, false)),
            ("padStart", 1, |vm, call| pad(vm, call, true)),
            ("repeat", 1, repeat),
            ("replace", 2, |vm, call| replace(vm, call, false)),
            ("replaceAll", 2, |vm, call| replace(vm, call, true)),
            ("search", 1, |vm, call| {
                let symbol = vm.names.sym_search;
                match_with(vm, call, symbol, "", "search")
            }),
            ("slice", 2, |vm, call| {
                let text = this_text(vm, call, "slice")?;
                let length = text.len() as f64;
                let start = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
                let end = vm.relative_index(call.arg(vm, 1), length, length)?;
                Ok(vm.new_js_string(text.slice(start as usize, end.max(start) as usize)))
            }),
            ("split", 2, split),
            ("startsWith", 1, |vm, call| {
                let (text, needle, start) = search_arguments(vm, call, "startsWith")?;
                Ok(text.starts_with_at(&needle, start).into())
            }),
            ("substr", 2, |vm, call| {
                let text = this_text(vm, call, "substr")?;
                let length = text.len() as f64;
                let start = vm.relative_index(call.arg(vm, 0), length, 0.0)?;
                let count = call.arg(vm, 1);
                let count = if count.is_undefined() { length } else { vm.to_integer(count)? };
                let end = (start + count.max(0.0)).min(length);
                Ok(vm.new_js_string(text.slice(start as usize, end as usize)))
            }),
            ("substring", 2, |vm, call| {
                let text = this_text(vm, call, "substring")?;
                let length = text.len() as f64;
                let start = vm.to_integer(call.arg(vm, 0))?.clamp(0.0, length);
                let end = call.arg(vm, 1);
                let end = if end.is_undefined() { length } else { vm.to_integer(end)?.clamp(0.0, length) };
                Ok(vm.new_js_string(text.slice(start.min(end) as usize, start.max(end) as usize)))
            }),
            ("toLocaleLowerCase", 0, |vm, call| to_locale_case(vm, call, false)),
            ("toLocaleUpperCase", 0, |vm, call| to_locale_case(vm, call, true)),
            ("toLowerCase", 0, to_lower_case),
            ("toUpperCase", 0, to_upper_case),
            ("toString", 0, this_string_value),
            ("valueOf", 0, this_string_value),
            ("toWellFormed", 0, |vm, call| {
                let text = this_text(vm, call, "toWellFormed")?;
                if text.is_well_formed() {
                    return Ok(vm.new_js_string(text));
                }
                Ok(vm.new_string(&text.to_string()))
            }),
            ("trim", 0, |vm, call| trim(vm, call, true, true)),
        ],
    );
    for (name, alias, function) in [
        ("trimStart", "trimLeft", (|vm, call| trim(vm, call, true, false)) as Native),
        ("trimEnd", "trimRight", |vm, call| trim(vm, call, false, true)),
    ] {
        let function = vm.method(prototype, name, 0, function);
        let alias = vm.heap.intern(&JsString::from(alias));
        vm.heap.put(prototype, alias, function.into(), Flags::HIDDEN);
    }
    set_up_html(vm, prototype);
    let iterator = vm.names.sym_iterator;
    vm.method(prototype, iterator, 0, |vm, call| {
        require_coercible(vm, call, "[Symbol.iterator]")?;
        let string = vm.to_string_id(call.this())?;
        let prototype = vm.intrinsics().string_iterator_prototype;
        Ok(vm.heap.new_object(Some(prototype), Kind::StringIterator { string, position: 0 }).into())
    });
    let intrinsics = vm.intrinsics_mut();
    intrinsics.string = string;
    intrinsics.string_prototype = prototype;
}

/// The methods of Annex B that wrap text in HTML elements.
fn set_up_html(vm: &mut Vm, prototype: ObjectId) {
    macro_rules! html {
        ($($name:literal, $tag:literal, $attribute:literal;)*) => {
            &[$(($name, if $attribute.is_empty() { 0 } else { 1 }, |vm, call| {
                let text = this_text(vm, call, $name)?;
                let mut out = StringBuilder::new();
                out.push_str(concat!("<", $tag));
                if !$attribute.is_empty() {
                    let value = vm.to_js_string(call.arg(vm, 0))?;
                    out.push_str(concat!(" ", $attribute, "=\""));
                    for unit in value.units() {
                        if unit == u16::from(b'"') { out.push_str("&quot;") } else { out.push_unit(unit) }
                    }
                    out.push_str("\"");
                }
                out.push_str(">");
                out.push(&text);
                out.push_str(concat!("</", $tag, ">"));
                Ok(vm.new_js_string(out.finish()))
            })),*]
        };
    }
    vm.methods(
        prototype,
        html! {
            "anchor", "a", "name"; "big", "big", ""; "blink", "blink", ""; "bold", "b", ""; "fixed", "tt", "";
            "fontcolor", "font", "color"; "fontsize", "font", "size"; "italics", "i", ""; "link", "a", "href";
            "small", "small", ""; "strike", "strike", ""; "sub", "sub", ""; "sup", "sup", "";
        },
    );
}

fn require_coercible(vm: &mut Vm, call: &Call, method: &str) -> JsResult<()> {
    if call.this().is_nullish() {
        return vm.throw_type(&format!("String.prototype.{method} called on null or undefined"));
    }
    Ok(())
}

fn this_text(vm: &mut Vm, call: &Call, method: &str) -> JsResult<JsString> {
    require_coercible(vm, call, method)?;
    vm.to_js_string(call.this())
}

fn this_string_value(vm: &mut Vm, call: &Call) -> JsResult {
    match call.this() {
        Value::String(_) => return Ok(call.this()),
        Value::Object(id) => {
            if let Kind::String(string) = vm.heap[id].kind {
                return Ok(string.into());
            }
        }
        _ => {}
    }
    vm.wrong_receiver("String.prototype.toString", call.this())
}

/// The unit of the string a method was called on, at its first argument.
fn unit_of_call(vm: &mut Vm, call: &Call, method: &str) -> JsResult<Option<u16>> {
    require_coercible(vm, call, method)?;
    let text = vm.to_string_id(call.this())?;
    let position = vm.to_integer(call.arg(vm, 0))?;
    Ok(if position < 0.0 { None } else { vm.heap.unit_at(text, position as usize) })
}

fn unit_at(text: &JsString, position: f64) -> Option<u16> {
    if position < 0.0 || position >= text.len() as f64 { None } else { text.at(position as usize) }
}

fn position_or_minus_one(position: Option<usize>) -> Value {
    position.map_or(Value::Number(-1.0), Value::from)
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    let string = if call.is_empty() {
        vm.heap.new_string(JsString::empty())
    } else if let (Value::Symbol(symbol), false) = (value, call.is_construct()) {
        let text = format!("Symbol({})", vm.heap[symbol].text);
        vm.heap.new_string(JsString::from(text.as_str()))
    } else {
        vm.to_string_id(value)?
    };
    if !call.is_construct() {
        return Ok(string.into());
    }
    Ok(vm.create_from(call.new_target(), |i| i.string_prototype, Kind::String(string))?.into())
}

fn from_char_code(vm: &mut Vm, call: &Call) -> JsResult {
    let mut out = StringBuilder::new();
    for index in 0..call.len() {
        out.push_unit(vm.to_int32(call.arg(vm, index))? as u16);
    }
    Ok(vm.new_js_string(out.finish()))
}

fn from_code_point(vm: &mut Vm, call: &Call) -> JsResult {
    let mut out = StringBuilder::new();
    for index in 0..call.len() {
        let point = vm.to_number(call.arg(vm, index))?;
        if point.fract() != 0.0 || !(0.0..=1_114_111.0).contains(&point) {
            let text = crate::numeric::number_to_string(point);
            return vm.throw_range(&format!("Invalid code point {text}"));
        }
        out.push_code_point(point as u32);
    }
    Ok(vm.new_js_string(out.finish()))
}

fn raw(vm: &mut Vm, call: &Call) -> JsResult {
    let cooked = vm.to_object(call.arg(vm, 0))?;
    let raw = vm.get(cooked, vm.names.raw)?;
    let raw = vm.to_object(raw)?;
    let length = vm.length_of(raw)?;
    let mut out = StringBuilder::new();
    let mut position = 0.0;
    while position < length {
        vm.tick()?;
        let part = vm.get_position(raw, position)?;
        out.push(&vm.to_js_string(part)?);
        position += 1.0;
        if position < length && position < call.len() as f64 {
            out.push(&vm.to_js_string(call.arg(vm, position as usize))?);
        }
        check_length(vm, out.len())?;
    }
    Ok(vm.new_js_string(out.finish()))
}

fn check_length(vm: &mut Vm, length: usize) -> JsResult<()> {
    if length > MAX_STRING { vm.throw_range("Invalid string length") } else { Ok(()) }
}

fn at(vm: &mut Vm, call: &Call) -> JsResult {
    let text = this_text(vm, call, "at")?;
    let index = vm.to_integer(call.arg(vm, 0))?;
    let position = if index < 0.0 { text.len() as f64 + index } else { index };
    Ok(match unit_at(&text, position) {
        Some(unit) => vm.heap.unit_string(unit).into(),
        None => Value::Undefined,
    })
}

/// `IsRegExp`
pub(super) fn is_regexp(vm: &mut Vm, value: Value) -> JsResult<bool> {
    let Value::Object(object) = value else { return Ok(false) };
    let matcher = vm.get(object, vm.names.sym_match)?;
    if !matcher.is_undefined() {
        return Ok(vm.to_boolean(matcher));
    }
    Ok(matches!(vm.heap[object].kind, Kind::RegExp(_)))
}

/// The text, what to look for in it, and from where.
fn search_arguments(vm: &mut Vm, call: &Call, method: &str) -> JsResult<(JsString, JsString, usize)> {
    let text = this_text(vm, call, method)?;
    if is_regexp(vm, call.arg(vm, 0))? {
        return vm.throw_type(&format!(
            "First argument to String.prototype.{method} must not be a regular expression"
        ));
    }
    let needle = vm.to_js_string(call.arg(vm, 0))?;
    let start = vm.to_integer(call.arg(vm, 1))?.clamp(0.0, text.len() as f64);
    Ok((text, needle, start as usize))
}

fn ends_with(vm: &mut Vm, call: &Call) -> JsResult {
    let (text, needle, end) = search_arguments(vm, call, "endsWith")?;
    let end = if call.arg(vm, 1).is_undefined() { text.len() } else { end };
    let found = end.checked_sub(needle.len()).is_some_and(|start| text.starts_with_at(&needle, start));
    Ok(found.into())
}

/// Applies a function to the text between lone surrogates, which it leaves alone.
fn map_text(text: &JsString, f: impl Fn(&str) -> String) -> JsString {
    let mut out = StringBuilder::new();
    let mut part = String::new();
    for point in text.code_points() {
        match char::from_u32(point) {
            Some(c) => part.push(c),
            None => {
                out.push_str(&f(&std::mem::take(&mut part)));
                out.push_code_point(point);
            }
        }
    }
    out.push_str(&f(&part));
    out.finish()
}

/// Maps the bytes of a string that is all ASCII.
fn map_ascii(text: &JsString, f: fn(&u8) -> u8) -> Option<JsString> {
    match text {
        JsString::Latin1(bytes) if bytes.is_ascii() => Some(JsString::Latin1(bytes.iter().map(f).collect())),
        _ => None,
    }
}

fn to_lower_case(vm: &mut Vm, call: &Call) -> JsResult {
    let text = this_text(vm, call, "toLowerCase")?;
    if let Some(mapped) = map_ascii(&text, u8::to_ascii_lowercase) {
        return Ok(vm.new_js_string(mapped));
    }
    let lower = |s: &str| CaseMapper::new().lowercase_to_string(s, &LanguageIdentifier::UNKNOWN).into_owned();
    Ok(vm.new_js_string(map_text(&text, lower)))
}

fn to_upper_case(vm: &mut Vm, call: &Call) -> JsResult {
    let text = this_text(vm, call, "toUpperCase")?;
    if let Some(mapped) = map_ascii(&text, u8::to_ascii_uppercase) {
        return Ok(vm.new_js_string(mapped));
    }
    let upper = |s: &str| CaseMapper::new().uppercase_to_string(s, &LanguageIdentifier::UNKNOWN).into_owned();
    Ok(vm.new_js_string(map_text(&text, upper)))
}

/// `TransformCase`. Turkish and some other languages have rules of their own.
fn to_locale_case(vm: &mut Vm, call: &Call, is_upper: bool) -> JsResult {
    let text = this_text(vm, call, if is_upper { "toLocaleUpperCase" } else { "toLocaleLowerCase" })?;
    let language = intl::requested_language(vm, call.arg(vm, 0))?;
    let mapper = CaseMapper::new();
    let map = |s: &str| {
        let mapped = if is_upper {
            mapper.uppercase_to_string(s, &language)
        } else {
            mapper.lowercase_to_string(s, &language)
        };
        mapped.into_owned()
    };
    Ok(vm.new_js_string(map_text(&text, map)))
}

fn normalize(vm: &mut Vm, call: &Call) -> JsResult {
    let text = this_text(vm, call, "normalize")?;
    let form = call.arg(vm, 0);
    let form = if form.is_undefined() { "NFC".to_owned() } else { vm.to_js_string(form)?.to_string() };
    let f: fn(&str) -> String = match form.as_str() {
        "NFC" => |s| s.nfc().collect(),
        "NFD" => |s| s.nfd().collect(),
        "NFKC" => |s| s.nfkc().collect(),
        "NFKD" => |s| s.nfkd().collect(),
        _ => return vm.throw_range("The normalization form should be one of NFC, NFD, NFKC, NFKD"),
    };
    Ok(vm.new_js_string(map_text(&text, f)))
}

fn trim(vm: &mut Vm, call: &Call, start: bool, end: bool) -> JsResult {
    let text = this_text(vm, call, "trim")?;
    let space = |u: u16| char::from_u32(u32::from(u)).is_some_and(is_space);
    let mut from = 0;
    let mut to = text.len();
    while start && from < to && text.at(from).is_some_and(space) {
        from += 1;
    }
    while end && to > from && text.at(to - 1).is_some_and(space) {
        to -= 1;
    }
    Ok(vm.new_js_string(text.slice(from, to)))
}

fn repeat_text(vm: &mut Vm, text: &JsString, count: usize, extra: usize) -> JsResult<StringBuilder> {
    check_length(vm, text.len().saturating_mul(count).saturating_add(extra))?;
    let mut out = StringBuilder::new();
    if !text.is_empty() {
        (0..count).for_each(|_| out.push(text));
    }
    Ok(out)
}

fn repeat(vm: &mut Vm, call: &Call) -> JsResult {
    let text = this_text(vm, call, "repeat")?;
    let count = vm.to_integer(call.arg(vm, 0))?;
    if count < 0.0 || count.is_infinite() {
        let count = crate::numeric::number_to_string(count);
        return vm.throw_range(&format!("Invalid count value: {count}"));
    }
    let out = repeat_text(vm, &text, count as usize, 0)?;
    Ok(vm.new_js_string(out.finish()))
}

fn pad(vm: &mut Vm, call: &Call, at_start: bool) -> JsResult {
    let text = this_text(vm, call, "padStart")?;
    let length = vm.to_length(call.arg(vm, 0))?;
    if length <= text.len() as f64 {
        return Ok(vm.new_js_string(text));
    }
    let filler = call.arg(vm, 1);
    let filler = if filler.is_undefined() { JsString::from(" ") } else { vm.to_js_string(filler)? };
    if filler.is_empty() {
        return Ok(vm.new_js_string(text));
    }
    check_length(vm, length as usize)?;
    let missing = length as usize - text.len();
    let mut out = StringBuilder::new();
    if !at_start {
        out.push(&text);
    }
    for _ in 0..missing / filler.len() {
        out.push(&filler);
    }
    out.push(&filler.slice(0, missing % filler.len()));
    if at_start {
        out.push(&text);
    }
    Ok(vm.new_js_string(out.finish()))
}

/// Asks the pattern's own method first, if it is an object.
fn delegate(vm: &mut Vm, call: &Call, symbol: Atom, rest: &[Value]) -> JsResult<Option<Value>> {
    let pattern = call.arg(vm, 0);
    if !pattern.is_object() {
        return Ok(None);
    }
    let method = vm.get_method(pattern, symbol)?;
    if method.is_undefined() {
        return Ok(None);
    }
    let mut arguments = vec![call.this()];
    arguments.extend(rest);
    vm.call(method, pattern, &arguments).map(Some)
}

fn match_with(vm: &mut Vm, call: &Call, symbol: Atom, flags: &str, method: &str) -> JsResult {
    require_coercible(vm, call, method)?;
    if let Some(result) = delegate(vm, call, symbol, &[])? {
        return Ok(result);
    }
    let text = vm.to_string_id(call.this())?;
    let regexp = super::regexp::create(vm, call.arg(vm, 0), flags)?;
    vm.invoke(regexp, symbol, &[text.into()])
}

/// Throws if a regular expression that has to be global is not.
fn require_global(vm: &mut Vm, value: Value, method: &str) -> JsResult<()> {
    if is_regexp(vm, value)?
        && let Value::Object(regexp) = value
    {
        let flags = vm.get(regexp, vm.names.flags)?;
        if flags.is_nullish() {
            return vm.throw_type("The flags of the regular expression are undefined or null");
        }
        if vm.to_js_string(flags)?.index_of(&JsString::from("g"), 0).is_none() {
            return vm
                .throw_type(&format!("String.prototype.{method} called with a non-global RegExp argument"));
        }
    }
    Ok(())
}

fn match_all(vm: &mut Vm, call: &Call) -> JsResult {
    require_coercible(vm, call, "matchAll")?;
    require_global(vm, call.arg(vm, 0), "matchAll")?;
    let symbol = vm.names.sym_match_all;
    match_with(vm, call, symbol, "g", "matchAll")
}

fn replace(vm: &mut Vm, call: &Call, all: bool) -> JsResult {
    let method = if all { "replaceAll" } else { "replace" };
    require_coercible(vm, call, method)?;
    if all {
        require_global(vm, call.arg(vm, 0), method)?;
    }
    let symbol = vm.names.sym_replace;
    let mut replacement = call.arg(vm, 1);
    if let Some(result) = delegate(vm, call, symbol, &[replacement])? {
        return Ok(result);
    }
    let text = vm.to_js_string(call.this())?;
    let needle = vm.to_js_string(call.arg(vm, 0))?;
    let is_function = vm.is_callable(replacement);
    let mut template = JsString::empty();
    if !is_function {
        template = vm.to_js_string(replacement)?;
        replacement = Value::Undefined;
    }
    let mut out = StringBuilder::new();
    let mut end = 0;
    let mut next = text.index_of(&needle, 0);
    while let Some(position) = next {
        vm.tick()?;
        out.push_range(&text, end, position);
        end = position + needle.len();
        if is_function {
            let (matched, whole) = (vm.new_js_string(needle.clone()), vm.new_js_string(text.clone()));
            let result = vm.call(replacement, Value::Undefined, &[matched, Value::from(position), whole])?;
            out.push(&vm.to_js_string(result)?);
        } else {
            let found = Substitution { text: &text, position, end, captures: &[], groups: Value::Undefined };
            found.apply(vm, &template, &mut out)?;
        }
        check_length(vm, out.len())?;
        next = if all { text.index_of(&needle, position + needle.len().max(1)) } else { None };
    }
    out.push_range(&text, end, text.len());
    check_length(vm, out.len())?;
    Ok(vm.new_js_string(out.finish()))
}

/// What the `$` sequences of a replacement text refer to.
pub(super) struct Substitution<'a> {
    pub text: &'a JsString,
    pub position: usize,
    pub end: usize,
    pub captures: &'a [Option<JsString>],
    pub groups: Value,
}

impl Substitution<'_> {
    /// `GetSubstitution`
    pub(super) fn apply(&self, vm: &mut Vm, template: &JsString, out: &mut StringBuilder) -> JsResult<()> {
        let mut at = 0;
        let digit = |i: usize| template.at(i).and_then(|u| char::from_u32(u32::from(u))?.to_digit(10));
        while let Some(unit) = template.at(at) {
            let next = template.at(at + 1).and_then(|u| u8::try_from(u).ok());
            let (Ok(b'$'), Some(next)) = (u8::try_from(unit), next) else {
                out.push_unit(unit);
                at += 1;
                continue;
            };
            at += 2;
            match next {
                b'$' => out.push_str("$"),
                b'&' => out.push_range(self.text, self.position, self.end),
                b'`' => out.push_range(self.text, 0, self.position),
                b'\'' => out.push_range(self.text, self.end.min(self.text.len()), self.text.len()),
                b'0'..=b'9' => {
                    let count = self.captures.len();
                    let first = usize::from(next - b'0');
                    let two = digit(at).map(|d| first * 10 + d as usize);
                    let group = match two {
                        Some(two) if (1..=count).contains(&two) => {
                            at += 1;
                            two
                        }
                        _ => first,
                    };
                    if !(1..=count).contains(&group) {
                        out.push_str("$");
                        out.push_unit(u16::from(next));
                    } else if let Some(capture) = &self.captures[group - 1] {
                        out.push(capture);
                    }
                }
                b'<' => {
                    let end = template.index_of(&JsString::from(">"), at);
                    match (self.groups, end) {
                        (Value::Object(groups), Some(end)) => {
                            let name = vm.heap.intern(&template.slice(at, end));
                            let key = match vm.heap[name].text.as_index() {
                                Some(index) => PropertyKey::Index(index),
                                None => name.into(),
                            };
                            let value = vm.get(groups, key)?;
                            if !value.is_undefined() {
                                out.push(&vm.to_js_string(value)?);
                            }
                            at = end + 1;
                        }
                        _ => out.push_str("$<"),
                    }
                }
                _ => {
                    out.push_str("$");
                    at -= 1;
                }
            }
            // A short template can ask for more text than there is memory.
            check_length(vm, out.len())?;
        }
        check_length(vm, out.len())
    }
}

fn split(vm: &mut Vm, call: &Call) -> JsResult {
    require_coercible(vm, call, "split")?;
    let limit = call.arg(vm, 1);
    let symbol = vm.names.sym_split;
    if let Some(result) = delegate(vm, call, symbol, &[limit])? {
        return Ok(result);
    }
    let text = vm.to_js_string(call.this())?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_uint32(limit)? } as usize;
    let separator = call.arg(vm, 0);
    let needle = vm.to_js_string(separator)?;
    let mut parts = Vec::new();
    if limit == 0 {
        return Ok(vm.new_array(parts).into());
    }
    if separator.is_undefined() {
        parts.push(vm.new_js_string(text));
    } else if needle.is_empty() {
        for unit in text.units().take(limit) {
            vm.tick()?;
            parts.push(vm.heap.unit_string(unit).into());
        }
    } else {
        let mut start = 0;
        while let Some(position) = text.index_of(&needle, start) {
            vm.tick()?;
            parts.push(vm.new_js_string(text.slice(start, position)));
            if parts.len() >= limit {
                return Ok(vm.new_array(parts).into());
            }
            start = position + needle.len();
        }
        parts.push(vm.new_js_string(text.slice(start, text.len())));
    }
    Ok(vm.new_array(parts).into())
}
