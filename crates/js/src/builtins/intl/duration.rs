//! `Intl.DurationFormat`

use super::*;
use crate::intl::Choice;
use crate::intl::duration::{
    Display, Duration, DurationFormat, DurationStyle, UNITS, UnitDefaults, UnitOptions, UnitPart, UnitStyle,
    has_two_digit_hours, is_valid, styles_of,
};
use crate::intl::number::text_of;
use crate::temporal::Object;

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "DurationFormat", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("format", 1, |vm, call| {
                let parts = parts(vm, call)?;
                Ok(vm.new_string(&text_of(parts.iter().map(|(part, _)| part))))
            }),
            ("formatToParts", 1, |vm, call| {
                let parts = parts(vm, call)?;
                Ok(unit_parts(vm, parts))
            }),
            ("resolvedOptions", 0, resolved_options),
        ],
    );
    vm.intrinsics_mut().intl_duration_format_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.DurationFormat")?;
    let prototype = prototype_of(vm, call, |i| i.intl_duration_format_prototype)?;
    let format = create(vm, call.arg(vm, 0), call.arg(vm, 1))?;
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::DurationFormat(Rc::new(format)))).into())
}

fn create(vm: &mut Vm, locales: Value, options: Value) -> JsResult<DurationFormat> {
    let requested = locale_list(vm, locales)?;
    let options = Options::new(vm, options)?;
    read_matcher(vm, &options)?;
    let system = value_option(vm, &options, "numberingSystem")?;
    let resolved = resolve(vm, &requested, &[number::numbering_request(system)]);
    let style = options.choice(vm, "style")?.unwrap_or(DurationStyle::Short);
    let two_digit_hours = has_two_digit_hours(&resolved.data);
    let mut units = [UnitOptions { style: UnitStyle::Short, display: Display::Auto }; UNITS.len()];
    let mut previous = None;
    for (index, unit) in UNITS.iter().enumerate() {
        let asked = match options.string(vm, unit)? {
            None => None,
            Some(text) => match styles_of(index).find(|style| style.name() == text) {
                Some(style) => Some(*style),
                None => return vm.throw_range(&format!("Value {text} out of range for option {unit}")),
            },
        };
        let defaults = UnitDefaults::new(index, asked, style, previous);
        let display = options.choice::<Display>(vm, &format!("{unit}Display"))?;
        let Some(options) = defaults.finish(index, display, previous, two_digit_hours) else {
            return vm.throw_range(&format!("The option {unit} does not fit those of the unit before"));
        };
        units[index] = options;
        if *unit != "years" && *unit != "months" && *unit != "weeks" && *unit != "days" {
            previous = Some(options.style);
        }
    }
    Ok(DurationFormat {
        locale: resolved.locale,
        data: resolved.data,
        numbering_system: resolved.values[0].clone().unwrap_or_default(),
        style,
        units,
        fractional_digits: options.number(vm, "fractionalDigits", 0, 9)?,
    })
}

fn this_format(vm: &mut Vm, call: &Call) -> JsResult<Rc<DurationFormat>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::DurationFormat(format) => Some(format),
        _ => None,
    });
    match found {
        Some(format) => Ok(format),
        None => vm.wrong_receiver("Intl.DurationFormat.prototype method", call.this()),
    }
}

fn parts(vm: &mut Vm, call: &Call) -> JsResult<Vec<UnitPart>> {
    let format = this_format(vm, call)?;
    let duration = to_duration(vm, call.arg(vm, 0))?;
    Ok(format.format(&duration))
}

/// `ToDurationRecord`
fn to_duration(vm: &mut Vm, value: Value) -> JsResult<Duration> {
    if let Some(Object::Duration(duration)) = temporal::slots(vm, value) {
        return Ok(duration.0);
    }
    let object = match value {
        Value::Object(object) => object,
        Value::String(_) => {
            let text = vm.to_js_string(value)?.to_string();
            return match crate::temporal::parse::duration(&text) {
                Ok(duration) => Ok(duration.0),
                Err(_) => vm.throw_range("Invalid duration"),
            };
        }
        _ => return vm.throw_type("A duration must be an object"),
    };
    // The properties are read in alphabetical order.
    let mut order: Vec<usize> = (0..UNITS.len()).collect();
    order.sort_by_key(|index| UNITS[*index]);
    let mut duration = [0.0; UNITS.len()];
    let mut is_empty = true;
    for index in order {
        let key = vm.heap.intern(&JsString::from(UNITS[index]));
        let value = vm.get(object, key)?;
        if value.is_undefined() {
            continue;
        }
        is_empty = false;
        let number = vm.to_number(value)?;
        if !number.is_finite() || number.fract() != 0.0 {
            return vm.throw_range(&format!("Invalid number of {} in a duration", UNITS[index]));
        }
        duration[index] = number;
    }
    if is_empty {
        return vm.throw_type("A duration needs a unit");
    }
    if !is_valid(&duration) {
        return vm.throw_range("Invalid duration");
    }
    Ok(duration)
}

fn resolved_options(vm: &mut Vm, call: &Call) -> JsResult {
    let format = this_format(vm, call)?;
    let mut out = Properties::new(vm);
    out.text("locale", &format.locale);
    out.text("numberingSystem", &format.numbering_system);
    out.text("style", format.style.name());
    for (unit, options) in UNITS.iter().zip(&format.units) {
        let is_fractional = options.style == UnitStyle::Fractional;
        out.text(unit, if is_fractional { "numeric" } else { options.style.name() });
        out.text(&format!("{unit}Display"), options.display.name());
    }
    if let Some(digits) = format.fractional_digits {
        out.value("fractionalDigits", Value::Number(digits as f64));
    }
    Ok(out.finish())
}

/// `Temporal.Duration.prototype.toLocaleString`
pub(in crate::builtins) fn duration_to_locale_string(
    vm: &mut Vm,
    call: &Call,
    duration: &crate::temporal::duration::Duration,
) -> JsResult {
    let format = create(vm, call.arg(vm, 0), call.arg(vm, 1))?;
    let parts = format.format(&duration.0);
    Ok(vm.new_string(&text_of(parts.iter().map(|(part, _)| part))))
}
