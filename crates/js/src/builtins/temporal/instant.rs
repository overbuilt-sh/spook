//! `Temporal.Instant`

use super::options::{Differences, Group};
use super::*;
use crate::temporal::text::Precision;
use crate::temporal::{relative, round, zone};
use crate::vm::PreferredType;

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "Instant", 1, |vm, call| {
        vm.require_new(call, "Temporal.Instant")?;
        let time = to_epoch(vm, call.arg(vm, 0))?;
        construct(vm, call, Object::Instant(time))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let one = to_instant(vm, call.arg(vm, 0))?;
                let two = to_instant(vm, call.arg(vm, 1))?;
                Ok(ordering(one.cmp(&two)))
            }),
            ("from", 1, |vm, call| {
                let time = to_instant(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::Instant(time)))
            }),
            ("fromEpochMilliseconds", 1, |vm, call| {
                let time = vm.to_number(call.arg(vm, 0))?;
                if !time.is_finite() || time.fract() != 0.0 {
                    return vm.throw_range("The number of milliseconds must be an integer");
                }
                let time = check_instant((time as i128).saturating_mul(1_000_000)).or_throw(vm)?;
                Ok(create(vm, Object::Instant(time)))
            }),
            ("fromEpochNanoseconds", 1, |vm, call| {
                let time = to_epoch(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::Instant(time)))
            }),
        ],
    );
    vm.getter(prototype, "epochMilliseconds", |vm, call| {
        let time = this(vm, call)?;
        Ok(Value::Number(time.div_euclid(1_000_000) as f64))
    });
    vm.getter(prototype, "epochNanoseconds", |vm, call| {
        let time = this(vm, call)?;
        Ok(vm.heap.new_bigint(time.into()))
    });
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let time = this(vm, call)?;
                Ok((time == to_instant(vm, call.arg(vm, 0))?).into())
            }),
            ("round", 1, |vm, call| {
                let time = this(vm, call)?;
                let (unit, increment, mode) = options::round_to(vm, call.arg(vm, 0), Group::Time)?;
                options::check_increment(vm, increment, Unit::Day.nanoseconds() / unit.nanoseconds(), true)?;
                let time = round::moment_to_multiple(time, increment * unit.nanoseconds(), mode);
                Ok(create(vm, Object::Instant(time)))
            }),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let time = this(vm, call)?;
                Ok(vm.new_string(&written(time, Precision::Auto)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let time = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::Instant(time))
            }),
            ("toString", 0, |vm, call| {
                let time = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let digits = options::digits(vm, &options)?;
                let mode = options::rounding_mode(vm, &options, round::RoundingMode::Trunc)?;
                let smallest = options::unit(vm, &options, "smallestUnit")?;
                let zone = options.get(vm, "timeZone")?;
                vm.keep(zone);
                let (precision, multiple) = options::precision(vm, smallest, digits)?;
                let time = round::moment_to_multiple(time, multiple, mode);
                if zone.is_undefined() {
                    return Ok(vm.new_string(&written(time, precision)));
                }
                let zone = fields::to_zone(vm, zone)?;
                let mut text = text::date_time(zone::local(&zone, time), precision);
                text += &text::rounded_offset(zone::offset(&zone, time));
                Ok(vm.new_string(&text))
            }),
            ("toZonedDateTimeISO", 1, |vm, call| {
                let time = this(vm, call)?;
                let zone = fields::to_zone(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::ZonedDateTime(ZonedDateTime { time, zone, calendar: Calendar::Iso })))
            }),
            ("until", 1, |vm, call| until(vm, call, false)),
        ],
    );
    vm.intrinsics_mut().temporal_instant_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<i128> {
    receiver(vm, call, |object| match object {
        Object::Instant(time) => Some(*time),
        _ => None,
    })
}

/// The time in UTC.
fn written(time: i128, precision: Precision) -> String {
    let utc = crate::intl::zone::Zone::Fixed(0);
    format!("{}Z", text::date_time(zone::local(&utc, time), precision))
}

/// Nanoseconds since the Unix epoch that a script gives.
pub fn to_epoch(vm: &mut Vm, value: Value) -> JsResult<i128> {
    let number = vm.to_bigint(value)?;
    check_instant(i128::try_from(number).unwrap_or(i128::MAX)).or_throw(vm)
}

/// `ToTemporalInstant`
pub fn to_instant(vm: &mut Vm, value: Value) -> JsResult<i128> {
    if let Some(Object::Instant(time) | Object::ZonedDateTime(ZonedDateTime { time, .. })) = slots(vm, value)
    {
        return Ok(*time);
    }
    let value = vm.to_primitive(value, PreferredType::String)?;
    let text = text_in(vm, value)?;
    let parsed = parse::Parsed::new(&text, &[parse::Goal::Instant]).or_throw(vm)?;
    let shown = parsed.date().at(parsed.time.unwrap_or_default());
    let offset = parsed.offset.map_or(0, |offset| offset.nanoseconds);
    check_instant(shown.epoch() - i128::from(offset)).or_throw(vm)
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let time = this(vm, call)?;
    let other = to_instant(vm, call.arg(vm, 0))?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::Time, smallest: Unit::Nanosecond, largest: Unit::Second };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    difference(vm, relative::between_instants(time, other, &rounding), rounding.largest, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let time = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    if duration.largest_unit().is_date_unit() {
        return vm.throw_range("Only units of time can be added to an instant");
    }
    let time = relative::add_to_instant(time, duration.internal().time).or_throw(vm)?;
    Ok(create(vm, Object::Instant(time)))
}
