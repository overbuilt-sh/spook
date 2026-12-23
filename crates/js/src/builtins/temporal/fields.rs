//! Reads dates and times from the properties of ordinary objects.

use super::*;
use crate::intl::zone::Zone;
use crate::temporal::calendar::{self, MonthCode};
use crate::temporal::zone::GivenOffset;
use crate::vm::PreferredType;

/// Which properties to read.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub year: bool,
    pub month: bool,
    pub day: bool,
    pub time: bool,
    pub offset: bool,
    pub zone: bool,
}

pub const DATE: Wanted =
    Wanted { year: true, month: true, day: true, time: false, offset: false, zone: false };
pub const DATE_TIME: Wanted = Wanted { time: true, ..DATE };
pub const ZONED_PARTIAL: Wanted = Wanted { offset: true, ..DATE_TIME };
pub const ZONED: Wanted = Wanted { zone: true, ..ZONED_PARTIAL };
pub const YEAR_MONTH: Wanted = Wanted { day: false, ..DATE };
pub const YEAR: Wanted = Wanted { month: false, ..YEAR_MONTH };
pub const DAY: Wanted = Wanted { year: false, month: false, ..DATE };

/// Which properties there must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Nothing,
    AtLeastOne,
    Zone,
}

/// What was read.
#[derive(Default)]
pub struct Input {
    pub date: calendar::Fields,
    /// From hours to nanoseconds.
    pub time: [Option<f64>; 6],
    /// Nanoseconds ahead of UTC.
    pub offset: Option<i64>,
    pub zone: Option<Zone>,
}

impl Input {
    /// The time of day, with zeros for what is missing.
    pub fn time(&self, overflow: Overflow) -> Out<Time> {
        Time::regulate(self.time.map(|part| part.unwrap_or(0.0)), overflow)
    }

    pub fn given_offset(&self) -> GivenOffset {
        let given = |offset| GivenOffset::Nanoseconds { offset, is_rounded: false };
        self.offset.map_or(GivenOffset::None, given)
    }

    /// What this and a time say together, where this says more.
    pub fn time_over(&self, time: Time, overflow: Overflow) -> Out<Time> {
        let mut parts = time.parts().map(|part| part as f64);
        for (part, new) in parts.iter_mut().zip(self.time) {
            *part = new.unwrap_or(*part);
        }
        Time::regulate(parts, overflow)
    }
}

/// The properties of times in the order in which they are read, with their place in `Input`.
const TIME: [(&str, usize); 6] =
    [("hour", 0), ("microsecond", 4), ("millisecond", 3), ("minute", 1), ("nanosecond", 5), ("second", 2)];

/// `PrepareCalendarFields`. Properties are read in alphabetical order.
pub fn prepare(
    vm: &mut Vm,
    object: ObjectId,
    calendar: Calendar,
    wanted: Wanted,
    need: Need,
) -> JsResult<Input> {
    let mut input = Input::default();
    let mut has_any = false;
    let mut get = |vm: &mut Vm, is_wanted: bool, name: &str| -> JsResult<Option<Value>> {
        if !is_wanted {
            return Ok(None);
        }
        let key = vm.heap.intern(&JsString::from(name));
        let value = vm.get(object, key)?;
        has_any |= !value.is_undefined();
        Ok((!value.is_undefined()).then_some(value))
    };
    let has_eras = wanted.year && calendar.has_eras();
    if let Some(value) = get(vm, wanted.day, "day")? {
        input.date.day = Some(to_positive(vm, value)?);
    }
    if let Some(value) = get(vm, has_eras, "era")? {
        input.date.era = Some(vm.to_js_string(value)?.to_string());
    }
    if let Some(value) = get(vm, has_eras, "eraYear")? {
        input.date.era_year = Some(to_whole(vm, value)?);
    }
    for (name, index) in &TIME[..4] {
        if let Some(value) = get(vm, wanted.time, name)? {
            input.time[*index] = Some(to_whole(vm, value)?);
        }
    }
    if let Some(value) = get(vm, wanted.month, "month")? {
        input.date.month = Some(to_positive(vm, value)?);
    }
    if let Some(value) = get(vm, wanted.month, "monthCode")? {
        let text = primitive_text(vm, value)?;
        match MonthCode::parse(&text) {
            Some(code) => input.date.month_code = Some(code),
            None => return vm.throw_range(&format!("Invalid month code : {text}")),
        }
    }
    if let Some(value) = get(vm, wanted.time, "nanosecond")? {
        input.time[5] = Some(to_whole(vm, value)?);
    }
    if let Some(value) = get(vm, wanted.offset, "offset")? {
        let text = primitive_text(vm, value)?;
        input.offset = Some(parse::offset(&text).or_throw(vm)?.nanoseconds);
    }
    if let Some(value) = get(vm, wanted.time, "second")? {
        input.time[2] = Some(to_whole(vm, value)?);
    }
    if let Some(value) = get(vm, wanted.zone, "timeZone")? {
        input.zone = Some(to_zone(vm, value)?);
    } else if need == Need::Zone {
        return vm.throw_type("The time zone is missing");
    }
    if let Some(value) = get(vm, wanted.year, "year")? {
        input.date.year = Some(to_whole(vm, value)?);
    }
    if need == Need::AtLeastOne && !has_any {
        return vm.throw_type("The object has none of the properties that can be used here");
    }
    Ok(input)
}

