//! `Intl.DateTimeFormat` and the methods of dates that use it.

use super::*;
use crate::builtins::date::time_clip;
use crate::intl::Choice;
use crate::intl::date::{DateTimeFormat, Digits, HourCycle, Month, Setup, Shown, Style, Text, ZoneName};
use crate::intl::locale::{CALENDARS, Request, hour_letters, maximize};
use crate::intl::number::text_of;
use crate::intl::zone::Zone;
use crate::temporal::Object;
use crate::temporal::iso::Time;

/// Which fields a format is for, and which it has if none is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::builtins) enum Purpose {
    /// Any fields, and a date by default.
    Any,
    /// Any fields, and a date and a time by default.
    Both,
    Date,
    Time,
    /// Like `Both`, and with the time zone.
    Zoned,
}

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "DateTimeFormat", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.getter(prototype, "format", |vm, call| {
        let format = unwrap(vm, call.this(), |i| i.intl_date_time_format_prototype)?;
        this_format(vm, format)?;
        bound_function(vm, format, 1, |vm, call| {
            let format = this_format(vm, call.capture(vm, 0))?;
            let (format, time) = formattable_or_now(vm, &format, call.arg(vm, 0))?;
            Ok(vm.new_string(&text_of(&format.format(time))))
        })
    });
    vm.methods(
        prototype,
        &[
            ("formatRange", 2, |vm, call| {
                let parts = range(vm, call)?;
                Ok(vm.new_string(&text_of(parts.iter().map(|(part, _)| part))))
            }),
            ("formatRangeToParts", 2, |vm, call| {
                let parts = range(vm, call)?;
                Ok(source_parts(vm, parts))
            }),
            ("formatToParts", 1, |vm, call| {
                let format = this_format(vm, call.this())?;
                let (format, time) = formattable_or_now(vm, &format, call.arg(vm, 0))?;
                Ok(parts_array(vm, format.format(time)))
            }),
            ("resolvedOptions", 0, resolved_options),
        ],
    );
    vm.intrinsics_mut().intl_date_time_format_prototype = prototype;
}

fn this_format(vm: &mut Vm, value: Value) -> JsResult<Rc<DateTimeFormat>> {
    let found = slots(vm, value, |service| match service {
        Service::DateTimeFormat(format) => Some(format),
        _ => None,
    });
    match found {
        Some(format) => Ok(format),
        None => vm.wrong_receiver("Intl.DateTimeFormat.prototype method", value),
    }
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let prototype = prototype_of(vm, call, |i| i.intl_date_time_format_prototype)?;
    let format = create(vm, call.arg(vm, 0), call.arg(vm, 1), Purpose::Any, None)?;
    let object = vm.heap.new_object(Some(prototype), new_object(Service::DateTimeFormat(format)));
    chain(vm, call, prototype, object)
}

