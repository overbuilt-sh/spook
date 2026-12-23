//! `Intl.Collator` and `localeCompare`

use super::*;
use crate::intl::Choice;
use crate::intl::collate::{CaseFirst, Collator, Sensitivity, Usage, usual_case_first};
use crate::intl::locale::{Request, collations};

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "Collator", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.getter(prototype, "compare", |vm, call| {
        this_collator(vm, call.this)?;
        bound_function(vm, call.this, 2, |vm, call| {
            let collator = this_collator(vm, call.capture(vm, 0))?;
            let a = vm.to_js_string(call.arg(vm, 0))?;
            let b = vm.to_js_string(call.arg(vm, 1))?;
            Ok(Value::Number(f64::from(collator.compare(&a, &b) as i8)))
        })
    });
    vm.method(prototype, "resolvedOptions", 0, |vm, call| {
        let collator = this_collator(vm, call.this)?;
        let mut out = Properties::new(vm);
        out.text("locale", &collator.locale);
        out.text("usage", collator.usage.name());
        out.text("sensitivity", collator.sensitivity.name());
        out.value("ignorePunctuation", collator.ignore_punctuation.into());
        out.text("collation", collator.collation.as_deref().unwrap_or("default"));
        out.value("numeric", collator.numeric.into());
        out.text("caseFirst", collator.case_first.name());
        Ok(out.finish())
    });
    vm.intrinsics_mut().intl_collator_prototype = prototype;
}

fn this_collator(vm: &mut Vm, value: Value) -> JsResult<Rc<Collator>> {
    let found = slots(vm, value, |service| match service {
        Service::Collator(collator) => Some(collator),
        _ => None,
    });
    match found {
        Some(collator) => Ok(collator),
        None => vm.wrong_receiver("Intl.Collator.prototype method", value),
    }
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let prototype = prototype_of(vm, call, |i| i.intl_collator_prototype)?;
    let collator = create(vm, call.arg(vm, 0), call.arg(vm, 1))?;
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::Collator(collator))).into())
}

fn create(vm: &mut Vm, locales: Value, options: Value) -> JsResult<Rc<Collator>> {
    let requested = locale_list(vm, locales)?;
    let options = Options::coerce(vm, options)?;
    let usage = options.choice(vm, "usage")?.unwrap_or(Usage::Sort);
    read_matcher(vm, &options)?;
    let collation = value_option(vm, &options, "collation")?;
    let numeric = options.boolean(vm, "numeric")?.map(|numeric| numeric.to_string());
    let case_first = options.choice::<CaseFirst>(vm, "caseFirst")?.map(|first| first.name().to_owned());

    let text = |text: &str| Some(text.to_owned());
    let requests = [
        Request {
            key: "co",
            option: collation,
            supported: &|locale| [None].into_iter().chain(collations(locale).into_iter().map(text)).collect(),
        },
        Request { key: "kn", option: numeric, supported: &|_| vec![text("false"), text("true")] },
        Request {
            key: "kf",
            option: case_first,
            supported: &|locale| {
                let usual = usual_case_first(locale);
                let others = CaseFirst::ALL.iter().filter(|first| **first != usual);
                [&usual].into_iter().chain(others).map(|first| text(first.name())).collect()
            },
        },
    ];
    let resolved = resolve(vm, &requested, &requests);
    let mut collator = Collator::new(resolved.locale, &resolved.data);
    collator.usage = usage;
    collator.collation = resolved.values[0].clone();
    collator.numeric = resolved.values[1].as_deref() == Some("true");
    let first = resolved.values[2].as_deref();
    if let Some(first) = CaseFirst::ALL.iter().find(|choice| Some(choice.name()) == first) {
        collator.case_first = *first;
    }
    if let Some(sensitivity) = options.choice(vm, "sensitivity")? {
        collator.sensitivity = sensitivity;
    }
    if let Some(ignores) = options.boolean(vm, "ignorePunctuation")? {
        collator.ignore_punctuation = ignores;
    }
    collator.prepare(&resolved.data);
    Ok(Rc::new(collator))
}

/// What `localeCompare` does with its other arguments.
pub(in crate::builtins) fn locale_compare(vm: &mut Vm, call: &Call, a: &JsString, b: &JsString) -> JsResult {
    let (locales, options) = (call.arg(vm, 1), call.arg(vm, 2));
    let is_usual = locales.is_undefined() && options.is_undefined();
    let collator = match &vm.intl.collator {
        Some(collator) if is_usual => Rc::clone(collator),
        _ => create(vm, locales, options)?,
    };
    if is_usual {
        vm.intl.collator = Some(Rc::clone(&collator));
    }
    Ok(Value::Number(f64::from(collator.compare(a, b) as i8)))
}
