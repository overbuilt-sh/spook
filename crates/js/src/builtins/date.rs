use super::object::hint;
use super::*;
use crate::vm::PreferredType;

const DAY: f64 = 86_400_000.0;
const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The parts of a time: year, month, day, hours, minutes, seconds, milliseconds.
type Parts = [f64; 7];

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let date = vm.constructor("Date", 7, construct, prototype);
    vm.methods(
        date,
        &[
            ("UTC", 7, |vm, call| {
                let parts = parts_from_arguments(vm, call)?;
                Ok(Value::Number(time_clip(make_time(parts))))
            }),
            ("now", 0, |vm, _| Ok(Value::Number(vm.hooks.now().floor()))),
            ("parse", 1, |vm, call| {
                let text = vm.to_js_string(call.arg(vm, 0))?.to_string();
                Ok(Value::Number(parse(vm, &text)))
            }),
        ],
    );

    macro_rules! getters {
        ($($local:literal $utc:literal $part:expr;)*) => {
            &[$(
                ($local, 0, |vm, call| get_part(vm, call, false, $part)),
                ($utc, 0, |vm, call| get_part(vm, call, true, $part)),
            )*]
        };
    }
    vm.methods(
        prototype,
        getters! {
            "getDate" "getUTCDate" |t| split(t)[2];
            "getDay" "getUTCDay" week_day;
            "getFullYear" "getUTCFullYear" |t| split(t)[0];
            "getHours" "getUTCHours" |t| split(t)[3];
            "getMilliseconds" "getUTCMilliseconds" |t| split(t)[6];
            "getMinutes" "getUTCMinutes" |t| split(t)[4];
            "getMonth" "getUTCMonth" |t| split(t)[1];
            "getSeconds" "getUTCSeconds" |t| split(t)[5];
        },
    );
    macro_rules! setters {
        ($($local:literal $utc:literal $first:literal $count:literal;)*) => {
            &[$(
                ($local, $count, |vm, call| set_parts(vm, call, false, $first, $count)),
                ($utc, $count, |vm, call| set_parts(vm, call, true, $first, $count)),
            )*]
        };
    }
    // The first part each one sets, and how many it can set.
    vm.methods(
        prototype,
        setters! {
            "setDate" "setUTCDate" 2 1;
            "setFullYear" "setUTCFullYear" 0 3;
            "setHours" "setUTCHours" 3 4;
            "setMilliseconds" "setUTCMilliseconds" 6 1;
            "setMinutes" "setUTCMinutes" 4 3;
            "setMonth" "setUTCMonth" 1 2;
            "setSeconds" "setUTCSeconds" 5 2;
        },
    );
    vm.methods(
        prototype,
        &[
            ("getTime", 0, |vm, call| this_time(vm, call).map(Value::Number)),
            ("getTimezoneOffset", 0, |vm, call| {
                let time = this_time(vm, call)?;
                if time.is_nan() {
                    return Ok(Value::Number(f64::NAN));
                }
                Ok(Value::Number((time - to_local(vm, time)) / 60_000.0))
            }),
            ("getYear", 0, |vm, call| get_part(vm, call, false, |t| split(t)[0] - 1900.0)),
            ("setTime", 1, |vm, call| {
                this_time(vm, call)?;
                let time = vm.to_number(call.arg(vm, 0))?;
                Ok(set_time(vm, call, time_clip(time)))
            }),
            ("setYear", 1, |vm, call| {
                let time = this_time(vm, call)?;
                let year = vm.to_number(call.arg(vm, 0))?;
                if year.is_nan() {
                    return Ok(set_time(vm, call, f64::NAN));
                }
                let mut parts = split(if time.is_nan() { 0.0 } else { to_local(vm, time) });
                parts[0] = full_year(year);
                let time = to_utc(vm, make_time(parts));
                Ok(set_time(vm, call, time_clip(time)))
            }),
            ("toDateString", 0, |vm, call| format(vm, call, |_, _, t| date_text(t))),
            ("toISOString", 0, |vm, call| {
                let time = this_time(vm, call)?;
                if time.is_nan() {
                    return vm.throw_range("Invalid time value");
                }
                Ok(vm.new_string(&iso_text(time)))
            }),
            ("toJSON", 1, |vm, call| {
                let object = vm.to_object(call.this())?;
                if let Value::Number(n) = vm.to_primitive(object.into(), PreferredType::Number)?
                    && !n.is_finite()
                {
                    return Ok(Value::Null);
                }
                let name = vm.heap.intern(&JsString::from("toISOString"));
                vm.invoke(object.into(), name, &[])
            }),
            ("toLocaleDateString", 0, |vm, call| locale_text(vm, call, intl::Purpose::Date)),
            ("toLocaleString", 0, |vm, call| locale_text(vm, call, intl::Purpose::Both)),
            ("toLocaleTimeString", 0, |vm, call| locale_text(vm, call, intl::Purpose::Time)),
            ("toTemporalInstant", 0, |vm, call| {
                let time = this_time(vm, call)?;
                temporal::instant_from_time(vm, time)
            }),
            ("toString", 0, |vm, call| {
                format(vm, call, |vm, utc, t| format!("{} {}", date_text(t), time_text(vm, utc, t)))
            }),
            ("toTimeString", 0, |vm, call| format(vm, call, time_text)),
            ("valueOf", 0, |vm, call| this_time(vm, call).map(Value::Number)),
        ],
    );
    let to_utc_string = vm.method(prototype, "toUTCString", 0, |vm, call| {
        let time = this_time(vm, call)?;
        if time.is_nan() {
            return Ok(vm.new_string("Invalid Date"));
        }
        let [year, month, day, hours, minutes, seconds, _] = split(time);
        let (week_day, month) = (DAYS[week_day(time) as usize], MONTHS[month as usize]);
        let year = year_text(year);
        Ok(vm.new_string(&format!(
            "{week_day}, {day:02} {month} {year} {hours:02}:{minutes:02}:{seconds:02} GMT"
        )))
    });
    let name = vm.heap.intern(&JsString::from("toGMTString"));
    vm.heap.put(prototype, name, to_utc_string.into(), Flags::HIDDEN);
    let symbol = vm.names.sym_to_primitive;
    let to_primitive = vm.method(prototype, symbol, 1, |vm, call| {
        let Value::Object(object) = call.this() else {
            return vm.wrong_receiver("Date.prototype[Symbol.toPrimitive]", call.this());
        };
        let preferred = hint(vm, call.arg(vm, 0))?;
        let preferred = if preferred == PreferredType::Default { PreferredType::String } else { preferred };
        vm.ordinary_to_primitive(object, preferred)
    });
    vm.heap.put(prototype, symbol, to_primitive.into(), Flags::CONFIGURABLE);
    let intrinsics = vm.intrinsics_mut();
    intrinsics.date = date;
    intrinsics.date_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    if !call.is_construct() {
        let now = vm.hooks.now().floor();
        let local = to_local(vm, now);
        let text = format!("{} {}", date_text(local), time_text(vm, now, local));
        return Ok(vm.new_string(&text));
    }
    let time = match call.len() {
        0 => vm.hooks.now().floor(),
        1 => {
            let value = call.arg(vm, 0);
            let time = match value {
                Value::Object(id) if let Kind::Date(time) = vm.heap[id].kind => time,
                _ => match vm.to_primitive(value, PreferredType::Default)? {
                    Value::String(text) => {
                        let text = vm.heap.string(text).to_string();
                        parse(vm, &text)
                    }
                    value => vm.to_number(value)?,
                },
            };
            time_clip(time)
        }
        _ => {
            let parts = parts_from_arguments(vm, call)?;
            time_clip(to_utc(vm, make_time(parts)))
        }
    };
    Ok(vm.create_from(call.new_target(), |i| i.date_prototype, Kind::Date(time))?.into())
}

