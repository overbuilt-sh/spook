//! Reading the objects with options that the functions of `Intl` get.

use super::*;
use crate::intl::Choice;
pub(super) use crate::intl::choices;
use crate::intl::decimal::{DigitOptions, RoundingMode, RoundingPriority, TrailingZeros};

/// Options given to a function, if any were.
pub(in crate::builtins) struct Options(Option<ObjectId>);

impl Options {
    /// `GetOptionsObject`
    pub fn new(vm: &mut Vm, value: Value) -> JsResult<Self> {
        match value {
            Value::Undefined => Ok(Self(None)),
            Value::Object(object) => Ok(Self(Some(object))),
            _ => vm.throw_type("Incorrect options information provided"),
        }
    }

    /// The options of a function that also takes a text for the most important one.
    pub fn or_text(vm: &mut Vm, value: Value, name: &str) -> JsResult<Self> {
        match value {
            Value::Undefined => vm.throw_type(&format!("The option {name} is required")),
            Value::String(_) => {
                let object = vm.heap.new_object(None, Kind::Ordinary);
                vm.put_value(object, name, value);
                Ok(Self(Some(object)))
            }
            _ => Self::new(vm, value),
        }
    }

    /// `CoerceOptionsToObject`
    pub fn coerce(vm: &mut Vm, value: Value) -> JsResult<Self> {
        if value.is_undefined() {
            return Ok(Self(None));
        }
        let object = vm.to_object(value)?;
        vm.keep(object.into());
        Ok(Self(Some(object)))
    }

    pub fn get(&self, vm: &mut Vm, name: &str) -> JsResult {
        let Some(object) = self.0 else { return Ok(Value::Undefined) };
        let key = vm.heap.intern(&JsString::from(name));
        vm.get(object, key)
    }

    pub fn string(&self, vm: &mut Vm, name: &str) -> JsResult<Option<String>> {
        let value = self.get(vm, name)?;
        if value.is_undefined() {
            return Ok(None);
        }
        Ok(Some(vm.to_js_string(value)?.to_string()))
    }

    pub fn boolean(&self, vm: &mut Vm, name: &str) -> JsResult<Option<bool>> {
        let value = self.get(vm, name)?;
        Ok((!value.is_undefined()).then(|| vm.to_boolean(value)))
    }

    /// An option with a fixed set of values.
    pub fn choice<T: Choice>(&self, vm: &mut Vm, name: &str) -> JsResult<Option<T>> {
        let Some(text) = self.string(vm, name)? else { return Ok(None) };
        match T::ALL.iter().find(|choice| choice.name() == text) {
            Some(choice) => Ok(Some(*choice)),
            None => vm.throw_range(&format!("Value {text} out of range for option {name}")),
        }
    }

    /// `GetNumberOption`
    pub fn number(&self, vm: &mut Vm, name: &str, min: usize, max: usize) -> JsResult<Option<usize>> {
        let value = self.get(vm, name)?;
        number_in(vm, value, name, min, max)
    }

