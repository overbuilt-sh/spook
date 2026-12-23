//! The options that methods of `Temporal` have in common.

use super::*;
use crate::intl::Choice;
use crate::temporal::duration::UNITS;
use crate::temporal::relative::Rounding;
use crate::temporal::round::{self, RoundingMode};
use crate::temporal::text::Precision;
use crate::temporal::{Disambiguation, OffsetChoice, zone};

pub fn overflow(vm: &mut Vm, options: &Options) -> JsResult<Overflow> {
    Ok(options.choice(vm, "overflow")?.unwrap_or(Overflow::Constrain))
}

pub fn disambiguation(vm: &mut Vm, options: &Options) -> JsResult<Disambiguation> {
    Ok(options.choice(vm, "disambiguation")?.unwrap_or(Disambiguation::Compatible))
}

pub fn offset(vm: &mut Vm, options: &Options, default: OffsetChoice) -> JsResult<OffsetChoice> {
    Ok(options.choice(vm, "offset")?.unwrap_or(default))
}

pub fn show_calendar(vm: &mut Vm, options: &Options) -> JsResult<ShowCalendar> {
    Ok(options.choice(vm, "calendarName")?.unwrap_or(ShowCalendar::Auto))
}

pub fn rounding_mode(vm: &mut Vm, options: &Options, default: RoundingMode) -> JsResult<RoundingMode> {
    Ok(options.choice(vm, "roundingMode")?.unwrap_or(default))
}

/// `GetRoundingIncrementOption`
pub fn increment(vm: &mut Vm, options: &Options) -> JsResult<i128> {
    let value = options.get(vm, "roundingIncrement")?;
    if value.is_undefined() {
        return Ok(1);
    }
    let number = to_whole(vm, value)?;
    if !(1.0..=1e9).contains(&number) {
        return vm.throw_range("roundingIncrement value is out of range.");
    }
    Ok(number as i128)
}

/// `ValidateTemporalRoundingIncrement`: checks that a multiple is the next larger unit.
pub fn check_increment(vm: &mut Vm, increment: i128, limit: i128, is_inclusive: bool) -> JsResult<()> {
    if increment > limit || (increment == limit && !is_inclusive) || limit % increment != 0 {
        return vm.throw_range(&format!("Invalid roundingIncrement : {increment}"));
    }
    Ok(())
}

/// What an option for a unit says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Nothing,
    Auto,
    Unit(Unit),
}

/// Which units an option can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Date,
    Time,
    DayOrTime,
    All,
}

/// `GetTemporalUnitValuedOption`
pub fn unit(vm: &mut Vm, options: &Options, name: &str) -> JsResult<Asked> {
    let Some(text) = options.string(vm, name)? else { return Ok(Asked::Nothing) };
    if text == "auto" {
        return Ok(Asked::Auto);
    }
    let singular = text.strip_suffix('s').unwrap_or(&text);
    match UNITS.iter().find(|unit| unit.name() == singular) {
        Some(unit) => Ok(Asked::Unit(*unit)),
        None => vm.throw_range(&format!("Value {text} out of range for option {name}")),
    }
}

/// `ValidateTemporalUnitValue`. Returns the unit, if there is one.
pub fn check_unit(vm: &mut Vm, asked: Asked, group: Group) -> JsResult<Option<Unit>> {
    let is_allowed = |unit: Unit| match group {
        Group::Date => unit.is_date_unit(),
        Group::Time => !unit.is_date_unit(),
        Group::DayOrTime => unit >= Unit::Day,
        Group::All => true,
    };
    match asked {
        Asked::Nothing => Ok(None),
        Asked::Unit(unit) if is_allowed(unit) => Ok(Some(unit)),
        _ => vm.throw_range("The unit is not one that can be used here"),
    }
}

pub fn required_unit(vm: &mut Vm, options: &Options, name: &str) -> JsResult<Asked> {
    match unit(vm, options, name)? {
        Asked::Nothing => vm.throw_range(&format!("The option {name} is required")),
        asked => Ok(asked),
    }
}

/// What a kind of object does in `until` and `since`.
pub struct Differences {
    pub group: Group,
    /// The smallest unit of the result, and the one without options.
    pub smallest: Unit,
    /// The largest unit without options.
    pub largest: Unit,
}

/// `GetDifferenceSettings`
pub fn difference(vm: &mut Vm, options: &Options, kind: &Differences, is_since: bool) -> JsResult<Rounding> {
    let largest = unit(vm, options, "largestUnit")?;
    let increment = increment(vm, options)?;
    let mode = rounding_mode(vm, options, RoundingMode::Trunc)?;
    let smallest = unit(vm, options, "smallestUnit")?;
    let largest = if largest == Asked::Auto { None } else { check_unit(vm, largest, kind.group)? };
    let smallest = check_unit(vm, smallest, kind.group)?.unwrap_or(kind.smallest);
    let largest = largest.unwrap_or(kind.largest.or_larger(smallest));
    if smallest > kind.smallest || largest > kind.smallest {
        return vm.throw_range("The unit is too small to be used here");
    }
    if largest > smallest {
        return vm.throw_range("smallestUnit must not be larger than largestUnit");
    }
    if let Some(limit) = smallest.per_larger() {
        check_increment(vm, increment, limit, false)?;
    }
    let mode = if is_since { round::negate(mode) } else { mode };
    Ok(Rounding { largest, smallest, increment, mode })
}