/// Years 0 to 99 mean the twentieth century.
fn full_year(year: f64) -> f64 {
    let whole = year.trunc();
    if (0.0..=99.0).contains(&whole) { 1900.0 + whole } else { year }
}

fn parts_from_arguments(vm: &mut Vm, call: &Call) -> JsResult<Parts> {
    let mut parts = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (index, part) in parts.iter_mut().enumerate().take(call.len().max(1)) {
        *part = vm.to_number(call.arg(vm, index))?;
    }
    parts[0] = full_year(parts[0]);
    Ok(parts)
}

fn this_time(vm: &mut Vm, call: &Call) -> JsResult<f64> {
    if let Value::Object(id) = call.this()
        && let Kind::Date(time) = vm.heap[id].kind
    {
        return Ok(time);
    }
    vm.throw_type("this is not a Date object.")
}

fn set_time(vm: &mut Vm, call: &Call, time: f64) -> Value {
    if let Value::Object(id) = call.this()
        && let Kind::Date(slot) = &mut vm.heap[id].kind
    {
        *slot = time;
    }
    Value::Number(time)
}

fn get_part(vm: &mut Vm, call: &Call, utc: bool, part: fn(f64) -> f64) -> JsResult {
    let time = this_time(vm, call)?;
    if time.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let time = if utc { time } else { to_local(vm, time) };
    Ok(Value::Number(part(time)))
}

