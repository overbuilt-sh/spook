//! `Temporal.PlainMonthDay`

use super::*;

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let (constructor, prototype) = interface(vm, temporal, "PlainMonthDay", 2, |vm, call| {
        vm.require_new(call, "Temporal.PlainMonthDay")?;
        let month = to_whole(vm, call.arg(vm, 0))?;
        let day = to_whole(vm, call.arg(vm, 1))?;
        let calendar = calendar_argument(vm, call.arg(vm, 2))?;
        let year = match call.arg(vm, 3) {
            Value::Undefined => 1972.0,
            value => to_whole(vm, value)?,
        };
        let date = IsoDate::valid(year, month, day).and_then(IsoDate::check).or_throw(vm)?;
        construct(vm, call, Object::PlainMonthDay(date, calendar))
    });
    vm.method(constructor, "from", 1, |vm, call| {
        let (date, calendar) = to_month_day(vm, call.arg(vm, 0), call.arg(vm, 1))?;
        Ok(create(vm, Object::PlainMonthDay(date, calendar)))
    });
    date_getters!(vm, prototype, this, "calendarId" CalendarId, "monthCode" MonthCode, "day" Day);
    vm.methods(
        prototype,
        &[
            ("equals", 1, |vm, call| {
                let own = this(vm, call)?;
                Ok((own == to_month_day(vm, call.arg(vm, 0), Value::Undefined)?).into())
            }),
            ("toJSON", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                Ok(vm.new_string(&text::month_day(date, calendar, ShowCalendar::Auto)))
            }),
            ("toLocaleString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                intl::temporal_to_locale_string(vm, call, Object::PlainMonthDay(date, calendar))
            }),
            ("toPlainDate", 1, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let Value::Object(object) = call.arg(vm, 0) else {
                    return vm.throw_type("Expected an object with a year");
                };
                let input = fields::prepare(vm, object, calendar, fields::YEAR, fields::Need::Nothing)?;
                let fields = own_fields(date, calendar).merged(input.date);
                let date = calendar.date(&fields, Overflow::Constrain).or_throw(vm)?;
                Ok(create(vm, Object::PlainDate(date, calendar)))
            }),
            ("toString", 0, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let options = Options::new(vm, call.arg(vm, 0))?;
                let show = options::show_calendar(vm, &options)?;
                Ok(vm.new_string(&text::month_day(date, calendar, show)))
            }),
            ("with", 1, |vm, call| {
                let (date, calendar) = this(vm, call)?;
                let object = fields::partial(vm, call.arg(vm, 0))?;
                let input = fields::prepare(vm, object, calendar, fields::DATE, fields::Need::AtLeastOne)?;
                let fields = own_fields(date, calendar).merged(input.date);
                let overflow = overflow_in(vm, call.arg(vm, 1))?;
                let date = calendar.month_day(&fields, overflow).or_throw(vm)?;
                Ok(create(vm, Object::PlainMonthDay(date, calendar)))
            }),
        ],
    );
    vm.intrinsics_mut().temporal_plain_month_day_prototype = prototype;
}

fn this(vm: &mut Vm, call: &Call) -> JsResult<(IsoDate, Calendar)> {
    receiver(vm, call, |object| match object {
        Object::PlainMonthDay(date, calendar) => Some((*date, *calendar)),
        _ => None,
    })
}

/// The month and the day, without the year that stands for all others.
fn own_fields(date: IsoDate, calendar: Calendar) -> Fields {
    Fields { year: None, ..calendar.fields(date) }
}

/// `ToTemporalMonthDay`
fn to_month_day(vm: &mut Vm, value: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    if let Some(Object::PlainMonthDay(date, calendar)) = slots(vm, value) {
        let known = (*date, *calendar);
        overflow_in(vm, options)?;
        return Ok(known);
    }
    if let Value::Object(object) = value {
        let calendar = fields::calendar_of(vm, object)?;
        let input = fields::prepare(vm, object, calendar, fields::DATE, fields::Need::Nothing)?;
        let overflow = overflow_in(vm, options)?;
        return Ok((calendar.month_day(&input.date, overflow).or_throw(vm)?, calendar));
    }
    let (parsed, calendar) = parse_text(vm, value, parse::Goal::MonthDay)?;
    overflow_in(vm, options)?;
    let mut date = parsed.date();
    if !calendar.is_iso() {
        date = date.check().or_throw(vm)?;
    }
    let date = calendar.month_day(&own_fields(date, calendar), Overflow::Constrain);
    Ok((date.or_throw(vm)?, calendar))
}
