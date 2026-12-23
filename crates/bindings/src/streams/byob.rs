//! <https://streams.spec.whatwg.org/#rs-byob-request-class>

use super::bytes::{View, respond, respond_with_new_view};
use super::whole_number;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;

pub struct ByobRequest {
    /// Undefined once this was answered.
    pub controller: Cell<Value>,
    /// Null once this was answered.
    pub view: Cell<Value>,
}

impl State for ByobRequest {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.controller.get());
        tracer.value(self.view.get());
    }
}

fn controller(cx: &mut Cx) -> JsResult {
    let controller = cx.state::<ByobRequest>()?.controller.get();
    if controller.is_undefined() { cx.type_error("The request was answered already") } else { Ok(controller) }
}

pub const BYOB_REQUEST: Interface = interface("ReadableStreamBYOBRequest").everywhere().members(&[
    Get("view", |cx| Ok(cx.state::<ByobRequest>()?.view.get())),
    Method("respond", 1, |cx| {
        let count = whole_number(cx, cx.arg(0))?;
        let controller = controller(cx)?;
        respond(cx, controller, count)?;
        Ok(Value::Undefined)
    }),
    Method("respondWithNewView", 1, |cx| {
        let view = View::new(cx, cx.arg(0))?;
        let controller = controller(cx)?;
        if cx.vm.array_buffer_bytes(view.buffer.into()).is_none() {
            return cx.type_error("The buffer is detached");
        }
        respond_with_new_view(cx, controller, &view)?;
        Ok(Value::Undefined)
    }),
]);