/// `CreateDateTimeFormat`. If a time zone is given, the options must not have one.
fn create(
    vm: &mut Vm,
    locales: Value,
    options: Value,
    purpose: Purpose,
    own_zone: Option<&Zone>,
) -> JsResult<Rc<DateTimeFormat>> {
    let mut requested = locale_list(vm, locales)?;
    let options = Options::coerce(vm, options)?;
    read_matcher(vm, &options)?;
    let calendar = value_option(vm, &options, "calendar")?;
    let numbering_system = value_option(vm, &options, "numberingSystem")?;
    let hour12 = options.boolean(vm, "hour12")?;
    let hour_cycle = options.choice::<HourCycle>(vm, "hourCycle")?.map(|cycle| cycle.name().to_owned());
    if hour12.is_some() {
        requested.iter_mut().for_each(|locale| crate::intl::locale::remove_keyword(locale, "hc"));
    }
    let text = |text: &str| Some(text.to_owned());
    let requests = [
        Request {
            key: "ca",
            option: calendar,
            supported: &|data| {
                let usual = crate::intl::locale::canonicalize(data)
                    .and_then(|locale| crate::intl::locale::calendars(&locale).into_iter().next())
                    .unwrap_or_else(|| "gregory".to_owned());
                let others = CALENDARS.iter().filter(|name| **name != usual).copied().map(text);
                [text(&usual)].into_iter().chain(others).collect()
            },
        },
        Request {
            key: "hc",
            option: hour_cycle.filter(|_| hour12.is_none()),
            supported: &|_| {
                [None].into_iter().chain(HourCycle::ALL.iter().map(|cycle| text(cycle.name()))).collect()
            },
        },
        number::numbering_request(numbering_system),
    ];
    let resolved = resolve(vm, &requested, &requests);
    let wanted = resolved.values[1].as_deref();
    let wanted = HourCycle::ALL.iter().copied().find(|cycle| Some(cycle.name()) == wanted);
    let hour_cycle = match hour12 {
        None => wanted.unwrap_or_else(|| usual_hour_cycle(&resolved.locale, None)),
        is_half_day => usual_hour_cycle(&resolved.locale, is_half_day),
    };
    let zone = match options.string(vm, "timeZone")? {
        None => own_zone.cloned().unwrap_or_else(|| (*local_zone(vm)).clone()),
        Some(_) if own_zone.is_some() => {
            return vm.throw_type("The time zone is that of the date and cannot be set");
        }
        Some(name) => match Zone::parse(&name) {
            Some(zone) => zone,
            None => return vm.throw_range(&format!("Invalid time zone specified: {name}")),
        },
    };

    let mut fields = read_fields(vm, &options)?;
    if let Some(matcher) = options.string(vm, "formatMatcher")?
        && !matches!(matcher.as_str(), "basic" | "best fit")
    {
        return vm.throw_range(&format!("Value {matcher} out of range for option formatMatcher"));
    }
    let date_style = options.choice::<Style>(vm, "dateStyle")?;
    let time_style = options.choice::<Style>(vm, "timeStyle")?;
    let asked = fields.clone();
    if date_style.is_some() || time_style.is_some() {
        if !fields.is_empty() {
            return vm.throw_type("dateStyle and timeStyle cannot be used with options for single fields");
        }
        if purpose == Purpose::Date && time_style.is_some() {
            return vm.throw_type("Invalid option : timeStyle");
        }
        if purpose == Purpose::Time && date_style.is_some() {
            return vm.throw_type("Invalid option : dateStyle");
        }
    } else {
        let wants = |letters: &str| fields.iter().any(|(c, _)| letters.contains(*c));
        let has_date = purpose != Purpose::Time && wants("EyMd");
        let has_time = purpose != Purpose::Date && wants("BjmsS");
        if !has_date && !has_time {
            if purpose != Purpose::Time {
                fields.extend([('y', 1), ('M', 1), ('d', 1)]);
            }
            if matches!(purpose, Purpose::Time | Purpose::Both | Purpose::Zoned) {
                fields.extend([('j', 1), ('m', 1), ('s', 1)]);
            }
            if purpose == Purpose::Zoned && !fields.iter().any(|(c, _)| "zOv".contains(*c)) {
                fields.push(('z', 1));
            }
        }
    }
    Ok(Rc::new(DateTimeFormat::new(Setup {
        locale: resolved.locale,
        data: resolved.data,
        calendar: resolved.values[0].clone().unwrap_or_default(),
        numbering_system: resolved.values[2].clone().unwrap_or_default(),
        zone,
        hour_cycle,
        date_style,
        time_style,
        asked,
        fields,
        is_plain: false,
    })))
}

/// Reads the options for fields. They are returned as the letters of
/// patterns, with "j" for hours in the locale's way.
fn read_fields(vm: &mut Vm, options: &Options) -> JsResult<Vec<(char, usize)>> {
    let mut fields = Vec::new();
    let text = |text: Text| match text {
        Text::Narrow => 5,
        Text::Short => 3,
        Text::Long => 4,
    };
    let digits = |digits: Digits| if digits == Digits::TwoDigit { 2 } else { 1 };
    let mut add = |c: char, length: Option<usize>| fields.extend(length.map(|length| (c, length)));
    add('E', options.choice(vm, "weekday")?.map(text));
    add('G', options.choice(vm, "era")?.map(text));
    add('y', options.choice(vm, "year")?.map(digits));
    add(
        'M',
        options.choice(vm, "month")?.map(|month| match month {
            Month::Numeric => 1,
            Month::TwoDigit => 2,
            Month::Short => 3,
            Month::Long => 4,
            Month::Narrow => 5,
        }),
    );
    add('d', options.choice(vm, "day")?.map(digits));
    add('B', options.choice(vm, "dayPeriod")?.map(text));
    add('j', options.choice(vm, "hour")?.map(digits));
    add('m', options.choice(vm, "minute")?.map(digits));
    add('s', options.choice(vm, "second")?.map(digits));
    add('S', options.number(vm, "fractionalSecondDigits", 1, 3)?);
    let zone = options.choice(vm, "timeZoneName")?.map(|name| match name {
        ZoneName::Short => ('z', 1),
        ZoneName::Long => ('z', 4),
        ZoneName::ShortOffset => ('O', 1),
        ZoneName::LongOffset => ('O', 4),
        ZoneName::ShortGeneric => ('v', 1),
        ZoneName::LongGeneric => ('v', 4),
    });
    fields.extend(zone);
    Ok(fields)
}