/// `ToTemporalTimeRecord`
pub fn prepare_time(vm: &mut Vm, object: ObjectId) -> JsResult<Input> {
    let mut input = Input::default();
    for (name, index) in TIME {
        let key = vm.heap.intern(&JsString::from(name));
        let value = vm.get(object, key)?;
        if !value.is_undefined() {
            input.time[index] = Some(to_whole(vm, value)?);
        }
    }
    if input.time.iter().all(Option::is_none) {
        return vm.throw_type("The object has none of the properties of a time");
    }
    Ok(input)
}

/// `ToPositiveIntegerWithTruncation`
fn to_positive(vm: &mut Vm, value: Value) -> JsResult<f64> {
    let number = to_whole(vm, value)?;
    if number < 1.0 { vm.throw_range("Months and days start with 1") } else { Ok(number) }
}

fn primitive_text(vm: &mut Vm, value: Value) -> JsResult<String> {
    let value = vm.to_primitive(value, PreferredType::String)?;
    text_in(vm, value)
}

/// `IsPartialTemporalObject`, or an exception. Returns the object.
pub fn partial(vm: &mut Vm, value: Value) -> JsResult<ObjectId> {
    let Value::Object(object) = value else { return vm.throw_type("Expected an object with new values") };
    if !matches!(slots(vm, value), None | Some(Object::Instant(_) | Object::Duration(_))) {
        return vm.throw_type("The new values must be in an ordinary object");
    }
    for name in ["calendar", "timeZone"] {
        let key = vm.heap.intern(&JsString::from(name));
        if !vm.get(object, key)?.is_undefined() {
            return vm.throw_type(&format!("The {name} cannot be changed like this"));
        }
    }
    Ok(object)
}

/// The calendar in the slots of an object, if there is one.
fn calendar_slot(vm: &Vm, value: Value) -> Option<Calendar> {
    match slots(vm, value)? {
        Object::PlainDate(_, calendar)
        | Object::PlainDateTime(_, calendar)
        | Object::PlainYearMonth(_, calendar)
        | Object::PlainMonthDay(_, calendar)
        | Object::ZonedDateTime(ZonedDateTime { calendar, .. }) => Some(*calendar),
        Object::Instant(_) | Object::PlainTime(_) | Object::Duration(_) => None,
    }
}

/// `ToTemporalCalendarIdentifier`
pub fn to_calendar(vm: &mut Vm, value: Value) -> JsResult<Calendar> {
    if let Some(calendar) = calendar_slot(vm, value) {
        return Ok(calendar);
    }
    let text = text_in(vm, value)?;
    parse::calendar(&text).or_throw(vm)
}

/// `GetTemporalCalendarIdentifierWithISODefault`
pub fn calendar_of(vm: &mut Vm, object: ObjectId) -> JsResult<Calendar> {
    if let Some(calendar) = calendar_slot(vm, object.into()) {
        return Ok(calendar);
    }
    let key = vm.heap.intern(&JsString::from("calendar"));
    let value = vm.get(object, key)?;
    if value.is_undefined() { Ok(Calendar::Iso) } else { to_calendar(vm, value) }
}

/// `ToTemporalTimeZoneIdentifier`
pub fn to_zone(vm: &mut Vm, value: Value) -> JsResult<Zone> {
    if let Some(Object::ZonedDateTime(zoned)) = slots(vm, value) {
        return Ok(zoned.zone.clone());
    }
    let text = text_in(vm, value)?;
    parse::time_zone(&text).or_throw(vm)
}
