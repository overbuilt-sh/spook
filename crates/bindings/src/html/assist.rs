//! What screen readers and voice control do for the user. Pages cannot tell it
//! from the mouse and the keyboard, as it is up to people how they use a page.

use super::{activation, choices, focus, forms, input, user_activation};
use crate::dom::events;
use crate::editing::typing;
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::Vm;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Assist {
    Press,
    Focus,
    /// Puts this into a field, in place of what is there.
    Write(String),
    /// Moves a slider and the like.
    SetValue(f64),
}

/// Does something with an element, if that is still there.
pub fn assist(vm: &mut Vm, world: &Rc<World>, node: NodeId, what: &Assist) {
    let is_there = {
        let document = world.document.borrow();
        document.element(node).is_some() && document.is_connected(node) && !document.is_disabled(node)
    };
    if !is_there {
        return;
    }
    world.task(vm, |cx| {
        let window = cx.window();
        user_activation::notify(cx, &window);
        match what {
            Assist::Press => press(cx, node),
            Assist::Focus => take_focus(cx, node),
            Assist::Write(text) => write(cx, node, text),
            Assist::SetValue(value) => set_value(cx, node, *value),
        }
    });
}

fn take_focus(cx: &mut Cx, node: NodeId) {
    if let Some(node) = focus::delegate(cx, node) {
        focus::set(cx, Some(node), true);
        cx.view_of(node).reveal(node);
    }
}

fn press(cx: &mut Cx, node: NodeId) {
    let select = {
        let document = cx.world.document.borrow();
        let is_select = document.element(node).is_some_and(|element| element.is_html("select"));
        if is_select { Some(node) } else { document.select_of(node) }
    };
    take_focus(cx, node);
    match select {
        Some(select) => choices::press(cx, select, node, true),
        None => activation::press(cx, node),
    }
}

fn write(cx: &mut Cx, node: NodeId, text: &str) {
    take_focus(cx, node);
    let end = {
        let mut document = cx.world.document.borrow_mut();
        if document.is_editing_host(node) {
            None
        } else {
            let end = crate::dom::text::length(&forms::value(&document, node));
            let field = document.element_mut(node).filter(|element| element.is_text_control());
            let Some(field) = field else { return };
            field.extra_mut().selection = (0, end);
            Some(end)
        }
    };
    match end {
        Some(_) => _ = input::type_in(cx, node, input::Typed::Text(text)),
        None => {
            let document = cx.window().document.get();
            typing::select_all(cx, document);
            typing::insert(cx, node, text);
        }
    }
}

fn set_value(cx: &mut Cx, node: NodeId, value: f64) {
    let before = forms::value(&cx.world.document.borrow(), node);
    let is_number = {
        let document = cx.world.document.borrow();
        let is_number = |kind: &str| matches!(kind, "range" | "number");
        document.element(node).is_some_and(|e| e.is_html("input") && is_number(e.input_type()))
    };
    if !is_number || !value.is_finite() {
        return;
    }
    forms::set_value(cx, node, &value.to_string());
    if forms::value(&cx.world.document.borrow(), node) != before {
        activation::fire_input(cx, node);
        events::fire_at(cx, node, "change", true, false);
    }
}
