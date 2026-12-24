//! `Intl`, from ECMA-402. What it knows and how it formats is in `crate::intl`.

mod collate;
mod date;
mod duration;
mod list;
mod locale;
mod names;
mod number;
pub(super) mod options;
mod plural;
mod relative;
mod segment;

use std::rc::Rc;

use icu_locale_core::LanguageIdentifier;

use super::*;
use crate::intl::decimal::DigitOptions;
use crate::intl::locale::{Locale, Resolved};
use crate::intl::number::{Part, Source};
use crate::intl::{Service, zone};
use crate::vm::Intrinsics;
pub(super) use collate::locale_compare;
pub(super) use date::{Purpose, date_to_locale_string, local_zone, temporal_to_locale_string, zone_name};
pub(super) use duration::duration_to_locale_string;
pub(super) use number::number_to_locale_string;
use options::{Options, Properties, choices};

/// A constructor on `Intl`.
struct Interface {
    name: &'static str,
    length: u32,
    construct: Native,
    has_supported_locales: bool,
}

pub(super) fn set_up(vm: &mut Vm) {
    let intl = vm.new_prototype();
    vm.tag(intl, "Intl");
    vm.methods(
        intl,
        &[
            ("getCanonicalLocales", 1, |vm, call| {
                let locales = locale_list(vm, call.arg(vm, 0))?;
                Ok(string_array(vm, locales.iter().map(ToString::to_string)))
            }),
            ("supportedValuesOf", 1, supported_values),
        ],
    );
    vm.define_global("Intl", intl.into());
    let kind = crate::heap::AtomKind::Symbol { has_description: true, registered: false };
    let symbol = vm.heap.new_symbol(Some(JsString::from("IntlLegacyConstructedSymbol")), kind);
    let realm = vm.realm as usize;
    vm.realms[realm].intl_fallback = Some(symbol);
    locale::set_up(vm, intl);
    collate::set_up(vm, intl);
    number::set_up(vm, intl);
    date::set_up(vm, intl);
    list::set_up(vm, intl);
    plural::set_up(vm, intl);
    relative::set_up(vm, intl);
    names::set_up(vm, intl);
    duration::set_up(vm, intl);
    segment::set_up(vm, intl);
}

impl Interface {
    /// Makes the constructor and its prototype. Returns the prototype.
    fn set_up(self, vm: &mut Vm, intl: ObjectId) -> ObjectId {
        let prototype = vm.new_prototype();
        let constructor = vm.hidden_constructor(self.name, self.length, self.construct, prototype);
        let key = vm.heap.intern(&JsString::from(self.name));
        vm.heap.put(intl, key, constructor.into(), Flags::HIDDEN);
        vm.tag(prototype, &format!("Intl.{}", self.name));
        if self.has_supported_locales {
            vm.method(constructor, "supportedLocalesOf", 1, supported_locales);
        }
        prototype
    }
}

fn string_array(vm: &mut Vm, items: impl IntoIterator<Item = impl AsRef<str>>) -> Value {
    let items = items.into_iter().map(|item| vm.new_string(item.as_ref())).collect();
    vm.new_array(items).into()
}

/// The slots of an object, if it is of the kind that `pick` wants.
fn slots<T>(vm: &Vm, value: Value, pick: fn(&Service) -> Option<&Rc<T>>) -> Option<Rc<T>> {
    match &vm.heap[value.as_object()?].kind {
        Kind::Intl(object) => pick(&object.service).cloned(),
        _ => None,
    }
}

/// The prototype for a new object of a constructor that also works without `new`.
fn prototype_of(vm: &mut Vm, call: &Call, default: fn(&Intrinsics) -> ObjectId) -> JsResult<ObjectId> {
    let new_target = if call.is_construct() { call.new_target() } else { call.callee.into() };
    let prototype = vm.prototype_for(new_target, default)?;
    vm.keep(prototype.into());
    Ok(prototype)
}

