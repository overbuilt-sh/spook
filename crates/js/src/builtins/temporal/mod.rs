//! `Temporal`: the objects and how they read what scripts give them. The
//! arithmetic is in `crate::temporal`.

mod date;
mod date_time;
mod duration;
mod fields;
mod instant;
mod month_day;
mod now;
mod options;
mod time;
mod year_month;
mod zoned;

use std::cmp::Ordering;

use super::intl::options::Options;
use super::*;
use crate::temporal::calendar::{Calendar, Fields};
use crate::temporal::duration::{Duration, InternalDuration};
use crate::temporal::iso::{IsoDate, IsoDateTime, Time, check_instant};
use crate::temporal::{Fault, Object, Out, Overflow, ShowCalendar, Unit, ZonedDateTime, parse, text};
use crate::vm::Intrinsics;

/// The `Temporal` of a realm. It is made when something first needs it.
pub(crate) fn temporal_of(vm: &mut Vm, realm: u32) -> ObjectId {
    if vm.realms[realm as usize].intrinsics.temporal == ObjectId::DANGLING {
        let outer = std::mem::replace(&mut vm.realm, realm);
        set_up(vm);
        vm.realm = outer;
    }
    vm.realms[realm as usize].intrinsics.temporal
}

fn set_up(vm: &mut Vm) {
    let temporal = vm.new_prototype();
    vm.intrinsics_mut().temporal = temporal;
    vm.tag(temporal, "Temporal");
    instant::set_up(vm, temporal);
    zoned::set_up(vm, temporal);
    date::set_up(vm, temporal);
    time::set_up(vm, temporal);
    date_time::set_up(vm, temporal);
    year_month::set_up(vm, temporal);
    month_day::set_up(vm, temporal);
    duration::set_up(vm, temporal);
    now::set_up(vm, temporal);
}

/// Makes a constructor on `Temporal`. Returns it and its prototype.
fn interface(
    vm: &mut Vm,
    temporal: ObjectId,
    name: &'static str,
    length: u32,
    construct: Native,
) -> (ObjectId, ObjectId) {
    let prototype = vm.new_prototype();
    let constructor = vm.hidden_constructor(name, length, construct, prototype);
    let key = vm.heap.intern(&JsString::from(name));
    vm.heap.put(temporal, key, constructor.into(), Flags::HIDDEN);
    vm.tag(prototype, &format!("Temporal.{name}"));
    vm.method(prototype, "valueOf", 0, |vm, _| {
        vm.throw_type("Objects of Temporal have no order of their own. Use compare or equals instead")
    });
    (constructor, prototype)
}

fn prototype_of(object: &Object) -> fn(&Intrinsics) -> ObjectId {
    match object {
        Object::Instant(_) => |i| i.temporal_instant_prototype,
        Object::ZonedDateTime(_) => |i| i.temporal_zoned_date_time_prototype,
        Object::PlainDate(..) => |i| i.temporal_plain_date_prototype,
        Object::PlainTime(_) => |i| i.temporal_plain_time_prototype,
        Object::PlainDateTime(..) => |i| i.temporal_plain_date_time_prototype,
        Object::PlainYearMonth(..) => |i| i.temporal_plain_year_month_prototype,
        Object::PlainMonthDay(..) => |i| i.temporal_plain_month_day_prototype,
        Object::Duration(_) => |i| i.temporal_duration_prototype,
    }
}

/// A new object of the realm that runs.
fn create(vm: &mut Vm, object: Object) -> Value {
    let prototype = prototype_of(&object)(vm.intrinsics());
    vm.heap.new_object(Some(prototype), Kind::Temporal(Box::new(object))).into()
}

/// What a constructor returns.
fn construct(vm: &mut Vm, call: &Call, object: Object) -> JsResult {
    let prototype = prototype_of(&object);
    if let Value::Object(target) = call.new_target() {
        // The default prototype may come from a realm that has not used `Temporal` yet.
        // A revoked proxy has no realm, which only matters if its prototype is no object.
        let realm = vm.function_realm(target).unwrap_or(vm.realm);
        temporal_of(vm, realm);
    }
    vm.create_from(call.new_target(), prototype, Kind::Temporal(Box::new(object))).map(Value::from)
}

