//! `Intl.Locale`

use icu_locale_core::subtags::{Region, Script, Variant, Variants};

use super::*;
use crate::intl::locale;

/// The keys that have an option and a property of their own.
const KEYS: &[(&str, &str)] = &[
    ("ca", "calendar"),
    ("co", "collation"),
    ("fw", "firstDayOfWeek"),
    ("hc", "hourCycle"),
    ("kf", "caseFirst"),
    ("kn", "numeric"),
    ("nu", "numberingSystem"),
];

choices! {
    HourCycle { H11 = "h11", H12 = "h12", H23 = "h23", H24 = "h24" }
    CaseFirst { Upper = "upper", Lower = "lower", False = "false" }
}

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "Locale", length: 1, construct, has_supported_locales: false };
    let prototype = interface.set_up(vm, intl);
    macro_rules! getters {
        ($($name:literal $get:expr;)*) => {
            $(vm.getter(prototype, $name, |vm, call| {
                let locale = this_locale(vm, call)?;
                let get: fn(&Locale) -> Option<String> = $get;
                Ok(match get(&locale) {
                    Some(text) => vm.new_string(&text),
                    None => Value::Undefined,
                })
            });)*
        };
    }
    getters! {
        "baseName" |l| Some(l.base_name());
        "calendar" |l| locale::keyword(l, "ca");
        "caseFirst" |l| locale::keyword(l, "kf");
        "collation" |l| locale::keyword(l, "co");
        "firstDayOfWeek" |l| locale::keyword(l, "fw");
        "hourCycle" |l| locale::keyword(l, "hc");
        "language" |l| Some(l.language());
        "numberingSystem" |l| locale::keyword(l, "nu");
        "region" |l| l.tag.id.region.map(|region| region.to_string());
        "script" |l| l.tag.id.script.map(|script| script.to_string());
        "variants" |l| (!l.tag.id.variants.is_empty()).then(|| l.tag.id.variants.to_string());
    }
    vm.getter(prototype, "numeric", |vm, call| {
        let locale = this_locale(vm, call)?;
        Ok(locale::keyword(&locale, "kn").is_some_and(|value| value.is_empty()).into())
    });
    vm.methods(
        prototype,
        &[
            ("getCalendars", 0, |vm, call| list(vm, call, "ca", locale::calendars)),
            ("getCollations", 0, |vm, call| {
                list(vm, call, "co", |l| locale::collations(&locale::lookup(l).unwrap_or_default()))
            }),
            ("getHourCycles", 0, |vm, call| list(vm, call, "hc", locale::hour_cycles)),
            ("getNumberingSystems", 0, |vm, call| {
                list(vm, call, "nu", |l| {
                    let found = locale::lookup(l).map(|name| locale::data_locale(&name));
                    let systems = found.map(|name| locale::numbering_systems_of(&name)).unwrap_or_default();
                    [systems.into_iter().next().flatten().unwrap_or_else(|| "latn".to_owned())]
                })
            }),
            ("getTextInfo", 0, |vm, call| {
                let locale = this_locale(vm, call)?;
                let direction =
                    locale::direction(&locale).map_or(Value::Undefined, |direction| vm.new_string(direction));
                let info = vm.new_object();
                vm.put_value(info, "direction", direction);
                Ok(info.into())
            }),
            ("getTimeZones", 0, |vm, call| {
                let locale = this_locale(vm, call)?;
                let Some(region) = locale.tag.id.region else { return Ok(Value::Undefined) };
                Ok(string_array(vm, zone::in_region(region.as_str())))
            }),
            ("getWeekInfo", 0, |vm, call| {
                let locale = this_locale(vm, call)?;
                let (first, weekend) = locale::week(&locale);
                let info = vm.new_object();
                vm.put_value(info, "firstDay", Value::Number(first as f64));
                let weekend = weekend.into_iter().map(|day| Value::Number(day as f64)).collect();
                let weekend = vm.new_array(weekend);
                vm.put_value(info, "weekend", weekend.into());
                Ok(info.into())
            }),
            ("maximize", 0, |vm, call| with_likely_subtags(vm, call, locale::maximize)),
            ("minimize", 0, |vm, call| with_likely_subtags(vm, call, locale::minimize)),
            ("toString", 0, |vm, call| {
                let locale = this_locale(vm, call)?;
                Ok(vm.new_string(&locale.to_string()))
            }),
        ],
    );
    vm.intrinsics_mut().intl_locale_prototype = prototype;
}

pub(super) fn slots_of(vm: &Vm, value: Value) -> Option<Rc<Locale>> {
    slots(vm, value, |service| match service {
        Service::Locale(locale) => Some(locale),
        _ => None,
    })
}

