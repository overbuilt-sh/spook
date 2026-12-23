//! `Temporal.Duration`

use super::options::{Asked, Group, Relative};
use super::*;
use crate::temporal::duration::{DateDuration, check_time};
use crate::temporal::relative::{self, Rounding};
use crate::temporal::round::{self, RoundingMode};
use crate::temporal::text::Precision;

/// The properties in the order of `Duration`.
const NAMES: [&str; 10] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];

/// Where they are, in alphabetical order.
const ALPHABETICAL: [usize; 10] = [3, 4, 8, 7, 5, 1, 9, 6, 2, 0];

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "Duration", 0, |vm, call| {
        vm.require_new(call, "Temporal.Duration")?;
        let mut numbers = [0.0; 10];
        for (index, number) in numbers.iter_mut().enumerate() {
            let value = call.arg(vm, index);
            if !value.is_undefined() {
                *number = to_integer(vm, value)?;
            }
        }
        let duration = Duration::new(numbers).or_throw(vm)?;
        construct(vm, call, Object::Duration(duration))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, compare),
            ("from", 1, |vm, call| {
                let duration = to_duration(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::Duration(duration)))
            }),
        ],
    );
    macro_rules! getters {
        ($($name:literal $index:literal),*) => {
            $(vm.getter(prototype, $name, |vm, call| Ok(Value::Number(this(vm, call)?.0[$index])));)*
        };
    }
    getters!(
        "years" 0, "months" 1, "weeks" 2, "days" 3, "hours" 4, "minutes" 5, "seconds" 6,
        "milliseconds" 7, "microseconds" 8, "nanoseconds" 9
    );
    vm.getter(prototype, "sign", |vm, call| Ok(Value::Number(this(vm, call)?.sign().into())));
    vm.getter(prototype, "blank", |vm, call| Ok((this(vm, call)?.sign() == 0).into()));
    vm.methods(
        prototype,
        &[
            ("abs", 0, |vm, call| {
                let duration = this(vm, call)?;
                Ok(create(vm, Object::Duration(Duration(duration.0.map(f64::abs)))))
            }),
            ("add", 1, |vm, call| add(vm, call, false)),
            ("negated", 0, |vm, call| {
                let duration = this(vm, call)?;
                Ok(create(vm, Object::Duration(duration.negated())))
            }),
            ("round", 1, round),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let duration = this(vm, call)?;
                Ok(vm.new_string(&text::duration(&duration, Precision::Auto)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let duration = this(vm, call)?;
                intl::duration_to_locale_string(vm, call, &duration)
            }),
            ("toString", 0, to_string),
            ("total", 1, total),
            ("with", 1, |vm, call| {
                let mut duration = this(vm, call)?;
                let Value::Object(object) = call.arg(vm, 0) else {
                    return vm.throw_type("Expected an object with new values");
                };
                for (number, new) in duration.0.iter_mut().zip(to_partial(vm, object)?) {
                    *number = new.unwrap_or(*number);
                }
                let duration = Duration::new(duration.0).or_throw(vm)?;
                Ok(create(vm, Object::Duration(duration)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_duration_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<Duration> {
    receiver(vm, call, |object| match object {
        Object::Duration(duration) => Some(*duration),
        _ => None,
    })
}

/// `ToIntegerIfIntegral`
fn to_integer(vm: &mut Vm, value: Value) -> JsResult<f64> {
    let number = vm.to_number(value)?;
    if !number.is_finite() || number.fract() != 0.0 {
        return vm.throw_range("The parts of a duration must be integers");
    }
    Ok(number)
}

/// `ToTemporalPartialDurationRecord`
fn to_partial(vm: &mut Vm, object: ObjectId) -> JsResult<[Option<f64>; 10]> {
    let mut numbers = [None; 10];
    for index in ALPHABETICAL {
        let key = vm.heap.intern(&JsString::from(NAMES[index]));
        let value = vm.get(object, key)?;
        if !value.is_undefined() {
            numbers[index] = Some(to_integer(vm, value)?);
        }
    }
    if numbers.iter().all(Option::is_none) {
        return vm.throw_type("The object has none of the properties of a duration");
    }
    Ok(numbers)
}

/// `ToTemporalDuration`
pub fn to_duration(vm: &mut Vm, value: Value) -> JsResult<Duration> {
    if let Some(Object::Duration(duration)) = slots(vm, value) {
        return Ok(*duration);
    }
    if let Value::Object(object) = value {
        let numbers = to_partial(vm, object)?.map(|number| number.unwrap_or(0.0));
        return Duration::new(numbers).or_throw(vm);
    }
    let text = text_in(vm, value)?;
    parse::duration(&text).or_throw(vm)
}

const NOT_RELATIVE: Fault = Fault::Range("Years, months and weeks need a date they are relative to");

/// `AddDurations`
fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let one = this(vm, call)?;
    let two = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let largest = one.largest_unit().or_larger(two.largest_unit());
    if largest.is_calendar_unit() {
        return Err(NOT_RELATIVE).or_throw(vm);
    }
    let time = one.internal_with_days_as_time().time + two.internal_with_days_as_time().time;
    let sum = check_time(time).map(InternalDuration::from_time);
    difference(vm, sum, largest, false)
}

fn compare(vm: &mut Vm, call: &Call) -> JsResult {
    let one = to_duration(vm, call.arg(vm, 0))?;
    let two = to_duration(vm, call.arg(vm, 1))?;
    let options = Options::new(vm, call.arg(vm, 2))?;
    let start = options::relative_to(vm, &options)?;
    if one == two {
        return Ok(Value::Number(0.0));
    }
    let largest = one.largest_unit().or_larger(two.largest_unit());
    let length = |duration: &Duration| -> Out<i128> {
        match &start {
            Relative::Zoned(start) if largest.is_date_unit() => {
                let duration = duration.internal();
                relative::add_to_zoned(start.time, &start.zone, start.calendar, duration, Overflow::Constrain)
            }
            Relative::Plain(date, calendar) if largest.is_calendar_unit() => {
                let InternalDuration { date: added, time } = duration.internal();
                let whole = DateDuration { days: 0, ..added };
                let end = if whole.sign() == 0 {
                    *date
                } else {
                    calendar.add(*date, whole, Overflow::Constrain)?
                };
                let days = end.days() - date.days() + added.days;
                check_time(time + i128::from(days) * Unit::Day.nanoseconds())
            }
            _ if largest.is_calendar_unit() => Err(NOT_RELATIVE),
            _ => check_time(duration.internal_with_days_as_time().time),
        }
    };
    let (one, two) = (length(&one).or_throw(vm)?, length(&two).or_throw(vm)?);
    Ok(ordering(one.cmp(&two)))
}

/// A date, and when a duration from it ends.
fn plain_range(date: IsoDate, calendar: Calendar, duration: &Duration) -> Out<(IsoDateTime, IsoDateTime)> {
    let start = date.at(Time::MIDNIGHT);
    let InternalDuration { date: added, time } = duration.internal_with_days_as_time();
    let (days, time) = Time::balance(time);
    let end = calendar.add(date, DateDuration { days, ..added }, Overflow::Constrain)?;
    Ok((start, end.at(time)))
}

fn round(vm: &mut Vm, call: &Call) -> JsResult {
    let duration = this(vm, call)?;
    let options = Options::or_text(vm, call.arg(vm, 0), "smallestUnit")?;
    let largest = options::unit(vm, &options, "largestUnit")?;
    let start = options::relative_to(vm, &options)?;
    let increment = options::increment(vm, &options)?;
    let mode = options::rounding_mode(vm, &options, RoundingMode::HalfExpand)?;
    let smallest = options::unit(vm, &options, "smallestUnit")?;
    let smallest = options::check_unit(vm, smallest, Group::All)?;
    if smallest.is_none() && largest == Asked::Nothing {
        return vm.throw_range("One of smallestUnit and largestUnit is required");
    }
    let smallest = smallest.unwrap_or(Unit::Nanosecond);
    let existing = duration.largest_unit();
    let largest = match largest {
        Asked::Unit(unit) => unit,
        _ => existing.or_larger(smallest),
    };
    if largest > smallest {
        return vm.throw_range("smallestUnit must not be larger than largestUnit");
    }
    if let Some(limit) = smallest.per_larger() {
        options::check_increment(vm, increment, limit, false)?;
    }
    if increment > 1 && largest != smallest && smallest.is_date_unit() {
        return vm.throw_range("Days and larger units can only be rounded to a multiple on their own");
    }
    let rounding = Rounding { largest, smallest, increment, mode };
    let rounded = match &start {
        Relative::Zoned(start) => {
            let (zone, calendar) = (&start.zone, start.calendar);
            relative::add_to_zoned(start.time, zone, calendar, duration.internal(), Overflow::Constrain)
                .and_then(|end| relative::between_zoned(start.time, end, zone, calendar, &rounding))
        }
        Relative::Plain(date, calendar) => plain_range(*date, *calendar, &duration)
            .and_then(|(start, end)| relative::between_plain(start, end, *calendar, &rounding)),
        Relative::Nothing if existing.is_calendar_unit() || largest.is_calendar_unit() => Err(NOT_RELATIVE),
        Relative::Nothing => {
            let time = duration.internal_with_days_as_time().time;
            relative::between_instants(0, time, &rounding)
        }
    };
    let is_zoned = matches!(start, Relative::Zoned(_));
    let largest = if is_zoned && largest.is_date_unit() { Unit::Hour } else { largest };
    difference(vm, rounded, largest, false)
}

fn total(vm: &mut Vm, call: &Call) -> JsResult {
    let duration = this(vm, call)?;
    let options = Options::or_text(vm, call.arg(vm, 0), "unit")?;
    let start = options::relative_to(vm, &options)?;
    let unit = options::required_unit(vm, &options, "unit")?;
    let unit = options::check_unit(vm, unit, Group::All)?.unwrap_or(Unit::Nanosecond);
    let total = match &start {
        Relative::Zoned(start) => {
            let (zone, calendar) = (&start.zone, start.calendar);
            relative::add_to_zoned(start.time, zone, calendar, duration.internal(), Overflow::Constrain)
                .and_then(|end| relative::total_zoned(start.time, end, zone, calendar, unit))
        }
        Relative::Plain(date, calendar) => plain_range(*date, *calendar, &duration)
            .and_then(|(start, end)| relative::total_plain(start, end, *calendar, unit)),
        Relative::Nothing if duration.largest_unit().is_calendar_unit() || unit.is_calendar_unit() => {
            Err(NOT_RELATIVE)
        }
        Relative::Nothing => {
            Ok(round::divide(duration.internal_with_days_as_time().time, unit.nanoseconds()))
        }
    };
    total.or_throw(vm).map(Value::Number)
}

fn to_string(vm: &mut Vm, call: &Call) -> JsResult {
    let duration = this(vm, call)?;
    let options = Options::new(vm, call.arg(vm, 0))?;
    let digits = options::digits(vm, &options)?;
    let mode = options::rounding_mode(vm, &options, RoundingMode::Trunc)?;
    let smallest = options::unit(vm, &options, "smallestUnit")?;
    let (precision, multiple) = options::precision(vm, smallest, digits)?;
    if precision == Precision::Minute {
        return vm.throw_range("Durations cannot be written without seconds");
    }
    if multiple == 1 {
        return Ok(vm.new_string(&text::duration(&duration, precision)));
    }
    let internal = duration.internal();
    let largest = duration.largest_unit().or_larger(Unit::Second);
    let rounded = check_time(round::to_multiple(internal.time, multiple, mode))
        .and_then(|time| InternalDuration { time, ..internal }.duration(largest));
    let rounded = rounded.or_throw(vm)?;
    Ok(vm.new_string(&text::duration(&rounded, precision)))
}