fn set_parts(vm: &mut Vm, call: &Call, utc: bool, first: usize, count: usize) -> JsResult {
    let time = this_time(vm, call)?;
    let mut given = Vec::new();
    for index in 0..call.len().clamp(1, count) {
        given.push(vm.to_number(call.arg(vm, index))?);
    }
    let sets_year = first == 0;
    if time.is_nan() && !sets_year {
        return Ok(Value::Number(f64::NAN));
    }
    let base = match (time.is_nan(), utc) {
        (true, _) => 0.0,
        (false, true) => time,
        (false, false) => to_local(vm, time),
    };
    let mut parts = split(base);
    parts[first..first + given.len()].copy_from_slice(&given);
    let time = make_time(parts);
    let time = if utc { time } else { to_utc(vm, time) };
    Ok(set_time(vm, call, time_clip(time)))
}

// Calendar.

pub(super) fn time_clip(time: f64) -> f64 {
    if time.abs() <= 8.64e15 { time.trunc() + 0.0 } else { f64::NAN }
}

/// Days from 1970 to the first of a month, for months counted from March of year 0.
fn days_before(year: f64, month: f64) -> f64 {
    let year = if month < 2.0 { year - 1.0 } else { year };
    let era = (year / 400.0).floor();
    let year_of_era = year - era * 400.0;
    let shifted = (month + 10.0) % 12.0;
    let day_of_year = ((153.0 * shifted + 2.0) / 5.0).floor();
    let day_of_era =
        year_of_era * 365.0 + (year_of_era / 4.0).floor() - (year_of_era / 100.0).floor() + day_of_year;
    era * 146_097.0 + day_of_era - 719_468.0
}

/// `MakeDate(MakeDay(…), MakeTime(…))`
fn make_time(parts: Parts) -> f64 {
    if parts.iter().any(|p| !p.is_finite()) {
        return f64::NAN;
    }
    let [year, month, day, hours, minutes, seconds, milliseconds] = parts.map(f64::trunc);
    let year = year + (month / 12.0).floor();
    if year.abs() > 400_000.0 {
        return f64::NAN;
    }
    let days = days_before(year, month.rem_euclid(12.0)) + day - 1.0;
    let time = hours * 3_600_000.0 + minutes * 60_000.0 + seconds * 1000.0 + milliseconds;
    days * DAY + time
}

fn split(time: f64) -> Parts {
    let days = (time / DAY).floor();
    let rest = time - days * DAY;
    let shifted = days + 719_468.0;
    let era = (shifted / 146_097.0).floor();
    let day_of_era = shifted - era * 146_097.0;
    let year_of_era = ((day_of_era - (day_of_era / 1460.0).floor() + (day_of_era / 36_524.0).floor()
        - (day_of_era / 146_096.0).floor())
        / 365.0)
        .floor();
    let day_of_year =
        day_of_era - (365.0 * year_of_era + (year_of_era / 4.0).floor() - (year_of_era / 100.0).floor());
    let shifted_month = ((5.0 * day_of_year + 2.0) / 153.0).floor();
    let day = day_of_year - ((153.0 * shifted_month + 2.0) / 5.0).floor() + 1.0;
    let month = (shifted_month + 2.0) % 12.0;
    let year = year_of_era + era * 400.0 + if month < 2.0 { 1.0 } else { 0.0 };
    [
        year,
        month,
        day,
        (rest / 3_600_000.0).floor(),
        (rest / 60_000.0).floor() % 60.0,
        (rest / 1000.0).floor() % 60.0,
        rest % 1000.0,
    ]
}

