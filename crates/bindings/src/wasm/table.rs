//! <https://webassembly.github.io/spec/js-api/#tables>

use super::value::{default_value, is_hidden, to_script, to_wasm};
use super::{Machine, address, count, is_given};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer};
use spook_wasm::{Limits, Reached, Table, TableType, ValType};
use std::rc::Rc;

pub struct TableState {
    machine: Rc<Machine>,
    pub table: Table,
}

impl State for TableState {
    fn trace(&self, tracer: &mut Tracer) {
        self.machine.trace(Reached::Table(self.table), tracer);
    }
}

pub fn object(cx: &mut Cx, table: Table) -> JsResult {
    let machine = cx.world.wasm.clone();
    let reached = Reached::Table(table);
    if let Some(object) = machine.object(cx.vm, reached) {
        return Ok(object);
    }
    let object = cx.create("Table", TableState { machine: machine.clone(), table })?;
    machine.set_object(reached, object);
    Ok(object)
}

fn construct(cx: &mut Cx) -> JsResult {
    let descriptor = address::descriptor(cx)?;
    // In the order of their names.
    let is_64 = address::is_64(cx, descriptor)?;
    let element = match cx.member_string(Some(descriptor), "element")?.as_deref() {
        Some("anyfunc" | "funcref") => ValType::FUNC,
        Some("externref") => ValType::EXTERN,
        _ => return cx.type_error("The table's element type is not 'anyfunc' or 'externref'"),
    };
    let limits = address::limits(cx, descriptor, is_64)?;
    if limits.max.is_some_and(|max| max < limits.min) {
        return cx.vm.throw_range("The initial size is above the maximum");
    }
    let machine = cx.world.wasm.clone();
    machine.scope(|| {
        let value = if is_given(cx, 1) {
            to_wasm(cx.vm, &machine, cx.arg(1), element)?
        } else {
            default_value(cx.vm, &machine, element)?
        };
        let table = element.as_ref().and_then(|element| {
            machine.store.borrow_mut().new_table(TableType { limits, is_64, element }, value)
        });
        let Some(table) = table else { return cx.vm.throw_range("The table cannot be that large") };
        count(cx.vm, limits.min as usize * 8);
        machine.hold(Reached::Table(table));
        let object = cx.construct(TableState { machine: machine.clone(), table })?;
        machine.set_object(Reached::Table(table), object);
        Ok(object)
    })
}

/// The table and its type, for scripts that want to use its elements.
fn elements(cx: &mut Cx) -> JsResult<(Rc<TableState>, TableType, ValType)> {
    let state = cx.state::<TableState>()?;
    let ty = state.machine.store.borrow().table_type(state.table);
    let element = ValType::Ref(ty.element);
    if is_hidden(element) {
        return cx.type_error("Scripts cannot use values of type exnref");
    }
    Ok((state, ty, element))
}

pub const TABLE: Interface =
    interface("Table").in_namespace("WebAssembly").constructor(1, construct).members(&[
        Method("grow", 1, |cx| {
            let state = cx.state::<TableState>()?;
            let (machine, ty) = (&state.machine, state.machine.store.borrow().table_type(state.table));
            let element = ValType::Ref(ty.element);
            let delta = address::read(cx, cx.arg(0), ty.is_64)?;
            machine.scope(|| {
                let value = if is_given(cx, 1) {
                    to_wasm(cx.vm, machine, cx.arg(1), element)?
                } else {
                    default_value(cx.vm, machine, element)?
                };
                let old = machine.store.borrow_mut().grow_table(state.table, delta, value);
                let Some(old) = old else {
                    return cx.vm.throw_range("The table cannot grow by that much");
                };
                count(cx.vm, delta as usize * 8);
                Ok(address::write(cx.vm, old, ty.is_64))
            })
        }),
        Method("get", 1, |cx| {
            let (state, ty, element) = elements(cx)?;
            let index = address::read(cx, cx.arg(0), ty.is_64)?;
            let value = state.machine.store.borrow().table_get(state.table, index);
            match value {
                Some(bits) => Ok(to_script(cx.vm, &state.machine, bits, element)),
                None => cx.vm.throw_range("The table has no such element"),
            }
        }),
        Method("set", 1, |cx| {
            let (state, ty, element) = elements(cx)?;
            let index = address::read(cx, cx.arg(0), ty.is_64)?;
            let machine = &state.machine;
            machine.scope(|| {
                let value = if is_given(cx, 1) {
                    to_wasm(cx.vm, machine, cx.arg(1), element)?
                } else {
                    default_value(cx.vm, machine, element)?
                };
                if !machine.store.borrow_mut().table_set(state.table, index, value) {
                    return cx.vm.throw_range("The table has no such element");
                }
                Ok(spook_js::Value::Undefined)
            })
        }),
        // <https://github.com/WebAssembly/js-types>
        Method("type", 0, |cx| {
            let state = cx.state::<TableState>()?;
            let ty = state.machine.store.borrow().table_type(state.table);
            let object = address::limits_object(cx, ty.limits, ty.is_64);
            let element = cx.vm.new_string(&ValType::Ref(ty.element).to_string());
            cx.put(object, "element", element);
            Ok(object.into())
        }),
        Get("length", |cx| {
            let state = cx.state::<TableState>()?;
            let TableType { limits: Limits { min, .. }, is_64, .. } =
                state.machine.store.borrow().table_type(state.table);
            Ok(address::write(cx.vm, min, is_64))
        }),
    ]);
