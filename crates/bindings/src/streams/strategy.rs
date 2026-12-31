//! <https://streams.spec.whatwg.org/#qs>

use super::{callback, range_error};
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// What a script said about the size of a queue.
pub struct Strategy {
    high_water_mark: Option<f64>,
    /// A function that measures chunks. All count as 1 if it is undefined.
    pub size: Value,
}

impl Strategy {
    pub fn from_argument(cx: &mut Cx, index: usize) -> JsResult<Self> {
        let dict = cx.dict(index)?;
        let high_water_mark =
            cx.member(dict, "highWaterMark")?.map(|mark| cx.vm.to_number(mark)).transpose()?;
        Ok(Self { high_water_mark, size: callback(cx, dict, "size")? })
    }

    /// <https://streams.spec.whatwg.org/#validate-and-normalize-high-water-mark>
    pub fn high_water_mark(&self, cx: &mut Cx, default: f64) -> JsResult<f64> {
        match self.high_water_mark {
            Some(mark) if mark.is_nan() || mark < 0.0 => range_error(cx, "The high water mark is not valid"),
            mark => Ok(mark.unwrap_or(default)),
        }
    }
}

pub fn chunk_size(cx: &mut Cx, size: Value, chunk: Value) -> JsResult<f64> {
    if size.is_undefined() {
        return Ok(1.0);
    }
    let size = cx.vm.call(size, Value::Undefined, &[chunk])?;
    cx.vm.to_number(size)
}

/// <https://streams.spec.whatwg.org/#queue-with-sizes>
#[derive(Default)]
pub struct Queue {
    chunks: RefCell<VecDeque<(Value, f64)>>,
    pub total: Cell<f64>,
}

impl Queue {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.chunks.borrow().iter().for_each(|(chunk, _)| tracer.value(*chunk));
        tracer.add_bytes(self.chunks.borrow().len() * size_of::<(Value, f64)>());
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.borrow().is_empty()
    }

    pub fn peek(&self) -> Option<Value> {
        self.chunks.borrow().front().map(|(chunk, _)| *chunk)
    }

    pub fn push(&self, cx: &mut Cx, chunk: Value, size: f64) -> JsResult<()> {
        if !size.is_finite() || size < 0.0 {
            return range_error(cx, "The size of a chunk is not valid");
        }
        self.chunks.borrow_mut().push_back((chunk, size));
        self.total.set(self.total.get() + size);
        Ok(())
    }

    pub fn pop(&self, cx: &mut Cx) -> Option<Value> {
        let (chunk, size) = self.chunks.borrow_mut().pop_front()?;
        // Rounding may make it negative.
        self.total.set((self.total.get() - size).max(0.0));
        cx.hold(&[chunk]);
        Some(chunk)
    }

    pub fn reset(&self) {
        self.chunks.take();
        self.total.set(0.0);
    }
}

struct Mark(f64);

impl State for Mark {}

fn construct(cx: &mut Cx) -> JsResult {
    let dict = cx.dict(0)?;
    match cx.member(dict, "highWaterMark")? {
        Some(mark) => {
            let mark = cx.vm.to_number(mark)?;
            cx.construct(Mark(mark))
        }
        None => cx.type_error("The strategy has no highWaterMark"),
    }
}

fn high_water_mark(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<Mark>()?.0.into())
}

/// The `size` function, which all strategies of a window share.
fn size_function(cx: &mut Cx, name: &'static str, f: fn(&mut Cx, Value) -> JsResult) -> JsResult {
    cx.in_own_realm(|cx| {
        cx.this = cx.window().global.into();
        cx.cached(name, |cx| {
            let size =
                cx.vm.new_function_from("size", if name == "count size" { 0 } else { 1 }, move |vm, call| {
                    let chunk = call.arg(vm, 0);
                    match crate::webidl::world_of(vm) {
                        Some(world) => f(&mut Cx::new(vm, &world), chunk),
                        None => Ok(Value::Undefined),
                    }
                });
            Ok(size.into())
        })
    })
}

pub const BYTE_LENGTH: Interface =
    interface("ByteLengthQueuingStrategy").everywhere().constructor(1, construct).members(&[
        Get("highWaterMark", high_water_mark),
        Get("size", |cx| {
            size_function(cx, "byte length size", |cx, chunk| {
                let key = cx.vm.key("byteLength");
                let chunk = cx.vm.to_object(chunk)?;
                cx.vm.get(chunk, key)
            })
        }),
    ]);

pub const COUNT: Interface =
    interface("CountQueuingStrategy").everywhere().constructor(1, construct).members(&[
        Get("highWaterMark", high_water_mark),
        Get("size", |cx| size_function(cx, "count size", |_, _| Ok(1.0.into()))),
    ]);
