//! `Temporal.ZonedDateTime`

use super::options::{Differences, Group};
use super::*;
use crate::intl::zone::Zone;
use crate::temporal::text::Precision;
use crate::temporal::zone::GivenOffset;
use crate::temporal::{Disambiguation, OffsetChoice, ShowOffset, ShowZone, relative, round, zone};

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "ZonedDateTime", 2, |vm, call| {
        vm.require_new(call, "Temporal.ZonedDateTime")?;
        let time = instant::to_epoch(vm, call.arg(vm, 0))?;
        let name = text_in(vm, call.arg(vm, 1))?;
        let Some(zone) = Zone::parse(&name) else {
            return vm.throw_range(&format!("Invalid time zone specified: {name}"));
        };
        let calendar = calendar_argument(vm, call.arg(vm, 2))?;
        construct(vm, call, Object::ZonedDateTime(ZonedDateTime { time, zone, calendar }))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let one = to_zoned(vm, call.arg(vm, 0), Value::Undefined)?;
                let two = to_zoned(vm, call.arg(vm, 1), Value::Undefined)?;
                Ok(ordering(one.time.cmp(&two.time)))
            }),
            ("from", 1, |vm, call| {
                let zoned = to_zoned(vm, call.arg(vm, 0), call.arg(vm, 1))?;
                Ok(create(vm, Object::ZonedDateTime(zoned)))
            }),
        ],
    );
    full_date_getters!(vm, prototype, this_date);
    time_getters!(vm, prototype, this_time);
    vm.getter(prototype, "epochMilliseconds", |vm, call| {
        Ok(Value::Number(this(vm, call)?.time.div_euclid(1_000_000) as f64))
    });
    vm.getter(prototype, "epochNanoseconds", |vm, call| {
        let time = this(vm, call)?.time;
        Ok(vm.heap.new_bigint(time.into()))
    });
    vm.getter(prototype, "hoursInDay", |vm, call| {
        let own = this(vm, call)?;
        let (start, end) = day_around(&own).or_throw(vm)?;
        Ok(Value::Number(round::divide(end - start, Unit::Hour.nanoseconds())))
    });
    vm.getter(prototype, "offset", |vm, call| {
        let own = this(vm, call)?;
        Ok(vm.new_string(&text::offset(zone::offset(&own.zone, own.time))))
    });
    vm.getter(prototype, "offsetNanoseconds", |vm, call| {
        let own = this(vm, call)?;
        Ok(Value::Number(zone::offset(&own.zone, own.time) as f64))
    });
    vm.getter(prototype, "timeZoneId", |vm, call| {
        let own = this(vm, call)?;
        Ok(vm.new_string(&own.zone.identifier()))
    });
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let own = this(vm, call)?;
                let other = to_zoned(vm, call.arg(vm, 0), Value::Undefined)?;
                let is_same = own.time == other.time && zone::is_same(&own.zone, &other.zone);
                Ok((is_same && own.calendar == other.calendar).into())
            }),
            ("getTimeZoneTransition", 1, |vm, call| {
                let own = this(vm, call)?;
                let options = Options::or_text(vm, call.arg(vm, 0), "direction")?;
                let Some(direction) = options.choice(vm, "direction")? else {
                    return vm.throw_range("The option direction is required");
                };
                let time = zone::transition(&own.zone, own.time, direction);
                Ok(time.map_or(Value::Null, |time| at(vm, own, time)))
            }),
            ("round", 1, round),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("startOfDay", 0, |vm, call| {
                let own = this(vm, call)?;
                let time = zone::start_of_day(&own.zone, own.local().date).or_throw(vm)?;
                Ok(at(vm, own, time))
            }),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toInstant", 0, |vm, call| {
                let time = this(vm, call)?.time;
                Ok(create(vm, Object::Instant(time)))
            }),
            ("toJSON", 0, |vm, call| {
                let own = this(vm, call)?;
                let show = (ShowCalendar::Auto, ShowOffset::Auto, ShowZone::Auto);
                Ok(vm.new_string(&written(&own, Precision::Auto, show)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let own = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::ZonedDateTime(own))
            }),
            ("toPlainDate", 0, |vm, call| {
                let (date, calendar) = this_date(vm, call)?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
            ("toPlainDateTime", 0, |vm, call| {
                let own = this(vm, call)?;
                Ok(create(vm, Object::PlainDateTime(own.local(), own.calendar)))
            }),
            ("toPlainTime", 0, |vm, call| {
                let time = this_time(vm, call)?;
                Ok(create(vm, Object::PlainTime(time)))
            }),
            ("toString", 0, |vm, call| {
                let mut own = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let calendar = options::show_calendar(vm, &options)?;
                let digits = options::digits(vm, &options)?;
                let offset = options.choice(vm, "offset")?.unwrap_or(ShowOffset::Auto);
                let mode = options::rounding_mode(vm, &options, round::RoundingMode::Trunc)?;
                let smallest = options::unit(vm, &options, "smallestUnit")?;
                let zone = options.choice(vm, "timeZoneName")?.unwrap_or(ShowZone::Auto);
                let (precision, multiple) = options::precision(vm, smallest, digits)?;
                own.time = round::moment_to_multiple(own.time, multiple, mode);
                Ok(vm.new_string(&written(&own, precision, (calendar, offset, zone))))
            }),
            ("until", 1, |vm, call| until(vm, call, false)),
            ("with", 1, with),
            ("withCalendar", 1, |vm, call| {
                let own = this(vm, call)?;
                let calendar = fields::to_calendar(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::ZonedDateTime(ZonedDateTime { calendar, ..own })))
            }),
            ("withPlainTime", 0, |vm, call| {
                let own = this(vm, call)?;
                let date = own.local().date;
                let time = match call.arg(vm, 0) {
                    Value::Undefined => zone::start_of_day(&own.zone, date),
                    value => {
                        let shown = date.at(time::to_time(vm, value, Value::Undefined)?);
                        shown.check().and_then(|s| zone::moment(&own.zone, s, Disambiguation::Compatible))
                    }
                };
                let time = time.or_throw(vm)?;
                Ok(at(vm, own, time))
            }),
            ("withTimeZone", 1, |vm, call| {
                let own = this(vm, call)?;
                let zone = fields::to_zone(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::ZonedDateTime(ZonedDateTime { zone, ..own })))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_zoned_date_time_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<ZonedDateTime> {
    receiver(vm, call, |object| match object {
        Object::ZonedDateTime(zoned) => Some(zoned.clone()),
        _ => None,
    })
}

fn this_date(vm: &mut Vm, call: &Call) -> JsResult<(IsoDate, Calendar)> {
    this(vm, call).map(|own| (own.local().date, own.calendar))
}

fn this_time(vm: &mut Vm, call: &Call) -> JsResult<Time> {
    this(vm, call).map(|own| own.local().time)
}

/// The same at another time.
fn at(vm: &mut Vm, zoned: ZonedDateTime, time: i128) -> Value {
    create(vm, Object::ZonedDateTime(ZonedDateTime { time, ..zoned }))
}

/// When the day starts and when it ends.
fn day_around(zoned: &ZonedDateTime) -> Out<(i128, i128)> {
    let date = zoned.local().date;
    let start = zone::start_of_day(&zoned.zone, date)?;
    Ok((start, zone::start_of_day(&zoned.zone, date.plus_days(1)?)?))
}

/// `TemporalZonedDateTimeToString`
fn written(
    zoned: &ZonedDateTime,
    precision: Precision,
    (calendar, offset, zone): (ShowCalendar, ShowOffset, ShowZone),
) -> String {
    let mut out = text::date_time(zoned.local(), precision);
    if offset == ShowOffset::Auto {
        out += &text::rounded_offset(zone::offset(&zoned.zone, zoned.time));
    }
    let name = zoned.zone.identifier();
    match zone {
        ShowZone::Auto => out += &format!("[{name}]"),
        ShowZone::Critical => out += &format!("[!{name}]"),
        ShowZone::Never => {}
    }
    out + &text::calendar(zoned.calendar, calendar)
}

/// The options that say what to do about times that are not clear.
fn choices(
    vm: &mut Vm,
    options: Value,
    default: OffsetChoice,
) -> JsResult<(Disambiguation, OffsetChoice, Overflow)> {
    let options = Options::new(vm, options)?;
    let disambiguation = options::disambiguation(vm, &options)?;
    let offset = options::offset(vm, &options, default)?;
    Ok((disambiguation, offset, options::overflow(vm, &options)?))
}

/// `ToTemporalZonedDateTime`
fn to_zoned(vm: &mut Vm, value: Value, options: Value) -> JsResult<ZonedDateTime> {
    if let Some(Object::ZonedDateTime(zoned)) = slots(vm, value) {
        let zoned = zoned.clone();
        choices(vm, options, OffsetChoice::Reject)?;
        return Ok(zoned);
    }
    if let Value::Object(object) = value {
        let calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::ZONED, fields::Need::Zone)?;
        let (disambiguation, choice, overflow) = choices(vm, options, OffsetChoice::Reject)?;
        let date = calendar.date(&input.date, overflow).or_throw(vm)?;
        let time = input.time(overflow).or_throw(vm)?;
        let given = input.given_offset();
        let zone = input.zone.unwrap_or(Zone::Fixed(0));
        let time = zone::interpret(&zone, date, Some(time), given, disambiguation, choice).or_throw(vm)?;
        return Ok(ZonedDateTime { time, zone, calendar });
    }
    let text = text_in(vm, value)?;
    let parsed = parse::Parsed::new(&text, &[parse::Goal::Zoned]).or_throw(vm)?;
    let zone = parse::time_zone(parsed.zone.as_deref().unwrap_or_default()).or_throw(vm)?;
    let calendar = parsed.calendar().or_throw(vm)?;
    let (disambiguation, choice, _) = choices(vm, options, OffsetChoice::Reject)?;
    let given = parsed.given_offset();
    let time = zone::interpret(&zone, parsed.date(), parsed.time, given, disambiguation, choice);
    Ok(ZonedDateTime { time: time.or_throw(vm)?, zone, calendar })
}

fn with(vm: &mut Vm, call: &Call) -> JsResult {
    let own = this(vm, call)?;
    let object = fields::partial(vm, call.arg(vm, 0))?;
    let need = fields::Need::AtLeastOne;
    let input = fields::prepare(vm, object, own.calendar, fields::ZONED_PARTIAL, need)?;
    let (disambiguation, choice, overflow) = choices(vm, call.arg(vm, 1), OffsetChoice::Prefer)?;
    let offset = input.offset.unwrap_or(zone::offset(&own.zone, own.time) as i64);
    let shown = date_time::with(own.local(), own.calendar, input, overflow).or_throw(vm)?;
    let given = GivenOffset::Nanoseconds { offset, is_rounded: false };
    let time = zone::interpret(&own.zone, shown.date, Some(shown.time), given, disambiguation, choice);
    let time = time.or_throw(vm)?;
    Ok(at(vm, own, time))
}

fn round(vm: &mut Vm, call: &Call) -> JsResult {
    let own = this(vm, call)?;
    let (unit, increment, mode) = options::round_to(vm, call.arg(vm, 0), Group::DayOrTime)?;
    let limit = unit.per_larger();
    options::check_increment(vm, increment, limit.unwrap_or(1), limit.is_none())?;
    if unit == Unit::Nanosecond && increment == 1 {
        let time = own.time;
        return Ok(at(vm, own, time));
    }
    let time = if unit == Unit::Day {
        day_around(&own).and_then(|(start, end)| {
            // Clocks can go back over midnight, so that a day seems to go on after the next one started.
            let progress = (own.time - start).min(end - start - 1);
            check_instant(start + round::to_multiple(progress, end - start, mode))
        })
    } else {
        own.local().rounded(increment * unit.nanoseconds(), mode).and_then(|shown| {
            let offset = zone::offset(&own.zone, own.time) as i64;
            let given = GivenOffset::Nanoseconds { offset, is_rounded: false };
            let (disambiguation, choice) = (Disambiguation::Compatible, OffsetChoice::Prefer);
            zone::interpret(&own.zone, shown.date, Some(shown.time), given, disambiguation, choice)
        })
    };
    let time = time.or_throw(vm)?;
    Ok(at(vm, own, time))
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let own = this(vm, call)?;
    let other = to_zoned(vm, call.arg(vm, 0), Value::Undefined)?;
    require_same_calendar(vm, own.calendar, other.calendar)?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::All, smallest: Unit::Nanosecond, largest: Unit::Hour };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    if !rounding.largest.is_date_unit() {
        let found = relative::between_instants(own.time, other.time, &rounding);
        return difference(vm, found, rounding.largest, is_since);
    }
    // Days have different lengths in different time zones.
    if !zone::is_same(&own.zone, &other.zone) {
        return vm.throw_range("Days can only be counted between dates in the same time zone");
    }
    let found = if own.time == other.time {
        Ok(InternalDuration::default())
    } else {
        relative::between_zoned(own.time, other.time, &own.zone, own.calendar, &rounding)
    };
    difference(vm, found, Unit::Hour, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let own = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let overflow = overflow_in(vm, call.arg(vm, 1))?;
    let time = relative::add_to_zoned(own.time, &own.zone, own.calendar, duration.internal(), overflow);
    let time = time.or_throw(vm)?;
    Ok(at(vm, own, time))
}