    /// `SetNumberFormatDigitOptions`
    pub fn digits(&self, vm: &mut Vm, min: usize, max: usize, is_compact: bool) -> JsResult<DigitOptions> {
        let min_integer = self.number(vm, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
        let min_fraction = self.get(vm, "minimumFractionDigits")?;
        let max_fraction = self.get(vm, "maximumFractionDigits")?;
        let min_significant = self.get(vm, "minimumSignificantDigits")?;
        let max_significant = self.get(vm, "maximumSignificantDigits")?;
        for value in [min_fraction, max_fraction, min_significant, max_significant] {
            vm.keep(value);
        }
        let increment = self.number(vm, "roundingIncrement", 1, 5000)?.unwrap_or(1);
        let allowed = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];
        if !allowed.contains(&increment) {
            return vm.throw_range(&format!("Invalid roundingIncrement : {increment}"));
        }
        let mode = self.choice(vm, "roundingMode")?.unwrap_or(RoundingMode::HalfExpand);
        let priority = self.choice(vm, "roundingPriority")?.unwrap_or(RoundingPriority::Auto);
        let trailing_zeros = self.choice(vm, "trailingZeroDisplay")?.unwrap_or(TrailingZeros::Auto);
        let max = if increment == 1 { max } else { min };

        let has_significant = !min_significant.is_undefined() || !max_significant.is_undefined();
        let has_fraction = !min_fraction.is_undefined() || !max_fraction.is_undefined();
        let is_auto = priority == RoundingPriority::Auto;
        let needs_fraction = !is_auto || !(has_significant || (is_compact && !has_fraction));
        let mut digits = DigitOptions {
            min_integer,
            fraction: None,
            significant: None,
            increment: increment as u32,
            mode,
            priority,
            trailing_zeros,
        };
        if has_significant {
            let min = number_in(vm, min_significant, "minimumSignificantDigits", 1, 21)?.unwrap_or(1);
            let max = number_in(vm, max_significant, "maximumSignificantDigits", min, 21)?.unwrap_or(21);
            digits.significant = Some((min, max));
        } else if !is_auto {
            digits.significant = Some((1, 21));
        }
        if needs_fraction {
            let given_min = number_in(vm, min_fraction, "minimumFractionDigits", 0, 100)?;
            let given_max = number_in(vm, max_fraction, "maximumFractionDigits", 0, 100)?;
            digits.fraction = Some(match (given_min, given_max) {
                (None, None) => (min, max),
                (None, Some(given)) => (min.min(given), given),
                (Some(given), None) => (given, max.max(given)),
                (Some(min), Some(max)) if min > max => {
                    return vm.throw_range("maximumFractionDigits value is out of range.");
                }
                (Some(min), Some(max)) => (min, max),
            });
        }
        if digits.fraction.is_none() && digits.significant.is_none() {
            digits.fraction = Some((0, 0));
            digits.significant = Some((1, 2));
            digits.priority = RoundingPriority::MorePrecision;
        }
        if increment != 1 {
            if digits.significant.is_some() {
                return vm.throw_type("roundingIncrement needs a fixed number of fraction digits");
            }
            if digits.fraction.is_some_and(|(min, max)| min != max) {
                return vm.throw_range("roundingIncrement needs as many fraction digits at least as at most");
            }
        }
        Ok(digits)
    }
}

/// `DefaultNumberOption`
fn number_in(vm: &mut Vm, value: Value, name: &str, min: usize, max: usize) -> JsResult<Option<usize>> {
    if value.is_undefined() {
        return Ok(None);
    }
    let number = vm.to_number(value)?;
    if !(min as f64..=max as f64).contains(&number) {
        return vm.throw_range(&format!("{name} value is out of range."));
    }
    Ok(Some(number as usize))
}

/// Collects what `resolvedOptions` returns.
pub(super) struct Properties<'a> {
    vm: &'a mut Vm,
    object: ObjectId,
}

impl<'a> Properties<'a> {
    pub fn new(vm: &'a mut Vm) -> Self {
        let object = vm.new_object();
        Self { vm, object }
    }

    pub fn value(&mut self, name: &str, value: Value) {
        self.vm.put_value(self.object, name, value);
    }

    pub fn text(&mut self, name: &str, text: &str) {
        let text = self.vm.new_string(text);
        self.value(name, text);
    }

    pub fn digit_limits(&mut self, digits: &DigitOptions) {
        let mut add = |name, count| self.value(name, Value::Number(count as f64));
        add("minimumIntegerDigits", digits.min_integer);
        if let Some((min, max)) = digits.fraction {
            add("minimumFractionDigits", min);
            add("maximumFractionDigits", max);
        }
        if let Some((min, max)) = digits.significant {
            add("minimumSignificantDigits", min);
            add("maximumSignificantDigits", max);
        }
    }

    pub fn rounding(&mut self, digits: &DigitOptions) {
        self.value("roundingIncrement", Value::Number(f64::from(digits.increment)));
        self.text("roundingMode", digits.mode.name());
        self.text("roundingPriority", digits.priority.name());
        self.text("trailingZeroDisplay", digits.trailing_zeros.name());
    }

    pub fn finish(self) -> Value {
        self.object.into()
    }
}