/// The cycle that is usual in a locale, among all or among those with 12 or 24 hours.
fn usual_hour_cycle(locale: &str, is_half_day: Option<bool>) -> HourCycle {
    let Some(mut locale) = crate::intl::locale::canonicalize(locale) else { return HourCycle::H23 };
    let usual = hour_letters(&locale).first().copied();
    maximize(&mut locale);
    let is_japan = locale.tag.id.region.is_some_and(|region| region.as_str() == "JP");
    if is_half_day.unwrap_or(matches!(usual, Some('h' | 'K'))) {
        if is_japan { HourCycle::H11 } else { HourCycle::H12 }
    } else {
        HourCycle::H23
    }
}

/// The time zone of the host.
pub(in crate::builtins) fn local_zone(vm: &mut Vm) -> Rc<Zone> {
    if let Some(zone) = &vm.intl.zone {
        return Rc::clone(zone);
    }
    let zone = match Zone::parse(&vm.hooks.time_zone()) {
        // Hosts often have old names in their settings.
        Some(Zone::Named(name, _)) => Zone::parse(&name.primary),
        zone => zone,
    };
    let zone = Rc::new(zone.unwrap_or(Zone::Fixed(0)));
    vm.intl.zone = Some(Rc::clone(&zone));
    zone
}

/// What a zone is called in the locale of the host.
pub(in crate::builtins) fn zone_name(vm: &mut Vm, zone: &Zone, time: f64) -> String {
    use crate::intl::zone_name::{Names, Style};
    let locale = crate::intl::locale::data_locale(&default_locale(vm));
    let symbols = crate::intl::number::Symbols::new(&locale, "latn");
    Names::new(&locale, &symbols).get(zone, time, Style::Specific, true)
}

fn clip(vm: &mut Vm, time: f64) -> JsResult<f64> {
    let time = time_clip(time);
    if time.is_nan() { vm.throw_range("Invalid time value") } else { Ok(time) }
}

/// Something to format: a time, or an object of `Temporal`.
#[derive(Clone)]
enum Formattable {
    Time(f64),
    Object(Object),
}

/// `ToDateTimeFormattable`
fn formattable(vm: &mut Vm, value: Value) -> JsResult<Formattable> {
    match temporal::slots(vm, value) {
        None | Some(Object::Duration(_)) => vm.to_number(value).map(Formattable::Time),
        Some(object) => Ok(Formattable::Object(object.clone())),
    }
}

fn formattable_or_now(
    vm: &mut Vm,
    format: &Rc<DateTimeFormat>,
    value: Value,
) -> JsResult<(Rc<DateTimeFormat>, f64)> {
    let what = if value.is_undefined() {
        Formattable::Time(vm.hooks.now().floor())
    } else {
        formattable(vm, value)?
    };
    time_to_format(vm, format, &what)
}

/// `HandleDateTimeValue`: the format for something, and its time in milliseconds.
fn time_to_format(
    vm: &mut Vm,
    format: &Rc<DateTimeFormat>,
    what: &Formattable,
) -> JsResult<(Rc<DateTimeFormat>, f64)> {
    let object = match what {
        Formattable::Time(time) => return Ok((Rc::clone(format), clip(vm, *time)?)),
        Formattable::Object(object) => object,
    };
    let (shown, time, calendar) = match object {
        Object::Instant(time) => (Shown::Instant, *time, None),
        Object::PlainDate(date, calendar) => (Shown::Date, date.at(Time::NOON).epoch(), Some(*calendar)),
        Object::PlainTime(time) => (Shown::Time, time.0.into(), None),
        Object::PlainDateTime(shown, calendar) => (Shown::DateTime, shown.epoch(), Some(*calendar)),
        Object::PlainYearMonth(date, calendar) => {
            (Shown::YearMonth, date.at(Time::NOON).epoch(), Some(*calendar))
        }
        Object::PlainMonthDay(date, calendar) => {
            (Shown::MonthDay, date.at(Time::NOON).epoch(), Some(*calendar))
        }
        Object::ZonedDateTime(_) | Object::Duration(_) => {
            return vm.throw_type("Dates with a time zone can only be formatted with their toLocaleString");
        }
    };
    // Months of different calendars do not start on the same day, not even those of ISO 8601.
    let is_full = !matches!(shown, Shown::YearMonth | Shown::MonthDay);
    if let Some(calendar) = calendar
        && calendar.name() != format.setup.calendar
        && !(is_full && calendar.is_iso())
    {
        let (own, other) = (&format.setup.calendar, calendar.name());
        return vm.throw_range(&format!("A date in the calendar {other} cannot be formatted in {own}"));
    }
    match format.variant(shown) {
        Some(format) => Ok((Rc::clone(format), time.div_euclid(1_000_000) as f64)),
        None => vm.throw_type("The value has none of the fields that the format shows"),
    }
}

