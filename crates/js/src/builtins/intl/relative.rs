//! `Intl.RelativeTimeFormat`

use super::*;
use crate::intl::Choice;
use crate::intl::number::{NumberFormat, text_of};
use crate::intl::relative::{Numeric, RelativeStyle, RelativeTimeFormat, RelativeUnit};

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface =
        Interface { name: "RelativeTimeFormat", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("format", 2, |vm, call| {
                let (parts, _) = parts(vm, call)?;
                Ok(vm.new_string(&text_of(parts.iter().map(|(part, _)| part))))
            }),
            ("formatToParts", 2, |vm, call| {
                let (parts, unit) = parts(vm, call)?;
                let parts = parts.into_iter().map(|(part, has_unit)| (part, has_unit.then_some(unit)));
                Ok(unit_parts(vm, parts))
            }),
            ("resolvedOptions", 0, |vm, call| {
                let format = this_format(vm, call)?;
                let mut out = Properties::new(vm);
                out.text("locale", &format.format.locale);
                out.text("style", format.style.name());
                out.text("numeric", format.numeric.name());
                out.text("numberingSystem", &format.format.numbering_system);
                Ok(out.finish())
            }),
        ],
    );
    vm.intrinsics_mut().intl_relative_time_format_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.RelativeTimeFormat")?;
    let prototype = prototype_of(vm, call, |i| i.intl_relative_time_format_prototype)?;
    let requested = locale_list(vm, call.arg(vm, 0))?;
    let options = Options::coerce(vm, call.arg(vm, 1))?;
    read_matcher(vm, &options)?;
    let system = value_option(vm, &options, "numberingSystem")?;
    let resolved = resolve(vm, &requested, &[number::numbering_request(system)]);
    let style = options.choice(vm, "style")?.unwrap_or(RelativeStyle::Long);
    let numeric = options.choice(vm, "numeric")?.unwrap_or(Numeric::Always);
    let system = resolved.values[0].clone().unwrap_or_default();
    let numbers = NumberFormat::new(resolved.locale, resolved.data, &system, DigitOptions::default());
    let format = Rc::new(RelativeTimeFormat::new(numbers, style, numeric));
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::RelativeTimeFormat(format))).into())
}

fn this_format(vm: &mut Vm, call: &Call) -> JsResult<Rc<RelativeTimeFormat>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::RelativeTimeFormat(format) => Some(format),
        _ => None,
    });
    match found {
        Some(format) => Ok(format),
        None => vm.wrong_receiver("Intl.RelativeTimeFormat.prototype method", call.this()),
    }
}

/// `PartitionRelativeTimePattern`
fn parts(vm: &mut Vm, call: &Call) -> JsResult<(Vec<(Part, bool)>, &'static str)> {
    let format = this_format(vm, call)?;
    let value = vm.to_number(call.arg(vm, 0))?;
    let name = vm.to_js_string(call.arg(vm, 1))?.to_string();
    if !value.is_finite() {
        return vm.throw_range("Invalid number for a relative time");
    }
    let singular = name.strip_suffix('s').unwrap_or(&name);
    match RelativeUnit::ALL.iter().find(|unit| unit.name() == singular) {
        Some(unit) => Ok((format.format(value, *unit), unit.name())),
        None => vm.throw_range(&format!("Invalid unit argument for format() '{name}'")),
    }
}
