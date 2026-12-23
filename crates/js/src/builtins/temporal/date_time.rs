//! `Temporal.PlainDateTime`

use super::options::{Differences, Group};
use super::*;
use crate::temporal::text::Precision;
use crate::temporal::{relative, round, zone};

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "PlainDateTime", 3, |vm, call| {
        vm.require_new(call, "Temporal.PlainDateTime")?;
        let [year, month, day] = date::date_arguments(vm, call)?;
        let parts = whole_arguments(vm, call, 3)?;
        let calendar = calendar_argument(vm, call.arg(vm, 9))?;
        let date = IsoDate::valid(year, month, day).or_throw(vm)?;
        let shown = Time::regulate(parts, Overflow::Reject).and_then(|time| date.at(time).check());
        let shown = shown.or_throw(vm)?;
        construct(vm, call, Object::PlainDateTime(shown, calendar))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let (one, _) = to_date_time(vm, call.arg(vm, 0), Value::Undefined)?;
                let (two, _) = to_date_time(vm, call.arg(vm, 1), Value::Undefined)?;
                Ok(ordering(one.cmp(&two)))
            }),
            ("from", 1, |vm, call| {
                let (shown, calendar) = to_date_time(vm, call.arg(vm, 0), call.arg(vm, 1))?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
        ],
    );
    full_date_getters!(vm, prototype, this_date);
    time_getters!(vm, prototype, this_time);
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let own = this(vm, call)?;
                Ok((own == to_date_time(vm, call.arg(vm, 0), Value::Undefined)?).into())
            }),
            ("round", 1, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let (unit, increment, mode) = options::round_to(vm, call.arg(vm, 0), Group::DayOrTime)?;
                let limit = unit.per_larger();
                options::check_increment(vm, increment, limit.unwrap_or(1), limit.is_none())?;
                let shown = shown.rounded(increment * unit.nanoseconds(), mode).or_throw(vm)?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let text = text::date_time(shown, Precision::Auto);
                Ok(vm.new_string(&(text + &text::calendar(calendar, ShowCalendar::Auto))))
            }),
            ("toLocaleString", 0, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::PlainDateTime(shown, calendar))
            }),
            ("toPlainDate", 0, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                Ok(create(vm, Object::PlainDate(shown.date, calendar)))
            }),
            ("toPlainTime", 0, |vm, call| {
                let time = this_time(vm, call)?;
                Ok(create(vm, Object::PlainTime(time)))
            }),
            ("toString", 0, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let show = options::show_calendar(vm, &options)?;
                let digits = options::digits(vm, &options)?;
                let mode = options::rounding_mode(vm, &options, round::RoundingMode::Trunc)?;
                let smallest = options::unit(vm, &options, "smallestUnit")?;
                let (precision, multiple) = options::precision(vm, smallest, digits)?;
                let shown = shown.rounded(multiple, mode).or_throw(vm)?;
                Ok(vm.new_string(&(text::date_time(shown, precision) + &text::calendar(calendar, show))))
            }),
            ("toZonedDateTime", 1, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let zone = fields::to_zone(vm, call.arg(vm, 0))?;
                let options = Options::new(vm, call.arg(vm, 1))?;
                let choice = options::disambiguation(vm, &options)?;
                let time = zone::moment(&zone, shown, choice).or_throw(vm)?;
                Ok(create(vm, Object::ZonedDateTime(ZonedDateTime { time, zone, calendar })))
            }),
            ("until", 1, |vm, call| until(vm, call, false)),
            ("with", 1, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let object = fields::partial(vm, call.arg(vm, 0))?;
                let input =
                    fields::prepare(vm, object, calendar, fields::DATE_TIME, fields::Need::AtLeastOne)?;
                let overflow = overflow_in(vm, call.arg(vm, 1))?;
                let shown = with(shown, calendar, input, overflow).and_then(IsoDateTime::check);
                let shown = shown.or_throw(vm)?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
            ("withCalendar", 1, |vm, call| {
                let (shown, _) = this(vm, call)?;
                let calendar = fields::to_calendar(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
            ("withPlainTime", 0, |vm, call| {
                let (shown, calendar) = this(vm, call)?;
                let time = match call.arg(vm, 0) {
                    Value::Undefined => Time::MIDNIGHT,
                    value => time::to_time(vm, value, Value::Undefined)?,
                };
                let shown = shown.date.at(time).check().or_throw(vm)?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_plain_date_time_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<(IsoDateTime, Calendar)> {
    receiver(vm, call, |object| match object {
        Object::PlainDateTime(shown, calendar) => Some((*shown, *calendar)),
        _ => None,
    })
}

fn this_date(vm: &mut Vm, call: &Call) -> JsResult<(IsoDate, Calendar)> {
    this(vm, call).map(|(shown, calendar)| (shown.date, calendar))
}

fn this_time(vm: &mut Vm, call: &Call) -> JsResult<Time> {
    this(vm, call).map(|(shown, _)| shown.time)
}

/// A date and time with some parts replaced.
pub fn with(
    shown: IsoDateTime,
    calendar: Calendar,
    input: fields::Input,
    overflow: Overflow,
) -> Out<IsoDateTime> {
    let time = input.time_over(shown.time, overflow);
    let date = calendar.date(&calendar.fields(shown.date).merged(input.date), overflow)?;
    Ok(date.at(time?))
}

/// `ToTemporalDateTime`
fn to_date_time(vm: &mut Vm, value: Value, options: Value) -> JsResult<(IsoDateTime, Calendar)> {
    let known = match slots(vm, value) {
        Some(Object::PlainDateTime(shown, calendar)) => Some((*shown, *calendar)),
        Some(Object::PlainDate(date, calendar)) => Some((date.at(Time::MIDNIGHT), *calendar)),
        Some(Object::ZonedDateTime(zoned)) => Some((zoned.local(), zoned.calendar)),
        _ => None,
    };
    let (shown, calendar) = if let Some(known) = known {
        overflow_in(vm, options)?;
        known
    } else if let Value::Object(object) = value {
        let calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::DATE_TIME, fields::Need::Nothing)?;
        let overflow = overflow_in(vm, options)?;
        let date = calendar.date(&input.date, overflow).or_throw(vm)?;
        (date.at(input.time(overflow).or_throw(vm)?), calendar)
    } else {
        let (parsed, calendar) = parse_text(vm, value, parse::Goal::DateTime)?;
        overflow_in(vm, options)?;
        (parsed.date().at(parsed.time.unwrap_or_default()), calendar)
    };
    Ok((shown.check().or_throw(vm)?, calendar))
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let (shown, calendar) = this(vm, call)?;
    let (other, other_calendar) = to_date_time(vm, call.arg(vm, 0), Value::Undefined)?;
    require_same_calendar(vm, calendar, other_calendar)?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::All, smallest: Unit::Nanosecond, largest: Unit::Day };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    let found = relative::between_plain(shown, other, calendar, &rounding);
    difference(vm, found, rounding.largest, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let (shown, calendar) = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let overflow = overflow_in(vm, call.arg(vm, 1))?;
    let shown = relative::add_to_plain(shown, calendar, &duration, overflow).or_throw(vm)?;
    Ok(create(vm, Object::PlainDateTime(shown, calendar)))
}