fn range(vm: &mut Vm, call: &Call) -> JsResult<Vec<(Part, Source)>> {
    let format = this_format(vm, call.this())?;
    let (start, end) = (call.arg(vm, 0), call.arg(vm, 1));
    if start.is_undefined() || end.is_undefined() {
        return vm.throw_type("start and end of a range are required");
    }
    let start = formattable(vm, start)?;
    let end = formattable(vm, end)?;
    let is_same_kind = match (&start, &end) {
        (Formattable::Object(start), Formattable::Object(end)) => {
            std::mem::discriminant(start) == std::mem::discriminant(end)
        }
        (Formattable::Time(_), Formattable::Time(_)) => true,
        _ => false,
    };
    if !is_same_kind {
        return vm.throw_type("start and end of a range must be of the same kind");
    }
    let (own, start) = time_to_format(vm, &format, &start)?;
    let (_, end) = time_to_format(vm, &format, &end)?;
    Ok(own.ranges().format(&own, start, end))
}

fn resolved_options(vm: &mut Vm, call: &Call) -> JsResult {
    let format = unwrap(vm, call.this(), |i| i.intl_date_time_format_prototype)?;
    let format = this_format(vm, format)?;
    let mut out = Properties::new(vm);
    let setup = &format.setup;
    out.text("locale", &setup.locale);
    out.text("calendar", &setup.calendar);
    out.text("numberingSystem", &setup.numbering_system);
    out.text("timeZone", &setup.zone.identifier());
    if let Some(cycle) = format.hour_cycle() {
        out.text("hourCycle", cycle.name());
        out.value("hour12", cycle.is_half_day().into());
    }
    if setup.date_style.is_none() && setup.time_style.is_none() {
        let (fields, fraction) = format.resolved_fields();
        let order = [
            "weekday",
            "era",
            "year",
            "month",
            "day",
            "dayPeriod",
            "hour",
            "minute",
            "second",
            "fractionalSecondDigits",
            "timeZoneName",
        ];
        for name in order {
            if name == "fractionalSecondDigits" && fraction > 0 {
                out.value(name, Value::Number(fraction as f64));
            }
            if let Some((_, value)) = fields.iter().find(|(field, _)| *field == name) {
                out.text(name, value);
            }
        }
    }
    for (name, style) in [("dateStyle", setup.date_style), ("timeStyle", setup.time_style)] {
        if let Some(style) = style {
            out.text(name, style.name());
        }
    }
    Ok(out.finish())
}

/// What the `toLocale…String` methods of a date give.
pub(in crate::builtins) fn date_to_locale_string(
    vm: &mut Vm,
    call: &Call,
    time: f64,
    purpose: Purpose,
) -> JsResult {
    let format = format_for(vm, call, purpose)?;
    Ok(vm.new_string(&text_of(&format.format(time))))
}

/// The format for the arguments of a `toLocale…String` method.
fn format_for(vm: &mut Vm, call: &Call, purpose: Purpose) -> JsResult<Rc<DateTimeFormat>> {
    let (locales, options) = (call.arg(vm, 0), call.arg(vm, 1));
    let is_usual = locales.is_undefined() && options.is_undefined();
    let format = match &vm.intl.date_formats[purpose as usize] {
        Some(format) if is_usual => Rc::clone(format),
        _ => create(vm, locales, options, purpose, None)?,
    };
    if is_usual {
        vm.intl.date_formats[purpose as usize] = Some(Rc::clone(&format));
    }
    Ok(format)
}

/// What `toLocaleString` gives for the objects of `Temporal`.
pub(in crate::builtins) fn temporal_to_locale_string(vm: &mut Vm, call: &Call, object: Object) -> JsResult {
    if let Object::ZonedDateTime(zoned) = &object {
        let (locales, options) = (call.arg(vm, 0), call.arg(vm, 1));
        let format = create(vm, locales, options, Purpose::Zoned, Some(&zoned.zone))?;
        let calendar = zoned.calendar;
        if !calendar.is_iso() && calendar.name() != format.setup.calendar {
            let (own, other) = (&format.setup.calendar, calendar.name());
            return vm.throw_range(&format!("A date in the calendar {other} cannot be formatted in {own}"));
        }
        let time = zoned.time.div_euclid(1_000_000) as f64;
        return Ok(vm.new_string(&text_of(&format.format(time))));
    }
    let purpose = match object {
        Object::PlainTime(_) => Purpose::Time,
        Object::PlainDate(..) | Object::PlainYearMonth(..) | Object::PlainMonthDay(..) => Purpose::Date,
        _ => Purpose::Both,
    };
    let format = format_for(vm, call, purpose)?;
    let (format, time) = time_to_format(vm, &format, &Formattable::Object(object))?;
    Ok(vm.new_string(&text_of(&format.format(time))))
}
