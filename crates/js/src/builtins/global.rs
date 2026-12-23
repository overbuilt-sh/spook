use super::*;
use crate::numeric;
use crate::string::StringBuilder;

pub(super) fn set_up(vm: &mut Vm) {
    let global = vm.global();
    vm.define_global("globalThis", global.into());
    vm.constant(global, "undefined", Value::Undefined);
    vm.constant(global, "NaN", Value::Number(f64::NAN));
    vm.constant(global, "Infinity", Value::Number(f64::INFINITY));
    let eval = vm.method(global, "eval", 1, |vm, call| {
        let source = call.arg(vm, 0);
        vm.indirect_eval(source)
    });
    vm.intrinsics_mut().eval = eval;
    vm.methods(
        global,
        &[
            ("decodeURI", 1, |vm, call| decode(vm, call, ";/?:@&=+$,#")),
            ("decodeURIComponent", 1, |vm, call| decode(vm, call, "")),
            ("encodeURI", 1, |vm, call| encode(vm, call, ";/?:@&=+$,#-_.!~*'()")),
            ("encodeURIComponent", 1, |vm, call| encode(vm, call, "-_.!~*'()")),
            ("escape", 1, escape),
            ("isFinite", 1, |vm, call| Ok(vm.to_number(call.arg(vm, 0))?.is_finite().into())),
            ("isNaN", 1, |vm, call| Ok(vm.to_number(call.arg(vm, 0))?.is_nan().into())),
            ("unescape", 1, unescape),
        ],
    );
    let number = vm.intrinsics().number;
    for (name, length, function) in [("parseFloat", 1, parse_float as Native), ("parseInt", 2, parse_int)] {
        let function = vm.method(global, name, length, function);
        let key = vm.heap.intern(&JsString::from(name));
        vm.heap.put(number, key, function.into(), Flags::HIDDEN);
    }
}

fn parse_float(vm: &mut Vm, call: &Call) -> JsResult {
    let value = call.arg(vm, 0);
    if let Value::Number(n) = value
        && n.fract() == 0.0
        && n.abs() < 1e21
    {
        return Ok(Value::Number(n + 0.0));
    }
    let text = vm.to_js_string(value)?.to_string();
    let number = numeric::decimal_prefix(numeric::trim(&text)).map_or(f64::NAN, |(n, _)| n);
    Ok(Value::Number(number))
}

fn parse_int(vm: &mut Vm, call: &Call) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?.to_string();
    let radix = vm.to_int32(call.arg(vm, 1))?;
    let text = numeric::trim(&text);
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if radix != 0 && !(2..=36).contains(&radix) {
        return Ok(Value::Number(f64::NAN));
    }
    let hex = text.strip_prefix("0x").or(text.strip_prefix("0X")).filter(|_| radix == 0 || radix == 16);
    let (text, radix) = match hex {
        Some(rest) => (rest, 16),
        None => (text, if radix == 0 { 10 } else { radix as u32 }),
    };
    let end = text.find(|c: char| !c.is_digit(radix)).unwrap_or(text.len());
    let digits = &text[..end];
    let value = if digits.is_empty() {
        f64::NAN
    } else if radix == 10 {
        digits.parse().unwrap_or(f64::NAN)
    } else {
        numeric::parse_radix(digits, radix)
    };
    Ok(Value::Number(if negative { -value } else { value }))
}

fn encode(vm: &mut Vm, call: &Call, unescaped: &str) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let mut out = String::new();
    for point in text.code_points() {
        vm.tick()?;
        let Some(c) = char::from_u32(point) else { return vm.throw_uri() };
        if c.is_ascii_alphanumeric() || unescaped.contains(c) {
            out.push(c);
        } else {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    Ok(vm.new_string(&out))
}

fn hex_at(text: &JsString, at: usize, digits: usize) -> Option<u32> {
    (at..at + digits).try_fold(0, |value, i| {
        let digit = char::from_u32(u32::from(text.at(i)?))?.to_digit(16)?;
        Some(value * 16 + digit)
    })
}

fn decode(vm: &mut Vm, call: &Call, reserved: &str) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let mut out = StringBuilder::new();
    let mut at = 0;
    while let Some(unit) = text.at(at) {
        vm.tick()?;
        if unit != u16::from(b'%') {
            out.push_unit(unit);
            at += 1;
            continue;
        }
        let escaped = |at: usize| {
            (text.at(at) == Some(u16::from(b'%')))
                .then(|| hex_at(&text, at + 1, 2))
                .flatten()
                .map(|b| b as u8)
        };
        let start = at;
        let Some(first) = escaped(at) else { return vm.throw_uri() };
        let count = match first {
            0..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return vm.throw_uri(),
        };
        let bytes: Option<Vec<u8>> = (0..count).map(|i| escaped(start + i * 3)).collect();
        let Some(bytes) = bytes else { return vm.throw_uri() };
        let Some(c) = std::str::from_utf8(&bytes).ok().and_then(|s| s.chars().next()) else {
            return vm.throw_uri();
        };
        at += count * 3;
        if reserved.contains(c) {
            out.push_range(&text, start, at);
        } else {
            out.push_code_point(u32::from(c));
        }
    }
    Ok(vm.new_js_string(out.finish()))
}

fn escape(vm: &mut Vm, call: &Call) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let mut out = String::new();
    for unit in text.units() {
        match u8::try_from(unit) {
            Ok(b) if b.is_ascii_alphanumeric() || b"@*_+-./".contains(&b) => out.push(char::from(b)),
            Ok(b) => out.push_str(&format!("%{b:02X}")),
            Err(_) => out.push_str(&format!("%u{unit:04X}")),
        }
    }
    Ok(vm.new_string(&out))
}

fn unescape(vm: &mut Vm, call: &Call) -> JsResult {
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let mut out = StringBuilder::new();
    let mut at = 0;
    while let Some(unit) = text.at(at) {
        let mut found = (unit, 1);
        if unit == u16::from(b'%') {
            if text.at(at + 1) == Some(u16::from(b'u'))
                && let Some(value) = hex_at(&text, at + 2, 4)
            {
                found = (value as u16, 6);
            } else if let Some(value) = hex_at(&text, at + 1, 2) {
                found = (value as u16, 3);
            }
        }
        out.push_unit(found.0);
        at += found.1;
    }
    Ok(vm.new_js_string(out.finish()))
}
