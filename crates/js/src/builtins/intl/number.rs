//! `Intl.NumberFormat` and the methods of numbers that use it.

use super::*;
use crate::intl::decimal::Number;
use crate::intl::locale::Request;
use crate::intl::number::{
    CompactDisplay, CurrencyDisplay, CurrencySign, Grouping, Notation, NumberFormat, Part, SignDisplay,
    Source, Style, Width, currency_digits, text_of,
};
use crate::intl::{Choice, UNITS};
use crate::vm::PreferredType;

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "NumberFormat", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.getter(prototype, "format", |vm, call| {
        let format = unwrap(vm, call.this(), |i| i.intl_number_format_prototype)?;
        this_format(vm, format)?;
        bound_function(vm, format, 1, |vm, call| {
            let format = this_format(vm, call.capture(vm, 0))?;
            let value = to_intl_number(vm, call.arg(vm, 0))?;
            Ok(vm.new_string(&text_of(&format.format(&value))))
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
                let value = to_intl_number(vm, call.arg(vm, 0))?;
                Ok(parts_array(vm, format.format(&value)))
            }),
            ("resolvedOptions", 0, resolved_options),
        ],
    );
    vm.intrinsics_mut().intl_number_format_prototype = prototype;
}

fn slots_of(vm: &Vm, value: Value) -> Option<Rc<NumberFormat>> {
    slots(vm, value, |service| match service {
        Service::NumberFormat(format) => Some(format),
        _ => None,
    })
}

fn this_format(vm: &mut Vm, value: Value) -> JsResult<Rc<NumberFormat>> {
    match slots_of(vm, value) {
        Some(format) => Ok(format),
        None => vm.wrong_receiver("Intl.NumberFormat.prototype method", value),
    }
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let prototype = prototype_of(vm, call, |i| i.intl_number_format_prototype)?;
    let format = create(vm, call.arg(vm, 0), call.arg(vm, 1))?;
    let object = vm.heap.new_object(Some(prototype), new_object(Service::NumberFormat(format)));
    chain(vm, call, prototype, object)
}

fn create(vm: &mut Vm, locales: Value, options: Value) -> JsResult<Rc<NumberFormat>> {
    let requested = locale_list(vm, locales)?;
    let options = Options::coerce(vm, options)?;
    read_matcher(vm, &options)?;
    let numbering_system = value_option(vm, &options, "numberingSystem")?;
    let resolved = resolve(vm, &requested, &[numbering_request(numbering_system)]);
    let system = resolved.values[0].clone().unwrap_or_default();

    let style = options.choice(vm, "style")?.unwrap_or(Style::Decimal);
    let currency = options.string(vm, "currency")?;
    match &currency {
        None if style == Style::Currency => {
            return vm.throw_type("Currency code is required with currency style.");
        }
        Some(code) if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) => {
            return vm.throw_range(&format!("Invalid currency code : {code}"));
        }
        _ => {}
    }
    let currency_display = options.choice(vm, "currencyDisplay")?.unwrap_or(CurrencyDisplay::Symbol);
    let currency_sign = options.choice(vm, "currencySign")?.unwrap_or(CurrencySign::Standard);
    let unit = options.string(vm, "unit")?;
    match &unit {
        None if style == Style::Unit => return vm.throw_type("Unit is required with unit style."),
        Some(unit) if !is_unit(unit) => return vm.throw_range(&format!("Invalid unit : {unit}")),
        _ => {}
    }
    let unit_display = options.choice(vm, "unitDisplay")?.unwrap_or(Width::Short);
    let currency = currency.filter(|_| style == Style::Currency).map(|code| code.to_ascii_uppercase());

    let notation = options.choice(vm, "notation")?.unwrap_or(Notation::Standard);
    let (min, max) = match (style, &currency) {
        (_, Some(code)) if notation == Notation::Standard => (currency_digits(code), currency_digits(code)),
        (Style::Percent, _) => (0, 0),
        _ => (0, 3),
    };
    let digits = options.digits(vm, min, max, notation == Notation::Compact)?;
    let compact_display = options.choice(vm, "compactDisplay")?.unwrap_or(CompactDisplay::Short);
    let usual = if notation == Notation::Compact { Grouping::Min2 } else { Grouping::Auto };
    let grouping = read_grouping(vm, &options, usual)?;
    let sign_display = options.choice(vm, "signDisplay")?.unwrap_or(SignDisplay::Auto);
    Ok(Rc::new(NumberFormat {
        style,
        currency,
        currency_display,
        currency_sign,
        unit: unit.filter(|_| style == Style::Unit),
        unit_display,
        notation,
        compact_display,
        grouping,
        sign_display,
        ..NumberFormat::new(resolved.locale, resolved.data, &system, digits)
    }))
}