fn week_day(time: f64) -> f64 {
    ((time / DAY).floor() + 4.0).rem_euclid(7.0)
}

/// How far local time is ahead of UTC, in milliseconds.
fn local_offset(vm: &mut Vm, time: f64) -> f64 {
    f64::from(intl::local_zone(vm).offset(time).seconds) * 1000.0
}

fn to_local(vm: &mut Vm, time: f64) -> f64 {
    time + local_offset(vm, time)
}

fn to_utc(vm: &mut Vm, local: f64) -> f64 {
    if !local.is_finite() {
        return f64::NAN;
    }
    // The offset just before decides about times that a clock change skips or repeats.
    let before = local_offset(vm, local - DAY);
    let guess = local - before;
    if local_offset(vm, guess) == before {
        return guess;
    }
    let after = local_offset(vm, local + DAY);
    let other = local - after;
    if local_offset(vm, other) == after { other } else { guess }
}

// Text.

fn format(vm: &mut Vm, call: &Call, text: fn(&mut Vm, f64, f64) -> String) -> JsResult {
    let time = this_time(vm, call)?;
    if time.is_nan() {
        return Ok(vm.new_string("Invalid Date"));
    }
    let local = to_local(vm, time);
    let text = text(vm, time, local);
    Ok(vm.new_string(&text))
}

fn year_text(year: f64) -> String {
    if year < 0.0 { format!("-{:04}", -year) } else { format!("{year:04}") }
}

fn date_text(local: f64) -> String {
    let [year, month, day, ..] = split(local);
    format!("{} {} {day:02} {}", DAYS[week_day(local) as usize], MONTHS[month as usize], year_text(year))
}

fn time_text(vm: &mut Vm, utc: f64, local: f64) -> String {
    let [.., hours, minutes, seconds, _] = split(local);
    let offset = (local - utc) / 60_000.0;
    let zone = intl::local_zone(vm);
    let zone = intl::zone_name(vm, &zone, utc);
    let sign = if offset < 0.0 { '-' } else { '+' };
    let (zone_hours, zone_minutes) = ((offset.abs() / 60.0).floor(), (offset.abs() % 60.0).floor());
    format!("{hours:02}:{minutes:02}:{seconds:02} GMT{sign}{zone_hours:02}{zone_minutes:02} ({zone})")
}

fn iso_text(time: f64) -> String {
    let [year, month, day, hours, minutes, seconds, milliseconds] = split(time);
    let year = match year {
        0.0..=9999.0 => format!("{year:04}"),
        _ => format!("{}{:06}", if year < 0.0 { '-' } else { '+' }, year.abs()),
    };
    let month = month + 1.0;
    format!("{year}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{milliseconds:03}Z")
}

fn locale_text(vm: &mut Vm, call: &Call, purpose: intl::Purpose) -> JsResult {
    let time = this_time(vm, call)?;
    if time.is_nan() {
        return Ok(vm.new_string("Invalid Date"));
    }
    intl::date_to_locale_string(vm, call, time, purpose)
}

fn parse(vm: &mut Vm, text: &str) -> f64 {
    let text = text.trim();
    let parsed = parse_iso(text).or_else(|| parse_loose(text));
    match parsed {
        Some((parts, Some(offset))) => time_clip(make_time(parts) - offset * 60_000.0),
        Some((parts, None)) => time_clip(to_utc(vm, make_time(parts))),
        None => f64::NAN,
    }
}

impl Vm {
    /// Reads a date as `Date.parse()` does, in milliseconds since 1970.
    pub fn parse_date(&mut self, text: &str) -> Option<f64> {
        Some(parse(self, text)).filter(|time| time.is_finite())
    }

    /// The year, month (from 0), day, hours, minutes, seconds and milliseconds
    /// where the host is, of a time or of now.
    pub fn local_date(&mut self, time: Option<f64>) -> [f64; 7] {
        let time = time.unwrap_or_else(|| self.hooks.now().floor());
        split(to_local(self, time))
    }
}