/// `Date.prototype.toTemporalInstant`, for a time in milliseconds.
pub(super) fn instant_from_time(vm: &mut Vm, time: f64) -> JsResult {
    if time.is_nan() {
        return vm.throw_range("Invalid time value");
    }
    temporal_of(vm, vm.realm);
    Ok(create(vm, Object::Instant(time as i128 * 1_000_000)))
}

/// The slots of an object of `Temporal`.
pub(super) fn slots(vm: &Vm, value: Value) -> Option<&Object> {
    match &vm.heap[value.as_object()?].kind {
        Kind::Temporal(object) => Some(object),
        _ => None,
    }
}

/// The slots of the receiver of a method, if it is of the kind that `pick` wants.
fn receiver<T>(vm: &mut Vm, call: &Call, pick: fn(&Object) -> Option<T>) -> JsResult<T> {
    match slots(vm, call.this()).and_then(pick) {
        Some(found) => Ok(found),
        None => vm.wrong_receiver("of Temporal", call.this()),
    }
}

/// Turns the errors of `crate::temporal` into exceptions.
trait OrThrow<T> {
    fn or_throw(self, vm: &mut Vm) -> JsResult<T>;
}

impl<T> OrThrow<T> for Out<T> {
    fn or_throw(self, vm: &mut Vm) -> JsResult<T> {
        match self {
            Ok(value) => Ok(value),
            Err(Fault::Type(message)) => vm.throw_type(message),
            Err(Fault::Range(message)) => vm.throw_range(message),
        }
    }
}

fn ordering(order: Ordering) -> Value {
    Value::Number(f64::from(order as i8))
}

/// The text in a value that must be one.
fn text_in(vm: &mut Vm, value: Value) -> JsResult<String> {
    match value {
        Value::String(_) => Ok(vm.to_js_string(value)?.to_string()),
        _ => {
            let what = vm.describe(value);
            vm.throw_type(&format!("{what} is not a string"))
        }
    }
}

/// `ToIntegerWithTruncation`
fn to_whole(vm: &mut Vm, value: Value) -> JsResult<f64> {
    let number = vm.to_number(value)?;
    if !number.is_finite() {
        return vm.throw_range("Expected a finite number");
    }
    Ok(number.trunc() + 0.0)
}

/// Arguments that are numbers, or zero without them.
fn whole_arguments<const N: usize>(vm: &mut Vm, call: &Call, first: usize) -> JsResult<[f64; N]> {
    let mut numbers = [0.0; N];
    for (index, number) in numbers.iter_mut().enumerate() {
        let value = call.arg(vm, first + index);
        if !value.is_undefined() {
            *number = to_whole(vm, value)?;
        }
    }
    Ok(numbers)
}

/// The calendar that a constructor gets.
fn calendar_argument(vm: &mut Vm, value: Value) -> JsResult<Calendar> {
    if value.is_undefined() {
        return Ok(Calendar::Iso);
    }
    let name = text_in(vm, value)?;
    Calendar::parse(&name).or_throw(vm)
}

/// `GetTemporalOverflowOption`, from the options themselves.
fn overflow_in(vm: &mut Vm, options: Value) -> JsResult<Overflow> {
    let options = Options::new(vm, options)?;
    options::overflow(vm, &options)
}

/// The result of a difference. It is the other way around for `since`.
fn difference(vm: &mut Vm, found: Out<InternalDuration>, largest: Unit, is_since: bool) -> JsResult {
    let duration = found.and_then(|found| found.duration(largest)).or_throw(vm)?;
    Ok(create(vm, Object::Duration(if is_since { duration.negated() } else { duration })))
}

/// The duration that is added or subtracted.
fn duration_to_add(vm: &mut Vm, value: Value, is_negative: bool) -> JsResult<Duration> {
    let duration = duration::to_duration(vm, value)?;
    Ok(if is_negative { duration.negated() } else { duration })
}

/// `CalendarEquals`, or an exception.
fn require_same_calendar(vm: &mut Vm, one: Calendar, two: Calendar) -> JsResult<()> {
    if one == two { Ok(()) } else { vm.throw_range("The two are in different calendars") }
}

/// Reads the text of something with a date and maybe a time, and its calendar.
fn parse_text(vm: &mut Vm, value: Value, goal: parse::Goal) -> JsResult<(parse::Parsed, Calendar)> {
    let text = text_in(vm, value)?;
    let parsed = parse::Parsed::new(&text, &[goal]).or_throw(vm)?;
    let calendar = parsed.calendar().or_throw(vm)?;
    Ok((parsed, calendar))
}

