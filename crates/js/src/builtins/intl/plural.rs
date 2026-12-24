//! `Intl.PluralRules`

use super::*;
use crate::intl::Choice;
use crate::intl::decimal::Number;
use crate::intl::number::{CompactDisplay, Notation, NumberFormat};
use crate::intl::plural::{PluralRules, PluralType, Plurals};

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "PluralRules", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("resolvedOptions", 0, resolved_options),
            ("select", 1, |vm, call| {
                let rules = this_rules(vm, call)?;
                let value = number::to_intl_number(vm, call.arg(vm, 0))?;
                Ok(vm.new_string(rules.select(&value)))
            }),
            ("selectRange", 2, |vm, call| {
                let rules = this_rules(vm, call)?;
                let (start, end) = (call.arg(vm, 0), call.arg(vm, 1));
                if start.is_undefined() || end.is_undefined() {
                    return vm.throw_type("start and end of a range are required");
                }
                let start = number::to_intl_number(vm, start)?;
                let end = number::to_intl_number(vm, end)?;
                if start == Number::NaN || end == Number::NaN {
                    return vm.throw_range("Invalid number in a range: NaN");
                }
                Ok(vm.new_string(rules.select_range(&start, &end)))
            }),
        ],
    );
    vm.intrinsics_mut().intl_plural_rules_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.PluralRules")?;
    let prototype = prototype_of(vm, call, |i| i.intl_plural_rules_prototype)?;
    let requested = locale_list(vm, call.arg(vm, 0))?;
    let options = Options::coerce(vm, call.arg(vm, 1))?;
    read_matcher(vm, &options)?;
    let resolved = resolve(vm, &requested, &[]);
    let plural_type = options.choice(vm, "type")?.unwrap_or(PluralType::Cardinal);
    let notation = options.choice(vm, "notation")?.unwrap_or(Notation::Standard);
    let compact_display = options.choice(vm, "compactDisplay")?.unwrap_or(CompactDisplay::Short);
    let digits = options.digits(vm, 0, 3, notation == Notation::Compact)?;
    let plurals = Plurals::new(&resolved.data, plural_type == PluralType::Ordinal);
    let mut format = NumberFormat::new(resolved.locale, resolved.data, "latn", digits);
    format.notation = notation;
    format.compact_display = compact_display;
    let kind = new_object(Service::PluralRules(Rc::new(PluralRules { plural_type, format, plurals })));
    Ok(vm.heap.new_object(Some(prototype), kind).into())
}

fn this_rules(vm: &mut Vm, call: &Call) -> JsResult<Rc<PluralRules>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::PluralRules(rules) => Some(rules),
        _ => None,
    });
    match found {
        Some(rules) => Ok(rules),
        None => vm.wrong_receiver("Intl.PluralRules.prototype method", call.this()),
    }
}

fn resolved_options(vm: &mut Vm, call: &Call) -> JsResult {
    let rules = this_rules(vm, call)?;
    let categories = string_array(vm, rules.plurals.categories());
    let mut out = Properties::new(vm);
    let format = &rules.format;
    out.text("locale", &format.locale);
    out.text("type", rules.plural_type.name());
    out.text("notation", format.notation.name());
    if format.notation == Notation::Compact {
        out.text("compactDisplay", format.compact_display.name());
    }
    out.digit_limits(&format.digits);
    out.value("pluralCategories", categories);
    out.rounding(&format.digits);
    Ok(out.finish())
}