/// Once, objects could be made part of `Intl` by calling a constructor on
/// them. They now get the real one as a property.
fn chain(vm: &mut Vm, call: &Call, prototype: ObjectId, object: ObjectId) -> JsResult {
    let Some(symbol) = vm.realms[vm.realm as usize].intl_fallback else { return Ok(object.into()) };
    vm.keep(object.into());
    if call.is_construct() || !inherits(vm, call.this(), prototype)? {
        return Ok(object.into());
    }
    let Value::Object(this) = call.this() else { return Ok(object.into()) };
    let descriptor = crate::vm::Descriptor::data(object.into(), Flags::NONE);
    vm.define_or_throw(this, symbol.into(), descriptor)?;
    Ok(call.this())
}

/// The object that `chain` gave to another, or the object itself.
fn unwrap(vm: &mut Vm, value: Value, prototype: fn(&Intrinsics) -> ObjectId) -> JsResult {
    let Value::Object(object) = value else { return Ok(value) };
    let prototype = prototype(vm.intrinsics());
    let symbol = vm.realms[vm.realm as usize].intl_fallback;
    match symbol {
        Some(symbol) if !matches!(vm.heap[object].kind, Kind::Intl(_)) && inherits(vm, value, prototype)? => {
            vm.get(object, symbol)
        }
        _ => Ok(value),
    }
}

/// `OrdinaryHasInstance` for the constructor of `prototype`.
fn inherits(vm: &mut Vm, value: Value, prototype: ObjectId) -> JsResult<bool> {
    let Some(constructor) = vm.plain_property(prototype, vm.names.constructor.into()) else {
        return Ok(false);
    };
    vm.ordinary_has_instance(constructor.0, value)
}

/// The function that a getter such as `format` returns, the same one each time.
fn bound_function(vm: &mut Vm, object: Value, length: u32, function: Native) -> JsResult {
    let Some(id) = object.as_object() else { return Ok(Value::Undefined) };
    if let Kind::Intl(slots) = &vm.heap[id].kind
        && let Some(function) = slots.bound
    {
        return Ok(function);
    }
    let name = vm.new_string("");
    let bound = vm.new_native(NativeFunction::Pointer(function), name, length, false, vec![object]);
    if let Kind::Intl(slots) = &mut vm.heap[id].kind {
        slots.bound = Some(bound.into());
    }
    Ok(bound.into())
}

/// What `formatToParts` returns.
fn parts_array(vm: &mut Vm, parts: Vec<Part>) -> Value {
    let parts = parts.into_iter().map(|part| part_object(vm, &part, None).into()).collect();
    vm.new_array(parts).into()
}

