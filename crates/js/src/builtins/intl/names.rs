//! `Intl.DisplayNames`

use super::*;
use crate::intl::Choice;
use crate::intl::names::{DisplayNames, FIELDS, Fallback, LanguageDisplay, NameStyle, NameType};

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "DisplayNames", length: 2, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("of", 1, |vm, call| {
                let names = this_names(vm, call)?;
                let code = vm.to_js_string(call.arg(vm, 0))?.to_string();
                let Some((code, name)) = look_up(&names, &code) else {
                    let kind = names.name_type.name();
                    return vm.throw_range(&format!(
                        "Invalid argument to Intl.DisplayNames.of: {code} is no {kind}"
                    ));
                };
                match name {
                    Some(name) => Ok(vm.new_string(&name)),
                    None if names.fallback == Fallback::Code => Ok(vm.new_string(&code)),
                    None => Ok(Value::Undefined),
                }
            }),
            ("resolvedOptions", 0, |vm, call| {
                let names = this_names(vm, call)?;
                let mut out = Properties::new(vm);
                out.text("locale", &names.locale);
                out.text("style", names.style.name());
                out.text("type", names.name_type.name());
                out.text("fallback", names.fallback.name());
                if names.name_type == NameType::Language {
                    out.text("languageDisplay", names.language_display.name());
                }
                Ok(out.finish())
            }),
        ],
    );
    vm.intrinsics_mut().intl_display_names_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.DisplayNames")?;
    let prototype = prototype_of(vm, call, |i| i.intl_display_names_prototype)?;
    let requested = locale_list(vm, call.arg(vm, 0))?;
    let options = call.arg(vm, 1);
    if options.is_undefined() {
        return vm.throw_type("Intl.DisplayNames needs options");
    }
    let options = Options::new(vm, options)?;
    read_matcher(vm, &options)?;
    let resolved = resolve(vm, &requested, &[]);
    let style = options.choice(vm, "style")?.unwrap_or(NameStyle::Long);
    let Some(name_type) = options.choice(vm, "type")? else {
        return vm.throw_type("Required option \"type\" must not be undefined");
    };
    let fallback = options.choice(vm, "fallback")?.unwrap_or(Fallback::Code);
    let display = options.choice(vm, "languageDisplay")?.unwrap_or(LanguageDisplay::Dialect);
    let names = DisplayNames::new(resolved.locale, &resolved.data, style, name_type, fallback, display);
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::DisplayNames(Rc::new(names)))).into())
}

fn this_names(vm: &mut Vm, call: &Call) -> JsResult<Rc<DisplayNames>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::DisplayNames(names) => Some(names),
        _ => None,
    });
    match found {
        Some(names) => Ok(names),
        None => vm.wrong_receiver("Intl.DisplayNames.prototype method", call.this()),
    }
}

/// The canonical form of a code and its name, or nothing if the code cannot be
/// one. `CanonicalCodeForDisplayNames`
fn look_up(names: &DisplayNames, code: &str) -> Option<(String, Option<String>)> {
    let is_alphabetic = code.bytes().all(|b| b.is_ascii_alphabetic());
    let is_numeric = code.bytes().all(|b| b.is_ascii_digit());
    let canonical = match names.name_type {
        NameType::Language => {
            let locale = crate::intl::locale::canonicalize(code)?;
            let has_extensions = code.split('-').any(|part| part.len() == 1);
            return (!has_extensions).then(|| (locale.to_string(), names.language(&locale)));
        }
        NameType::Region if (code.len() == 2 && is_alphabetic) || (code.len() == 3 && is_numeric) => {
            code.to_ascii_uppercase()
        }
        NameType::Script if code.len() == 4 && is_alphabetic => {
            code[..1].to_ascii_uppercase() + &code[1..].to_ascii_lowercase()
        }
        NameType::Currency if code.len() == 3 && is_alphabetic => code.to_ascii_uppercase(),
        NameType::Calendar if crate::intl::locale::is_value(code) => code.to_ascii_lowercase(),
        NameType::DateTimeField if FIELDS.iter().any(|(field, _)| *field == code) => code.to_owned(),
        _ => return None,
    };
    let name = names.get(&canonical);
    Some((canonical, name))
}