struct Digits<'a>(&'a str);

impl Digits<'_> {
    fn eat(&mut self, c: char) -> bool {
        match self.0.strip_prefix(c) {
            Some(rest) => {
                self.0 = rest;
                true
            }
            None => false,
        }
    }

    /// Exactly `count` digits.
    fn number(&mut self, count: usize) -> Option<f64> {
        let digits = self.0.get(..count).filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?;
        self.0 = &self.0[count..];
        digits.parse().ok()
    }
}

/// The year a script means by a number, which may have only two digits.
fn written_year(year: f64) -> f64 {
    match year {
        0.0..50.0 => year + 2000.0,
        50.0..100.0 => year + 1900.0,
        _ => year,
    }
}

/// The format of the specification. The offset is in minutes, or `None` for local time.
fn parse_iso(text: &str) -> Option<(Parts, Option<f64>)> {
    let mut input = Digits(text);
    let mut parts = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    let negative = text.starts_with('-');
    parts[0] = if input.eat('+') || input.eat('-') {
        let year = input.number(6)?;
        if negative && year == 0.0 {
            return None;
        }
        if negative { -year } else { year }
    } else {
        input.number(4)?
    };
    if input.eat('-') {
        parts[1] = input.number(2).filter(|m| (1.0..=12.0).contains(m))? - 1.0;
        if input.eat('-') {
            let next =
                days_before(parts[0] + if parts[1] == 11.0 { 1.0 } else { 0.0 }, (parts[1] + 1.0) % 12.0);
            let days = next - days_before(parts[0], parts[1]);
            parts[2] = input.number(2).filter(|d| (1.0..=days).contains(d))?;
        }
    }
    if input.0.is_empty() {
        return Some((parts, Some(0.0)));
    }
    if !input.eat('T') && !input.eat('t') && !input.eat(' ') {
        return None;
    }
    parts[3] = input.number(2).filter(|h| *h <= 24.0)?;
    if !input.eat(':') {
        return None;
    }
    parts[4] = input.number(2).filter(|m| *m < 60.0)?;
    if input.eat(':') {
        parts[5] = input.number(2).filter(|s| *s < 60.0)?;
        if input.eat('.') || input.eat(',') {
            let count = input.0.bytes().take_while(u8::is_ascii_digit).count();
            if count == 0 {
                return None;
            }
            let digits: f64 = format!("0.{}", &input.0[..count]).parse().ok()?;
            parts[6] = (digits * 1000.0 + 1e-9).floor();
            input.0 = &input.0[count..];
        }
    }
    if parts[3] == 24.0 && parts[4..].iter().any(|p| *p != 0.0) {
        return None;
    }
    if input.0.is_empty() {
        return Some((parts, None));
    }
    let mut offset = 0.0;
    if !input.eat('Z') && !input.eat('z') {
        let negative = input.0.starts_with('-');
        if !input.eat('+') && !input.eat('-') {
            return None;
        }
        let hours = input.number(2).filter(|h| *h < 24.0)?;
        input.eat(':');
        offset = hours * 60.0 + input.number(2).filter(|m| *m < 60.0)?;
        offset = if negative { -offset } else { offset };
    }
    input.0.is_empty().then_some((parts, Some(offset)))
}

