//! `Temporal.PlainTime`

use super::options::{Differences, Group};
use super::*;
use crate::temporal::text::Precision;
use crate::temporal::{relative, round};

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "PlainTime", 0, |vm, call| {
        vm.require_new(call, "Temporal.PlainTime")?;
        let parts = whole_arguments(vm, call, 0)?;
        let time = Time::regulate(parts, Overflow::Reject).or_throw(vm)?;
        construct(vm, call, Object::PlainTime(time))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let one = to_time(vm, call.arg(vm, 0), Value::Undefined)?;
                let two = to_time(vm, call.arg(vm, 1), Value::Undefined)?;
                Ok(ordering(one.cmp(&two)))
            }),
            ("from", 1, |vm, call| {
                let time = to_time(vm, call.arg(vm, 0), call.arg(vm, 1))?;
                Ok(create(vm, Object::PlainTime(time)))
            }),
        ],
    );
    time_getters!(vm, prototype, this);
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let time = this(vm, call)?;
                Ok((time == to_time(vm, call.arg(vm, 0), Value::Undefined)?).into())
            }),
            ("round", 1, |vm, call| {
                let time = this(vm, call)?;
                let (unit, increment, mode) = options::round_to(vm, call.arg(vm, 0), Group::Time)?;
                options::check_increment(vm, increment, unit.per_larger().unwrap_or(1), false)?;
                let (_, time) = time.rounded(increment * unit.nanoseconds(), mode);
                Ok(create(vm, Object::PlainTime(time)))
            }),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let time = this(vm, call)?;
                Ok(vm.new_string(&text::time(time, Precision::Auto)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let time = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::PlainTime(time))
            }),
            ("toString", 0, |vm, call| {
                let time = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let digits = options::digits(vm, &options)?;
                let mode = options::rounding_mode(vm, &options, round::RoundingMode::Trunc)?;
                let smallest = options::unit(vm, &options, "smallestUnit")?;
                let (precision, multiple) = options::precision(vm, smallest, digits)?;
                let (_, time) = time.rounded(multiple, mode);
                Ok(vm.new_string(&text::time(time, precision)))
            }),
            ("until", 1, |vm, call| until(vm, call, false)),
            ("with", 1, |vm, call| {
                let time = this(vm, call)?;
                let object = fields::partial(vm, call.arg(vm, 0))?;
                let input = fields::prepare_time(vm, object)?;
                let overflow = overflow_in(vm, call.arg(vm, 1))?;
                let time = input.time_over(time, overflow).or_throw(vm)?;
                Ok(create(vm, Object::PlainTime(time)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_plain_time_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<Time> {
    receiver(vm, call, |object| match object {
        Object::PlainTime(time) => Some(*time),
        _ => None,
    })
}

/// `ToTemporalTime`
pub fn to_time(vm: &mut Vm, value: Value, options: Value) -> JsResult<Time> {
    let known = match slots(vm, value) {
        Some(Object::PlainTime(time)) => Some(*time),
        Some(Object::PlainDateTime(shown, _)) => Some(shown.time),
        Some(Object::ZonedDateTime(zoned)) => Some(zoned.local().time),
        _ => None,
    };
    let time = match (known, value) {
        (Some(time), _) => time,
        (None, Value::Object(object)) => {
            let input = fields::prepare_time(vm, object)?;
            let overflow = overflow_in(vm, options)?;
            return input.time(overflow).or_throw(vm);
        }
        _ => {
            let text = text_in(vm, value)?;
            let parsed = parse::Parsed::new(&text, &[parse::Goal::Time]).or_throw(vm)?;
            parsed.time.unwrap_or_default()
        }
    };
    overflow_in(vm, options)?;
    Ok(time)
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let time = this(vm, call)?;
    let other = to_time(vm, call.arg(vm, 0), Value::Undefined)?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::Time, smallest: Unit::Nanosecond, largest: Unit::Hour };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    let found = relative::between_instants(time.0.into(), other.0.into(), &rounding);
    difference(vm, found, rounding.largest, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let time = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let (_, time) = Time::balance(i128::from(time.0) + duration.internal().time);
    Ok(create(vm, Object::PlainTime(time)))
}