/// Properties of dates that several kinds of objects have.
#[derive(Clone, Copy, Debug)]
enum DatePart {
    CalendarId,
    Era,
    EraYear,
    Year,
    Month,
    MonthCode,
    Day,
    DayOfWeek,
    DayOfYear,
    WeekOfYear,
    YearOfWeek,
    DaysInWeek,
    DaysInMonth,
    DaysInYear,
    MonthsInYear,
    InLeapYear,
}

fn date_part(vm: &mut Vm, date: IsoDate, calendar: Calendar, part: DatePart) -> Value {
    use crate::intl::Choice;
    let number = |number: i32| Value::Number(number.into());
    match part {
        DatePart::CalendarId => return vm.new_string(calendar.name()),
        DatePart::DayOfWeek => return number(date.day_of_week().into()),
        DatePart::DaysInWeek => return number(7),
        // Only the calendar of ISO 8601 has numbers for weeks.
        DatePart::WeekOfYear | DatePart::YearOfWeek if !calendar.is_iso() => return Value::Undefined,
        DatePart::WeekOfYear => return number(date.week_of_year().0.into()),
        DatePart::YearOfWeek => return number(date.week_of_year().1),
        _ => {}
    }
    let found = calendar.describe(date);
    match part {
        DatePart::Era => found.era.map_or(Value::Undefined, |(era, _)| vm.new_string(&era)),
        DatePart::EraYear => found.era.map_or(Value::Undefined, |(_, year)| number(year)),
        DatePart::MonthCode => vm.new_string(&found.month_code.to_string()),
        DatePart::Month => number(found.month.into()),
        DatePart::Day => number(found.day.into()),
        DatePart::DayOfYear => number(found.day_of_year.into()),
        DatePart::DaysInMonth => number(found.days_in_month.into()),
        DatePart::DaysInYear => number(found.days_in_year.into()),
        DatePart::MonthsInYear => number(found.months_in_year.into()),
        DatePart::InLeapYear => found.is_leap_year.into(),
        _ => number(found.year),
    }
}

/// Getters for properties of dates. `$this` checks the receiver and gives its
/// date and calendar.
macro_rules! date_getters {
    ($vm:ident, $prototype:ident, $this:path, $($name:literal $part:ident),* $(,)?) => {
        $($vm.getter($prototype, $name, |vm, call| {
            let (date, calendar) = $this(vm, call)?;
            Ok(crate::builtins::temporal::date_part(vm, date, calendar, crate::builtins::temporal::DatePart::$part))
        });)*
    };
}
use date_getters;

/// The getters of dates with a year, a month and a day.
macro_rules! full_date_getters {
    ($vm:ident, $prototype:ident, $this:path) => {
        crate::builtins::temporal::date_getters!(
            $vm, $prototype, $this,
            "calendarId" CalendarId, "era" Era, "eraYear" EraYear, "year" Year, "month" Month,
            "monthCode" MonthCode, "day" Day, "dayOfWeek" DayOfWeek, "dayOfYear" DayOfYear,
            "weekOfYear" WeekOfYear, "yearOfWeek" YearOfWeek, "daysInWeek" DaysInWeek,
            "daysInMonth" DaysInMonth, "daysInYear" DaysInYear, "monthsInYear" MonthsInYear,
            "inLeapYear" InLeapYear,
        );
    };
}
use full_date_getters;

/// Getters for hours and smaller units. `$this` gives the time of the receiver.
macro_rules! time_getters {
    ($vm:ident, $prototype:ident, $this:path) => {
        crate::builtins::temporal::time_getters!(
            $vm, $prototype, $this,
            "hour" 0, "minute" 1, "second" 2, "millisecond" 3, "microsecond" 4, "nanosecond" 5
        );
    };
    ($vm:ident, $prototype:ident, $this:path, $($name:literal $index:literal),*) => {
        $($vm.getter($prototype, $name, |vm, call| {
            let time: crate::temporal::iso::Time = $this(vm, call)?;
            Ok(Value::Number(time.parts()[$index] as f64))
        });)*
    };
}
use time_getters;