/// What `toString` and `toUTCString` give, and the usual ways to write a date
/// in English.
fn parse_loose(text: &str) -> Option<(Parts, Option<f64>)> {
    if text.starts_with("-000000") {
        return None;
    }
    let mut numbers: Vec<f64> = Vec::new();
    let mut month = None;
    let mut time = [0.0, 0.0, 0.0, 0.0];
    let mut has_time = false;
    let mut offset = None;
    let mut year_first = false;
    let mut half = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '(' {
            let mut depth = 0;
            let end = rest.find(|c| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            })?;
            rest = &rest[end + 1..];
        } else if c.is_ascii_digit() {
            let count = rest.bytes().take_while(u8::is_ascii_digit).count();
            let number: f64 = rest[..count].parse().ok()?;
            rest = &rest[count..];
            if rest.starts_with(':') && !has_time {
                has_time = true;
                time[0] = number;
                for slot in &mut time[1..3] {
                    let Some(after) = rest.strip_prefix(':') else { break };
                    let count = after.bytes().take_while(u8::is_ascii_digit).count();
                    *slot = after[..count].parse().ok()?;
                    rest = &after[count..];
                }
                if let Some(after) = rest.strip_prefix('.') {
                    let count = after.bytes().take_while(u8::is_ascii_digit).count();
                    let fraction: f64 = format!("0.{}", &after[..count]).parse().ok()?;
                    time[3] = (fraction * 1000.0 + 1e-9).floor();
                    rest = &after[count..];
                }
            } else {
                year_first |= numbers.is_empty() && count > 2;
                numbers.push(number);
            }
        } else if c.is_ascii_alphabetic() {
            let count = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
            let word = rest[..count].to_ascii_lowercase();
            rest = rest[count..].trim_start_matches('.');
            let is_name = |names: &[&str]| {
                names.iter().position(|n| word.len() >= 3 && word.starts_with(&n.to_ascii_lowercase()))
            };
            match word.as_str() {
                "am" | "pm" => half = Some(word == "pm"),
                "z" | "gmt" | "utc" | "ut" => offset = Some(0.0),
                "est" => offset = Some(-300.0),
                "edt" | "cst" => offset = Some(if word == "edt" { -240.0 } else { -360.0 }),
                "cdt" | "mst" => offset = Some(if word == "cdt" { -300.0 } else { -420.0 }),
                "mdt" | "pst" => offset = Some(if word == "mdt" { -360.0 } else { -480.0 }),
                "pdt" => offset = Some(-420.0),
                "t" if !numbers.is_empty() && !year_first => {}
                _ if let Some(found) = is_name(&MONTHS) => month = Some(found as f64),
                _ if is_name(&DAYS).is_some() => {}
                _ => return None,
            }
        } else if (c == '+' || c == '-') && (has_time || offset.is_some()) {
            let digits: String = rest[1..].chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
            rest = &rest[1 + digits.len()..];
            let plain = digits.replace(':', "");
            let value: f64 = plain.parse().ok()?;
            let minutes =
                if plain.len() <= 2 { value * 60.0 } else { (value / 100.0).floor() * 60.0 + value % 100.0 };
            offset = Some(if c == '-' { -minutes } else { minutes });
        } else if c == '-' && numbers.is_empty() && month.is_some()
            || c == '-' && numbers.len() == 1 && month.is_some() && rest[1..].starts_with("00")
        {
            // A negative year, as `toString` writes it.
            let count = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
            numbers.push(-rest[1..=count].parse::<f64>().ok()?);
            rest = &rest[1 + count..];
        } else if c.is_whitespace()
            || ",-/.".contains(c)
            // A year of six digits has a sign.
            || (c == '+' && numbers.is_empty() && month.is_none())
        {
            rest = &rest[c.len_utf8()..];
        } else {
            return None;
        }
    }
    if let Some(afternoon) = half {
        if !(1.0..=12.0).contains(&time[0]) {
            return None;
        }
        time[0] = time[0] % 12.0 + if afternoon { 12.0 } else { 0.0 };
    }
    let (year, month, day) = match (month, numbers.as_slice()) {
        (Some(_), [first, second]) if *first > 31.0 && *second > 31.0 => return None,
        (Some(month), [year, day]) if year_first || *year > 31.0 || *year < 1.0 => {
            (written_year(*year), month, *day)
        }
        (Some(month), [day, year]) => (written_year(*year), month, *day),
        (Some(month), [day]) if *day > 31.0 => (*day, month, 1.0),
        (Some(month), [day]) => (2001.0, month, *day),
        (None, [year, month, day]) if year_first => (*year, month - 1.0, *day),
        (None, [year, month, day]) if *year > 31.0 => (written_year(*year), month - 1.0, *day),
        (None, [month, day, year]) => (written_year(*year), month - 1.0, *day),
        _ => return None,
    };
    let in_range = (0.0..12.0).contains(&month)
        && (1.0..=31.0).contains(&day)
        && time[0] <= 24.0
        && time[1] < 60.0
        && time[2] < 60.0;
    in_range.then_some(([year, month, day, time[0], time[1], time[2], time[3]], offset))
}