pub(super) fn numbering_request(option: Option<String>) -> Request<'static> {
    Request { key: "nu", option, supported: &crate::intl::locale::numbering_systems_of }
}

/// `IsWellFormedUnitIdentifier`
fn is_unit(unit: &str) -> bool {
    let is_simple = |unit: &str| UNITS.contains(&unit);
    is_simple(unit) || unit.split_once("-per-").is_some_and(|(a, b)| is_simple(a) && is_simple(b))
}

fn read_grouping(vm: &mut Vm, options: &Options, usual: Grouping) -> JsResult<Grouping> {
    let value = options.get(vm, "useGrouping")?;
    if value.is_undefined() {
        return Ok(usual);
    }
    if value == Value::Bool(true) {
        return Ok(Grouping::Always);
    }
    if !vm.to_boolean(value) {
        return Ok(Grouping::Never);
    }
    let text = vm.to_js_string(value)?.to_string();
    match text.as_str() {
        // Texts that scripts passed before these were options.
        "true" | "false" => Ok(usual),
        "min2" => Ok(Grouping::Min2),
        "auto" => Ok(Grouping::Auto),
        "always" => Ok(Grouping::Always),
        _ => vm.throw_range(&format!("Value {text} out of range for option useGrouping")),
    }
}

/// `ToIntlMathematicalValue`
pub(super) fn to_intl_number(vm: &mut Vm, value: Value) -> JsResult<Number> {
    Ok(match vm.to_primitive(value, PreferredType::Number)? {
        Value::BigInt(id) => (&vm.heap[id]).into(),
        Value::String(id) => Number::from_text(&vm.heap.string(id).to_string()),
        value => vm.to_number(value)?.into(),
    })
}

fn range(vm: &mut Vm, call: &Call) -> JsResult<Vec<(Part, Source)>> {
    let format = this_format(vm, call.this())?;
    let (start, end) = (call.arg(vm, 0), call.arg(vm, 1));
    if start.is_undefined() || end.is_undefined() {
        return vm.throw_type("start and end of a range are required");
    }
    let start = to_intl_number(vm, start)?;
    let end = to_intl_number(vm, end)?;
    if start == Number::NaN || end == Number::NaN {
        return vm.throw_range("Invalid number in a range: NaN");
    }
    Ok(format.format_range(&start, &end))
}

fn resolved_options(vm: &mut Vm, call: &Call) -> JsResult {
    let format = unwrap(vm, call.this(), |i| i.intl_number_format_prototype)?;
    let format = this_format(vm, format)?;
    let mut out = Properties::new(vm);
    out.text("locale", &format.locale);
    out.text("numberingSystem", &format.numbering_system);
    out.text("style", format.style.name());
    if let Some(currency) = &format.currency {
        out.text("currency", currency);
        out.text("currencyDisplay", format.currency_display.name());
        out.text("currencySign", format.currency_sign.name());
    }
    if let Some(unit) = &format.unit {
        out.text("unit", unit);
        out.text("unitDisplay", format.unit_display.name());
    }
    out.digit_limits(&format.digits);
    match format.grouping {
        Grouping::Never => out.value("useGrouping", Value::Bool(false)),
        grouping => out.text("useGrouping", grouping.name()),
    }
    out.text("notation", format.notation.name());
    if format.notation == Notation::Compact {
        out.text("compactDisplay", format.compact_display.name());
    }
    out.text("signDisplay", format.sign_display.name());
    out.rounding(&format.digits);
    Ok(out.finish())
}

/// What `toLocaleString` of a number gives.
pub(in crate::builtins) fn number_to_locale_string(vm: &mut Vm, call: &Call, value: &Number) -> JsResult {
    let (locales, options) = (call.arg(vm, 0), call.arg(vm, 1));
    let format = if locales.is_undefined() && options.is_undefined() {
        match &vm.intl.number_format {
            Some(format) => Rc::clone(format),
            None => {
                let format = create(vm, locales, options)?;
                vm.intl.number_format = Some(Rc::clone(&format));
                format
            }
        }
    } else {
        create(vm, locales, options)?
    };
    Ok(vm.new_string(&text_of(&format.format(value))))
}
