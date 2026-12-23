//! `Temporal.PlainDate`

use super::options::{Differences, Group};
use super::*;
use crate::temporal::{Disambiguation, relative, zone};

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "PlainDate", 3, |vm, call| {
        vm.require_new(call, "Temporal.PlainDate")?;
        let [year, month, day] = date_arguments(vm, call)?;
        let calendar = calendar_argument(vm, call.arg(vm, 3))?;
        let date = IsoDate::valid(year, month, day).and_then(IsoDate::check).or_throw(vm)?;
        construct(vm, call, Object::PlainDate(date, calendar))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let (one, _) = to_date(vm, call.arg(vm, 0), Value::Undefined)?;
                let (two, _) = to_date(vm, call.arg(vm, 1), Value::Undefined)?;
                Ok(ordering(one.cmp(&two)))
            }),
            ("from", 1, |vm, call| {
                let (date, calendar) = to_date(vm, call.arg(vm, 0), call.arg(vm, 1))?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
        ],
    );
    full_date_getters!(vm, prototype, this);
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let own = this(vm, call)?;
                Ok((own == to_date(vm, call.arg(vm, 0), Value::Undefined)?).into())
            }),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                Ok(vm.new_string(&(text::date(date) + &text::calendar(calendar, ShowCalendar::Auto))))
            }),
            ("toLocaleString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::PlainDate(date, calendar))
            }),
            ("toPlainDateTime", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let time = match call.arg(vm, 0) {
                    Value::Undefined => Time::MIDNIGHT,
                    value => time::to_time(vm, value, Value::Undefined)?,
                };
                let shown = date.at(time).check().or_throw(vm)?;
                Ok(create(vm, Object::PlainDateTime(shown, calendar)))
            }),
            ("toPlainMonthDay", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let fields = Fields { year: None, ..calendar.fields(date) };
                let date = calendar.month_day(&fields, Overflow::Constrain).or_throw(vm)?;
                Ok(create(vm, Object::PlainMonthDay(date, calendar)))
            }),
            ("toPlainYearMonth", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let date = calendar.year_month(&calendar.fields(date), Overflow::Constrain).or_throw(vm)?;
                Ok(create(vm, Object::PlainYearMonth(date, calendar)))
            }),
            ("toString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let show = options::show_calendar(vm, &options)?;
                Ok(vm.new_string(&(text::date(date) + &text::calendar(calendar, show))))
            }),
            ("toZonedDateTime", 1, to_zoned),
            ("until", 1, |vm, call| until(vm, call, false)),
            ("with", 1, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let object = fields::partial(vm, call.arg(vm, 0))?;
                let input = fields::prepare(vm, object, calendar, fields::DATE, fields::Need::AtLeastOne)?;
                let fields = calendar.fields(date).merged(input.date);
                let overflow = overflow_in(vm, call.arg(vm, 1))?;
                let date = calendar.date(&fields, overflow).or_throw(vm)?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
            ("withCalendar", 1, |vm, call| {
                let (date, _) = this(vm, call)?;
                let calendar = fields::to_calendar(vm, call.arg(vm, 0))?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_plain_date_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<(IsoDate, Calendar)> {
    receiver(vm, call, |object| match object {
        Object::PlainDate(date, calendar) => Some((*date, *calendar)),
        _ => None,
    })
}

/// The year, month and day that a constructor needs.
pub fn date_arguments(vm: &mut Vm, call: &Call) -> JsResult<[f64; 3]> {
    let mut numbers = [0.0; 3];
    for (index, number) in numbers.iter_mut().enumerate() {
        *number = to_whole(vm, call.arg(vm, index))?;
    }
    Ok(numbers)
}

/// `ToTemporalDate`
pub fn to_date(vm: &mut Vm, value: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    let known = match slots(vm, value) {
        Some(Object::PlainDate(date, calendar)) => Some((*date, *calendar)),
        Some(Object::PlainDateTime(shown, calendar)) => Some((shown.date, *calendar)),
        Some(Object::ZonedDateTime(zoned)) => Some((zoned.local().date, zoned.calendar)),
        _ => None,
    };
    if let Some(known) = known {
        overflow_in(vm, options)?;
        return Ok(known);
    }
    if let Value::Object(object) = value {
        let calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::DATE, fields::Need::Nothing)?;
        let overflow = overflow_in(vm, options)?;
        return Ok((calendar.date(&input.date, overflow).or_throw(vm)?, calendar));
    }
    let (parsed, calendar) = parse_text(vm, value, parse::Goal::DateTime)?;
    overflow_in(vm, options)?;
    Ok((parsed.date().check().or_throw(vm)?, calendar))
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let (date, calendar) = this(vm, call)?;
    let (other, other_calendar) = to_date(vm, call.arg(vm, 0), Value::Undefined)?;
    require_same_calendar(vm, calendar, other_calendar)?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::Date, smallest: Unit::Day, largest: Unit::Day };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    let found = if date == other {
        Ok(InternalDuration::default())
    } else {
        relative::between_dates(date, other, calendar, &rounding)
    };
    difference(vm, found, Unit::Day, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let (date, calendar) = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let overflow = overflow_in(vm, call.arg(vm, 1))?;
    let date = calendar.add(date, duration.date_only(), overflow).or_throw(vm)?;
    Ok(create(vm, Object::PlainDate(date, calendar)))
}

fn to_zoned(vm: &mut Vm, call: &Call) -> JsResult {
    let (date, calendar) = this(vm, call)?;
    let item = call.arg(vm, 0);
    let (mut zone, mut time, mut may_have_time) = (item, Value::Undefined, false);
    if let Value::Object(object) = item {
        let key = vm.heap.intern(&JsString::from("timeZone"));
        let found = vm.get(object, key)?;
        if !found.is_undefined() {
            (zone, may_have_time) = (found, true);
        }
    }
    let zone = fields::to_zone(vm, zone)?;
    if let Value::Object(object) = item
        && may_have_time
    {
        let key = vm.heap.intern(&JsString::from("plainTime"));
        time = vm.get(object, key)?;
        vm.keep(time);
    }
    let time = if time.is_undefined() {
        zone::start_of_day(&zone, date)
    } else {
        let shown = date.at(time::to_time(vm, time, Value::Undefined)?);
        shown.check().and_then(|shown| zone::moment(&zone, shown, Disambiguation::Compatible))
    };
    let time = time.or_throw(vm)?;
    Ok(create(vm, Object::ZonedDateTime(ZonedDateTime { time, zone, calendar })))
}