/// Parts of which some say which unit they belong to.
fn unit_parts(vm: &mut Vm, parts: impl IntoIterator<Item = (Part, Option<&'static str>)>) -> Value {
    let parts =
        parts.into_iter().map(|(part, unit)| part_object(vm, &part, unit.map(|unit| ("unit", unit))).into());
    let parts = parts.collect();
    vm.new_array(parts).into()
}

/// What `formatRangeToParts` returns.
fn source_parts(vm: &mut Vm, parts: Vec<(Part, Source)>) -> Value {
    let parts = parts.into_iter().map(|(part, source)| {
        let source = match source {
            Source::Shared => "shared",
            Source::Start => "startRange",
            Source::End => "endRange",
        };
        part_object(vm, &part, Some(("source", source))).into()
    });
    let parts = parts.collect();
    vm.new_array(parts).into()
}

fn part_object(vm: &mut Vm, part: &Part, extra: Option<(&str, &str)>) -> ObjectId {
    let object = vm.new_object();
    let fields = [("type", part.kind), ("value", part.text.as_str())];
    for (name, text) in fields.into_iter().chain(extra) {
        let text = vm.new_string(text);
        vm.put_value(object, name, text);
    }
    object
}

fn new_object(service: Service) -> Kind {
    Kind::Intl(Box::new(service.into()))
}

/// The first of the requested locales, or the default, for methods that change letters.
pub(super) fn requested_language(vm: &mut Vm, locales: Value) -> JsResult<LanguageIdentifier> {
    let requested = locale_list(vm, locales)?.into_iter().next();
    let locale = match requested {
        Some(locale) => Some(locale),
        None => crate::intl::locale::canonicalize(&default_locale(vm)),
    };
    Ok(locale.map_or(LanguageIdentifier::UNKNOWN, |locale| locale.tag.id))
}

/// `CanonicalizeLocaleList`
fn locale_list(vm: &mut Vm, value: Value) -> JsResult<Vec<Locale>> {
    if value.is_undefined() {
        return Ok(Vec::new());
    }
    if matches!(value, Value::String(_)) || locale::slots_of(vm, value).is_some() {
        return Ok(vec![locale_from(vm, value)?]);
    }
    let object = vm.to_object(value)?;
    vm.keep(object.into());
    let length = vm.length_of(object)?;
    let mut locales = Vec::new();
    let mut position = 0.0;
    while position < length {
        let key = vm.position_key(position);
        position += 1.0;
        vm.tick()?;
        if !vm.has_property(object, key)? {
            continue;
        }
        let element = vm.get(object, key)?;
        if !matches!(element, Value::String(_) | Value::Object(_)) {
            return vm.throw_type("Language ID should be string or object.");
        }
        let locale = locale_from(vm, element)?;
        if !locales.contains(&locale) {
            locales.push(locale);
        }
    }
    Ok(locales)
}

fn locale_from(vm: &mut Vm, value: Value) -> JsResult<Locale> {
    if let Some(locale) = locale::slots_of(vm, value) {
        return Ok((*locale).clone());
    }
    let tag = vm.to_js_string(value)?.to_string();
    match crate::intl::locale::canonicalize(&tag) {
        Some(locale) => Ok(locale),
        None => vm.throw_range(&format!("Incorrect locale information provided: {tag}")),
    }
}

choices! {
    Matcher { Lookup = "lookup", BestFit = "best fit" }
}

/// Reads the option that every service has. Both ways to match give the same.
fn read_matcher(vm: &mut Vm, options: &Options) -> JsResult<()> {
    options.choice::<Matcher>(vm, "localeMatcher").map(|_| ())
}

fn supported_locales(vm: &mut Vm, call: &Call) -> JsResult {
    let locales = locale_list(vm, call.arg(vm, 0))?;
    let options = Options::coerce(vm, call.arg(vm, 1))?;
    read_matcher(vm, &options)?;
    let supported = locales.iter().filter(|locale| crate::intl::locale::lookup(locale).is_some());
    Ok(string_array(vm, supported.map(ToString::to_string)))
}

/// `DefaultLocale`
fn default_locale(vm: &mut Vm) -> Rc<str> {
    if let Some(locale) = &vm.intl.locale {
        return Rc::clone(locale);
    }
    let locale: Rc<str> = crate::intl::locale::default_locale(&vm.hooks.locale()).into();
    vm.intl.locale = Some(Rc::clone(&locale));
    locale
}

/// `ResolveLocale`
fn resolve(vm: &mut Vm, requested: &[Locale], keys: &[crate::intl::locale::Request]) -> Resolved {
    crate::intl::locale::resolve(requested, &default_locale(vm), keys)
}

/// An option such as `calendar`, whose value only has to look right.
fn value_option(vm: &mut Vm, options: &Options, name: &str) -> JsResult<Option<String>> {
    let value = options.string(vm, name)?;
    match value {
        Some(value) if !crate::intl::locale::is_value(&value) => {
            vm.throw_range(&format!("Invalid {name} : {value}"))
        }
        value => Ok(value),
    }
}

fn supported_values(vm: &mut Vm, call: &Call) -> JsResult {
    use crate::intl::locale;
    let kind = vm.to_js_string(call.arg(vm, 0))?.to_string();
    match kind.as_str() {
        "calendar" => Ok(string_array(vm, locale::CALENDARS)),
        "collation" => Ok(string_array(vm, locale::all_collations())),
        "currency" => Ok(string_array(vm, locale::currencies())),
        "numberingSystem" => Ok(string_array(vm, locale::numbering_systems())),
        "timeZone" => Ok(string_array(vm, zone::all())),
        "unit" => Ok(string_array(vm, crate::intl::UNITS)),
        _ => vm.throw_range(&format!("Invalid key : {kind}")),
    }
}
