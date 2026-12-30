//! The `CSS` object: <https://drafts.csswg.org/css-conditional-3/#the-css-namespace>
//! and <https://drafts.csswg.org/cssom/#utility-apis>

use crate::webidl::{Cx, accessor, world_of};
use spook_css::registered::{Registration, Syntax, is_custom_name};
use spook_js::{Flags, JsResult, Value, Vm};

pub fn install(vm: &mut Vm, is_window: bool) {
    let object = vm.new_object();
    let tag = vm.new_string("CSS");
    let key = vm.symbol_to_string_tag();
    vm.define_value(object, key, tag, Flags::CONFIGURABLE);
    let methods = [
        ("escape", escape as fn(&mut Cx) -> JsResult),
        ("supports", supports),
        ("registerProperty", register),
    ];
    for (name, method) in methods {
        let function = vm.new_function_from(name, 1, move |vm, call| {
            let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
            if call.is_empty() {
                return vm.throw_type("1 arguments required, but only 0 present");
            }
            let mut cx = Cx::new(vm, &world);
            cx.call = Some(*call);
            method(&mut cx)
        });
        let key = vm.key(name);
        vm.define_value(object, key, function.into(), Flags::ALL);
    }
    if is_window {
        let flags = Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0);
        let get = |vm: &mut Vm, _: &spook_js::Call| {
            let Some(world) = world_of(vm) else { return vm.throw_type("The document is gone") };
            super::highlights::registry(&mut Cx::new(vm, &world))
        };
        accessor(vm, object, "highlights", flags, get, None);
    }
    let (global, key) = (vm.global(), vm.key("CSS"));
    if world_of(vm).is_some_and(|world| !world.is_worker()) {
        super::typed::install_factories(vm, object);
    }
    vm.define_value(global, key, object.into(), Flags::HIDDEN);
}

fn supports(cx: &mut Cx) -> JsResult {
    let first = cx.string(0)?;
    if cx.arg_count() == 1 {
        return Ok(spook_css::supports(&first).into());
    }
    let value = cx.string(1)?;
    let name = if first.starts_with("--") { first } else { first.to_ascii_lowercase() };
    Ok(spook_css::value_text(&name, &value).is_some().into())
}

/// <https://drafts.css-houdini.org/css-properties-values-api/#the-registerproperty-function>
fn register(cx: &mut Cx) -> JsResult {
    let Some(definition) = cx.arg(0).as_object() else {
        return cx.vm.throw_type("The definition is not an object");
    };
    let definition = Some(definition);
    // In the order of their names.
    let inherits = match cx.member(definition, "inherits")? {
        Some(value) => cx.vm.to_boolean(value),
        None => true,
    };
    let initial = cx.member_string(definition, "initialValue")?;
    let Some(name) = cx.member_string(definition, "name")? else {
        return cx.vm.throw_type("The definition has no name");
    };
    let syntax = cx.member_string(definition, "syntax")?;
    if !is_custom_name(&name) {
        return cx.throw("SyntaxError", "The name does not start with two dashes");
    }
    let Some(syntax) = Syntax::parse(syntax.as_deref().unwrap_or("*")) else {
        return cx.throw("SyntaxError", "The syntax is not valid");
    };
    let document = cx.window().document.get();
    let base = cx.world.base_url(document);
    let absolute = |address: &str| base.join(address).ok().map(String::from);
    let Some(own) = Registration::parse(&name, syntax, inherits, initial.as_deref(), &absolute) else {
        return cx.throw(
            "SyntaxError",
            "The initial value does not fit the syntax, or is not the same everywhere",
        );
    };
    if cx.view().register_property(own) {
        Ok(Value::Undefined)
    } else {
        cx.throw("InvalidModificationError", "The property is registered already")
    }
}

fn escape(cx: &mut Cx) -> JsResult {
    let text = escaped(&cx.string(0)?);
    cx.new_string(&text)
}

/// <https://drafts.csswg.org/cssom/#serialize-an-identifier>
pub(crate) fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (index, c) in name.chars().enumerate() {
        let starts = index == 0 || (index == 1 && name.starts_with('-'));
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\x01'..='\x1F' | '\x7F' => out += &format!("\\{:x} ", u32::from(c)),
            '0'..='9' if starts => out += &format!("\\{:x} ", u32::from(c)),
            '-' if name == "-" => out += "\\-",
            '-' | '_' | '\u{80}'.. => out.push(c),
            c if c.is_ascii_alphanumeric() => out.push(c),
            c => out.extend(['\\', c]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_are_escaped() {
        for (name, escaped) in [
            ("a.b", "a\\.b"),
            ("0a", "\\30 a"),
            ("-1", "-\\31 "),
            ("-", "\\-"),
            ("--a é", "--a\\ é"),
            ("\x01\0", "\\1 \u{FFFD}"),
        ] {
            assert_eq!(super::escaped(name), escaped);
        }
    }
}
