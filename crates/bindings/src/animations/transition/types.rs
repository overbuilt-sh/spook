//! The set holds all strings. Only valid transition types take part in selectors.

use crate::webidl::Member::{Get, Method, SetLike};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

struct Types {
    root: NodeId,
    names: RefCell<Vec<String>>,
    active: Cell<bool>,
}

impl State for Types {}

impl Types {
    fn changed(&self, cx: &Cx) {
        if self.active.get()
            && let Some(root) = cx.world.document.borrow_mut().element_mut(self.root)
        {
            let names = self.names.borrow();
            let valid = names.iter().filter(|s| spook_css::valid_view_type(s)).cloned().collect();
            root.extra_mut().view_types = Some(Arc::new(valid));
        }
    }
}

pub fn create(cx: &mut Cx, root: NodeId, names: Vec<String>) -> JsResult {
    let types = Types { root, names: RefCell::new(names), active: Cell::new(true) };
    types.changed(cx);
    cx.create("ViewTransitionTypeSet", types)
}

pub fn deactivate(cx: &Cx, object: Value) {
    if let Some(types) = cx.state_of::<Types>(object)
        && types.active.replace(false)
        && let Some(root) = cx.world.document.borrow_mut().element_mut(types.root)
    {
        root.extra_mut().view_types = None;
    }
}

pub const TYPE_SET: Interface = interface("ViewTransitionTypeSet").members(&[
    Get("size", |cx| Ok(cx.state::<Types>()?.names.borrow().len().into())),
    Method("has", 1, |cx| {
        let name = cx.string(0)?;
        Ok(cx.state::<Types>()?.names.borrow().contains(&name).into())
    }),
    Method("add", 1, |cx| {
        let name = cx.string(0)?;
        let types = cx.state::<Types>()?;
        if !types.names.borrow().contains(&name) {
            types.names.borrow_mut().push(name);
            types.changed(cx);
        }
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let name = cx.string(0)?;
        let types = cx.state::<Types>()?;
        let index = types.names.borrow().iter().position(|known| *known == name);
        if let Some(index) = index {
            types.names.borrow_mut().remove(index);
            types.changed(cx);
        }
        Ok(index.is_some().into())
    }),
    Method("clear", 0, |cx| {
        let types = cx.state::<Types>()?;
        types.names.take();
        types.changed(cx);
        Ok(Value::Undefined)
    }),
    SetLike(|cx| {
        let types = cx.state::<Types>()?;
        let names = types.names.borrow();
        let pairs = names.iter().map(|name| {
            let value = cx.vm.new_string(name);
            (value, value)
        });
        Ok(pairs.collect())
    }),
]);
