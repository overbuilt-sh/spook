//! `Temporal.PlainYearMonth`

use super::options::{Differences, Group};
use super::*;
use crate::temporal::duration::DateDuration;
use crate::temporal::relative;

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "PlainYearMonth", 2, |vm, call| {
        vm.require_new(call, "Temporal.PlainYearMonth")?;
        let year = to_whole(vm, call.arg(vm, 0))?;
        let month = to_whole(vm, call.arg(vm, 1))?;
        let calendar = calendar_argument(vm, call.arg(vm, 2))?;
        let day = match call.arg(vm, 3) {
            Value::Undefined => 1.0,
            value => to_whole(vm, value)?,
        };
        let date = IsoDate::valid(year, month, day).and_then(IsoDate::check_month).or_throw(vm)?;
        construct(vm, call, Object::PlainYearMonth(date, calendar))
    });
    vm.methods(
        constructor,
        &[
            ("compare", 2, |vm, call| {
                let (one, _) = to_year_month(vm, call.arg(vm, 0), Value::Undefined)?;
                let (two, _) = to_year_month(vm, call.arg(vm, 1), Value::Undefined)?;
                Ok(ordering(one.cmp(&two)))
            }),
            ("from", 1, |vm, call| {
                let (date, calendar) = to_year_month(vm, call.arg(vm, 0), call.arg(vm, 1))?;
                Ok(create(vm, Object::PlainYearMonth(date, calendar)))
            }),
        ],
    );
    date_getters!(
        vm, prototype, this,
        "calendarId" CalendarId, "era" Era, "eraYear" EraYear, "year" Year, "month" Month,
        "monthCode" MonthCode, "daysInMonth" DaysInMonth, "daysInYear" DaysInYear,
        "monthsInYear" MonthsInYear, "inLeapYear" InLeapYear,
    );
    vm.methods(
        prototype,
        &[
            ("add", 1, |vm, call| add(vm, call, false)),
            ("equals", 1, |vm, call| {
                let own = this(vm, call)?;
                Ok((own == to_year_month(vm, call.arg(vm, 0), Value::Undefined)?).into())
            }),
            ("since", 1, |vm, call| until(vm, call, true)),
            ("subtract", 1, |vm, call| add(vm, call, true)),
            ("toJSON", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                Ok(vm.new_string(&text::year_month(date, calendar, ShowCalendar::Auto)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::PlainYearMonth(date, calendar))
            }),
            ("toPlainDate", 1, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let Value::Object(object) = call.arg(vm, 0) else {
                    return vm.throw_type("Expected an object with a day");
                };
                let input = fields::prepare(vm, object, calendar, fields::DAY, fields::Need::Nothing)?;
                let fields = Fields { day: input.date.day, ..calendar.fields(date) };
                let date = calendar.date(&fields, Overflow::Constrain).or_throw(vm)?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
            ("toString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let show = options::show_calendar(vm, &options)?;
                Ok(vm.new_string(&text::year_month(date, calendar, show)))
            }),
            ("until", 1, |vm, call| until(vm, call, false)),
            ("with", 1, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let object = fields::partial(vm, call.arg(vm, 0))?;
                let need = fields::Need::AtLeastOne;
                let input = fields::prepare(vm, object, calendar, fields::YEAR_MONTH, need)?;
                let fields = calendar.fields(date).merged(input.date);
                let overflow = overflow_in(vm, call.arg(vm, 1))?;
                let date = calendar.year_month(&fields, overflow).or_throw(vm)?;
                Ok(create(vm, Object::PlainYearMonth(date, calendar)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_plain_year_month_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<(IsoDate, Calendar)> {
    receiver(vm, call, |object| match object {
        Object::PlainYearMonth(date, calendar) => Some((*date, *calendar)),
        _ => None,
    })
}

/// `ToTemporalYearMonth`
fn to_year_month(vm: &mut Vm, value: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    if let Some(Object::PlainYearMonth(date, calendar)) = slots(vm, value) {
        let known = (*date, *calendar);
        overflow_in(vm, options)?;
        return Ok(known);
    }
    if let Value::Object(object) = value {
        let calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::YEAR_MONTH, fields::Need::Nothing)?;
        let overflow = overflow_in(vm, options)?;
        return Ok((calendar.year_month(&input.date, overflow).or_throw(vm)?, calendar));
    }
    let (parsed, calendar) = parse_text(vm, value, parse::Goal::YearMonth)?;
    overflow_in(vm, options)?;
    let date = parsed.date().check_month().or_throw(vm)?;
    let date = calendar.year_month(&calendar.fields(date), Overflow::Constrain);
    Ok((date.or_throw(vm)?, calendar))
}

/// The first day of the month in its calendar, which must be in range.
fn first_day(date: IsoDate, calendar: Calendar) -> Out<IsoDate> {
    let fields = Fields { day: Some(1.0), ..calendar.fields(date) };
    calendar.date(&fields, Overflow::Constrain)
}

fn until(vm: &mut Vm, call: &Call, is_since: bool) -> JsResult {
    let (date, calendar) = this(vm, call)?;
    let (other, other_calendar) = to_year_month(vm, call.arg(vm, 0), Value::Undefined)?;
    require_same_calendar(vm, calendar, other_calendar)?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    let kind = Differences { group: Group::Date, smallest: Unit::Month, largest: Unit::Year };
    let rounding = options::difference(vm, &options, &kind, is_since)?;
    let between = || {
        if date == other {
            return Ok(InternalDuration::default());
        }
        let (start, end) = (first_day(date, calendar)?, first_day(other, calendar)?);
        if rounding.smallest == Unit::Month && rounding.increment == 1 {
            let found = calendar.until(start, end, rounding.largest);
            return Ok(InternalDuration::from_date(DateDuration { weeks: 0, days: 0, ..found }));
        }
        relative::between_dates(start, end, calendar, &rounding)
    };
    difference(vm, between(), Unit::Day, is_since)
}

fn add(vm: &mut Vm, call: &Call, is_negative: bool) -> JsResult {
    let (date, calendar) = this(vm, call)?;
    let duration = duration_to_add(vm, call.arg(vm, 0), is_negative)?;
    let overflow = overflow_in(vm, call.arg(vm, 1))?;
    let InternalDuration { date: added, time } = duration.internal();
    if added.weeks != 0 || added.days != 0 || time != 0 {
        return vm.throw_range("Only years and months can be added to a month");
    }
    let date = first_day(date, calendar)
        .and_then(|first| calendar.add(first, added, overflow))
        .and_then(|date| calendar.year_month(&calendar.fields(date), overflow));
    let date = date.or_throw(vm)?;
    Ok(create(vm, Object::PlainYearMonth(date, calendar)))
}
