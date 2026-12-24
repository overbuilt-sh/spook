//! `Intl.ListFormat`

use super::*;
use crate::intl::Choice;
use crate::intl::list::{ListFormat, ListStyle, ListType, Piece};
use crate::string::StringBuilder;

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "ListFormat", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("format", 1, |vm, call| {
                let (format, items) = arguments(vm, call)?;
                let mut out = StringBuilder::new();
                for piece in pieces(&format, &items) {
                    match piece {
                        Piece::Literal(text) => out.push_str(&text),
                        Piece::Item(index) => out.push(&items[index]),
                    }
                }
                Ok(vm.new_js_string(out.finish()))
            }),
            ("formatToParts", 1, |vm, call| {
                let (format, items) = arguments(vm, call)?;
                let parts = pieces(&format, &items).into_iter().map(|piece| {
                    let (kind, text) = match piece {
                        Piece::Literal(text) => ("literal", JsString::from(text.as_str())),
                        Piece::Item(index) => ("element", items[index].clone()),
                    };
                    let part = vm.new_object();
                    let (kind, text) = (vm.new_string(kind), vm.new_js_string(text));
                    vm.put_value(part, "type", kind);
                    vm.put_value(part, "value", text);
                    part.into()
                });
                let parts = parts.collect();
                Ok(vm.new_array(parts).into())
            }),
            ("resolvedOptions", 0, |vm, call| {
                let format = this_format(vm, call)?;
                let mut out = Properties::new(vm);
                out.text("locale", &format.locale);
                out.text("type", format.list_type.name());
                out.text("style", format.style.name());
                Ok(out.finish())
            }),
        ],
    );
    vm.intrinsics_mut().intl_list_format_prototype = prototype;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.ListFormat")?;
    let prototype = prototype_of(vm, call, |i| i.intl_list_format_prototype)?;
    let requested = locale_list(vm, call.arg(vm, 0))?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    read_matcher(vm, &options)?;
    let resolved = resolve(vm, &requested, &[]);
    let list_type = options.choice(vm, "type")?.unwrap_or(ListType::Conjunction);
    let style = options.choice(vm, "style")?.unwrap_or(ListStyle::Long);
    let format = ListFormat::new(resolved.locale, &resolved.data, list_type, style);
    let kind = new_object(Service::ListFormat(Rc::new(format)));
    Ok(vm.heap.new_object(Some(prototype), kind).into())
}

fn this_format(vm: &mut Vm, call: &Call) -> JsResult<Rc<ListFormat>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::ListFormat(format) => Some(format),
        _ => None,
    });
    match found {
        Some(format) => Ok(format),
        None => vm.wrong_receiver("Intl.ListFormat.prototype method", call.this()),
    }
}

/// The format and the texts of the list. `StringListFromIterable`
fn arguments(vm: &mut Vm, call: &Call) -> JsResult<(Rc<ListFormat>, Vec<JsString>)> {
    let format = this_format(vm, call)?;
    let mut items = Vec::new();
    let list = call.arg(vm, 0);
    if !list.is_undefined() {
        let record = vm.get_iterator(list)?;
        while let Some(value) = vm.iterator_step(record)? {
            let Value::String(id) = value else {
                let error = vm.throw_type::<()>("Iterable yielded a value that is not a string");
                return match error {
                    Err(error) => vm.close_after_error(record.iterator, error),
                    Ok(()) => Ok((format, items)),
                };
            };
            items.push(vm.heap.string(id).clone());
        }
    }
    Ok((format, items))
}

fn pieces(format: &ListFormat, items: &[JsString]) -> Vec<Piece> {
    let texts: Vec<String> = items.iter().map(ToString::to_string).collect();
    format.pieces(&texts)
}