/// `GetTemporalFractionalSecondDigitsOption`. There are none for "auto".
pub fn digits(vm: &mut Vm, options: &Options) -> JsResult<Option<usize>> {
    let value = options.get(vm, "fractionalSecondDigits")?;
    match value {
        Value::Undefined => Ok(None),
        Value::Number(number) => {
            let count = number.floor();
            if !(0.0..=9.0).contains(&count) {
                return vm.throw_range("fractionalSecondDigits value is out of range.");
            }
            Ok(Some(count as usize))
        }
        _ if vm.to_js_string(value)?.to_string() == "auto" => Ok(None),
        _ => vm.throw_range("fractionalSecondDigits must be a number or \"auto\""),
    }
}

/// How to write the seconds, and the length in nanoseconds to round to for that.
/// This is `ToSecondsStringPrecisionRecord` along with the checks before it.
pub fn precision(vm: &mut Vm, smallest: Asked, digits: Option<usize>) -> JsResult<(Precision, i128)> {
    let unit = check_unit(vm, smallest, Group::Time)?;
    let digits = match unit {
        Some(Unit::Hour) => return vm.throw_range("Times cannot be written without minutes"),
        Some(Unit::Minute) => return Ok((Precision::Minute, Unit::Minute.nanoseconds())),
        Some(Unit::Second) => 0,
        Some(Unit::Millisecond) => 3,
        Some(Unit::Microsecond) => 6,
        Some(_) => 9,
        None => match digits {
            Some(digits) => digits,
            None => return Ok((Precision::Auto, 1)),
        },
    };
    Ok((Precision::Digits(digits), 10_i128.pow(9 - digits as u32)))
}

/// The options of `round` on moments and times: the unit, how many of them, and the mode.
pub fn round_to(vm: &mut Vm, value: Value, group: Group) -> JsResult<(Unit, i128, RoundingMode)> {
    let options = Options::or_text(vm, value, "smallestUnit")?;
    let increment = increment(vm, &options)?;
    let mode = rounding_mode(vm, &options, RoundingMode::HalfExpand)?;
    let asked = required_unit(vm, &options, "smallestUnit")?;
    let unit = check_unit(vm, asked, group)?.unwrap_or(Unit::Nanosecond);
    Ok((unit, increment, mode))
}

/// What a duration is relative to.
pub enum Relative {
    Nothing,
    Plain(IsoDate, Calendar),
    Zoned(ZonedDateTime),
}

/// `GetTemporalRelativeToOption`
pub fn relative_to(vm: &mut Vm, options: &Options) -> JsResult<Relative> {
    let value = options.get(vm, "relativeTo")?;
    if value.is_undefined() {
        return Ok(Relative::Nothing);
    }
    vm.keep(value);
    match slots(vm, value) {
        Some(Object::ZonedDateTime(zoned)) => return Ok(Relative::Zoned(zoned.clone())),
        Some(Object::PlainDate(date, calendar)) => return Ok(Relative::Plain(*date, *calendar)),
        Some(Object::PlainDateTime(shown, calendar)) => return Ok(Relative::Plain(shown.date, *calendar)),
        _ => {}
    }
    let (calendar, date, time, zone, given);
    if let Value::Object(object) = value {
        calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::ZONED, fields::Need::Nothing)?;
        date = calendar.date(&input.date, Overflow::Constrain).or_throw(vm)?;
        time = Some(input.time(Overflow::Constrain).or_throw(vm)?);
        zone = input.zone.clone();
        given = input.given_offset();
    } else {
        let text = text_in(vm, value)?;
        let goals = [parse::Goal::Zoned, parse::Goal::DateTime];
        let parsed = parse::Parsed::new(&text, &goals).or_throw(vm)?;
        zone = match &parsed.zone {
            Some(name) => Some(parse::time_zone(name).or_throw(vm)?),
            None => None,
        };
        calendar = parsed.calendar().or_throw(vm)?;
        (date, time, given) = (parsed.date(), parsed.time, parsed.given_offset());
    }
    let Some(zone) = zone else {
        return Ok(Relative::Plain(date.check().or_throw(vm)?, calendar));
    };
    let (disambiguation, choice) = (Disambiguation::Compatible, OffsetChoice::Reject);
    let time = zone::interpret(&zone, date, time, given, disambiguation, choice).or_throw(vm)?;
    Ok(Relative::Zoned(ZonedDateTime { time, zone, calendar }))
}