fn this_locale(vm: &mut Vm, call: &Call) -> JsResult<Rc<Locale>> {
    match slots_of(vm, call.this) {
        Some(locale) => Ok(locale),
        None => vm.wrong_receiver("Intl.Locale.prototype method", call.this),
    }
}

/// The value of a key if the locale has it, or else what is usual there.
fn list<T: AsRef<str>, L: IntoIterator<Item = T>>(
    vm: &mut Vm,
    call: &Call,
    key: &str,
    usual: fn(&Locale) -> L,
) -> JsResult {
    let locale = this_locale(vm, call)?;
    Ok(match locale::keyword(&locale, key) {
        Some(value) => string_array(vm, [value]),
        None => string_array(vm, usual(&locale)),
    })
}

fn with_likely_subtags(vm: &mut Vm, call: &Call, change: fn(&mut Locale)) -> JsResult {
    let mut locale = (*this_locale(vm, call)?).clone();
    change(&mut locale);
    let prototype = vm.intrinsics().intl_locale_prototype;
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::Locale(Rc::new(locale)))).into())
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.Locale")?;
    let prototype = vm.prototype_for(call.new_target, |i| i.intl_locale_prototype)?;
    vm.keep(prototype.into());
    let tag = call.arg(vm, 0);
    if !matches!(tag, Value::String(_) | Value::Object(_)) {
        return vm.throw_type("First argument to Intl.Locale constructor can't be empty or missing");
    }
    // The options are looked at before the tag is.
    let tag = match slots_of(vm, tag) {
        Some(locale) => locale.to_string(),
        None => vm.to_js_string(tag)?.to_string(),
    };
    let options = Options::coerce(vm, call.arg(vm, 1))?;
    let Some(tag) = locale::canonicalize(&tag) else {
        return vm.throw_range(&format!("Incorrect locale information provided: {tag}"));
    };
    let mut locale = with_other_language(vm, tag, &options)?;
    for (key, name) in KEYS {
        let value = match *key {
            "hc" => options.choice::<HourCycle>(vm, name)?.map(|h| crate::intl::Choice::name(h).to_owned()),
            "kf" => options.choice::<CaseFirst>(vm, name)?.map(|c| crate::intl::Choice::name(c).to_owned()),
            "kn" => options.boolean(vm, name)?.map(|numeric| numeric.to_string()),
            "fw" => first_day(vm, &options)?,
            _ => value_option(vm, &options, name)?,
        };
        if let Some(value) = value {
            locale::set_keyword(&mut locale, key, &locale::canonicalize_value(key, &value));
        }
    }
    let kind = new_object(Service::Locale(Rc::new(locale)));
    Ok(vm.heap.new_object(Some(prototype), kind).into())
}

fn first_day(vm: &mut Vm, options: &Options) -> JsResult<Option<String>> {
    let Some(day) = options.string(vm, "firstDayOfWeek")? else { return Ok(None) };
    let name = match day.as_str() {
        "0" | "7" => "sun",
        "1" => "mon",
        "2" => "tue",
        "3" => "wed",
        "4" => "thu",
        "5" => "fri",
        "6" => "sat",
        day if locale::is_value(day) => day,
        day => return vm.throw_range(&format!("Invalid firstDayOfWeek : {day}")),
    };
    Ok(Some(name.to_owned()))
}

/// `UpdateLanguageId`
fn with_other_language(vm: &mut Vm, mut locale: Locale, options: &Options) -> JsResult<Locale> {
    fn subtag<T>(
        vm: &mut Vm,
        options: &Options,
        name: &str,
        parse: fn(&str) -> Option<T>,
    ) -> JsResult<Option<T>> {
        let Some(text) = options.string(vm, name)? else { return Ok(None) };
        match parse(&text) {
            Some(subtag) => Ok(Some(subtag)),
            None => vm.throw_range(&format!("Invalid {name} : {text}")),
        }
    }
    if let Some(language) = options.string(vm, "language")?
        && !locale.set_language(&language)
    {
        return vm.throw_range(&format!("Invalid language : {language}"));
    }
    let id = &mut locale.tag.id;
    id.script = subtag(vm, options, "script", |text| Script::try_from_str(text).ok())?.or(id.script);
    id.region = subtag(vm, options, "region", |text| Region::try_from_str(text).ok())?.or(id.region);
    let parse = |text: &str| {
        let mut all: Vec<Variant> =
            text.split('-').map(Variant::try_from_str).collect::<Result<_, _>>().ok()?;
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        (all.len() == count).then_some(all)
    };
    if let Some(new) = subtag(vm, options, "variants", parse)? {
        id.variants = Variants::from_vec_unchecked(new);
    }
    // Other subtags can have other canonical forms together.
    Ok(locale::canonicalize(&locale.to_string()).unwrap_or(locale))
}
