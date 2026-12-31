//! <https://streams.spec.whatwg.org/#ts-class> and
//! <https://streams.spec.whatwg.org/#ts-default-controller-class>

use super::compression::{self, Compress};
use super::controller::{self, Controller as ReadableController};
use super::readable::{self, Readable};
use super::source::Source;
use super::strategy::Strategy;
use super::text::{self, Decode, Encode};
use super::writable::{self, Sink, Writable};
use super::{
    callback, data, invoke, new_promise, new_type_error, number_or_null, object_argument, promise_of,
    range_error, react, reject, resolve, resolved,
};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{Error, JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
pub struct Transform {
    readable: Cell<Value>,
    writable: Cell<Value>,
    controller: Cell<Value>,
    backpressure: Cell<bool>,
    /// The promise for the next change of that.
    change: Cell<Value>,
}

impl State for Transform {
    fn trace(&self, tracer: &mut Tracer) {
        for value in [&self.readable, &self.writable, &self.controller, &self.change] {
            tracer.value(value.get());
        }
    }
}

/// What a stream does with its chunks:
/// <https://streams.spec.whatwg.org/#transformer-api>
#[derive(Clone, Default)]
pub enum Transformer {
    #[default]
    None,
    /// An object of a script and its methods, which may be undefined.
    Script {
        object: Value,
        transform: Value,
        flush: Value,
        cancel: Value,
    },
    Encode(Rc<Encode>),
    Decode(Rc<Decode>),
    Compress(Rc<Compress>),
}

impl Transformer {
    /// Passes chunks on as they are.
    pub const IDENTITY: Self = Self::Script {
        object: Value::Undefined,
        transform: Value::Undefined,
        flush: Value::Undefined,
        cancel: Value::Undefined,
    };
}

#[derive(Default)]
struct Controller {
    stream: Value,
    transformer: RefCell<Transformer>,
    /// The promise for the end, once something asked for it.
    finish: Cell<Value>,
}

impl State for Controller {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream);
        tracer.value(self.finish.get());
        if let Transformer::Script { object, transform, flush, cancel } = &*self.transformer.borrow() {
            [object, transform, flush, cancel].into_iter().for_each(|v| tracer.value(*v));
        }
    }
}

fn controller_of(cx: &Cx, stream: Value) -> Rc<Controller> {
    data(cx, data::<Transform>(cx, stream).controller.get())
}

fn readable_controller(cx: &Cx, stream: Value) -> Value {
    data::<Readable>(cx, data::<Transform>(cx, stream).readable.get()).controller.get()
}

/// A stream that the browser transforms.
pub fn create(cx: &mut Cx, transformer: Transformer) -> JsResult {
    let stream = cx.create("TransformStream", Transform::default())?;
    let ready = resolved(cx, Value::Undefined);
    set_up(cx, stream, ready, (1.0, Value::Undefined), (0.0, Value::Undefined))?;
    set_up_controller(cx, stream, transformer)?;
    Ok(stream)
}

/// A stream whose sides are there already, and connected elsewhere.
pub fn from_sides(cx: &mut Cx, readable: Value, writable: Value) -> JsResult {
    let state = Transform { readable: readable.into(), writable: writable.into(), ..Transform::default() };
    cx.create("TransformStream", state)
}

pub fn is_transform(cx: &Cx, value: Value) -> bool {
    cx.state_of::<Transform>(value).is_some()
}

/// Both sides of a transform.
pub fn sides(cx: &Cx, stream: Value) -> (Value, Value) {
    let state = data::<Transform>(cx, stream);
    (state.readable.get(), state.writable.get())
}

/// <https://streams.spec.whatwg.org/#initialize-transform-stream>
fn set_up(
    cx: &mut Cx,
    stream: Value,
    started: Value,
    (write_mark, write_size): (f64, Value),
    (read_mark, read_size): (f64, Value),
) -> JsResult<()> {
    let writable = writable::create(cx, Sink::Transform(stream), write_mark, write_size, started)?;
    let state = data::<Transform>(cx, stream);
    state.writable.set(writable);
    let readable = readable::create(cx, Source::Transform(stream), read_mark, read_size, started)?;
    state.readable.set(readable);
    set_backpressure(cx, stream, true);
    Ok(())
}

fn set_up_controller(cx: &mut Cx, stream: Value, transformer: Transformer) -> JsResult {
    let controller = Controller { stream, transformer: RefCell::new(transformer), ..Controller::default() };
    let controller = cx.create("TransformStreamDefaultController", controller)?;
    data::<Transform>(cx, stream).controller.set(controller);
    Ok(controller)
}

/// <https://streams.spec.whatwg.org/#transform-stream-set-backpressure>
fn set_backpressure(cx: &mut Cx, stream: Value, backpressure: bool) {
    let state = data::<Transform>(cx, stream);
    resolve(cx, state.change.get(), Value::Undefined);
    state.change.set(new_promise(cx));
    state.backpressure.set(backpressure);
}

/// <https://streams.spec.whatwg.org/#transform-stream-error-writable-and-unblock-write>
fn error_writable(cx: &mut Cx, stream: Value, reason: Value) {
    controller_of(cx, stream).transformer.take();
    writable::error_stream(cx, data::<Transform>(cx, stream).writable.get(), reason);
    unblock_write(cx, stream);
}

fn unblock_write(cx: &mut Cx, stream: Value) {
    if data::<Transform>(cx, stream).backpressure.get() {
        set_backpressure(cx, stream, false);
    }
}

/// <https://streams.spec.whatwg.org/#transform-stream-error>
fn error(cx: &mut Cx, stream: Value, reason: Value) {
    let readable = readable_controller(cx, stream);
    controller::error(cx, readable, reason);
    error_writable(cx, stream, reason);
}

/// <https://streams.spec.whatwg.org/#transform-stream-default-controller-enqueue>
pub fn enqueue(cx: &mut Cx, stream: Value, chunk: Value) -> JsResult<()> {
    let controller = readable_controller(cx, stream);
    let state = data::<ReadableController>(cx, controller);
    if !state.is_open(cx) {
        return cx.type_error("The readable side is closed already");
    }
    if let Err(problem) = controller::enqueue(cx, controller, chunk) {
        if let Error::Exception(reason) = problem {
            error_writable(cx, stream, reason);
            let readable = data::<Transform>(cx, stream).readable.get();
            if let readable::Status::Errored(reason) = data::<Readable>(cx, readable).state.get() {
                return Err(Error::Exception(reason));
            }
        }
        return Err(problem);
    }
    let backpressure = state.has_backpressure(cx);
    if backpressure != data::<Transform>(cx, stream).backpressure.get() {
        set_backpressure(cx, stream, backpressure);
    }
    Ok(())
}

// What the writable side does.

pub fn write(cx: &mut Cx, stream: Value, chunk: Value) -> Value {
    let state = data::<Transform>(cx, stream);
    if !state.backpressure.get() {
        return perform(cx, stream, chunk);
    }
    react(cx, state.change.get(), &[stream, chunk], |cx, values, _| {
        let writable = data::<Transform>(cx, values[0]).writable.get();
        if let writable::Status::Erroring(reason) = data::<Writable>(cx, writable).state.get() {
            return Err(Error::Exception(reason));
        }
        Ok(perform(cx, values[0], values[1]))
    })
}

/// <https://streams.spec.whatwg.org/#transform-stream-default-controller-perform-transform>
fn perform(cx: &mut Cx, stream: Value, chunk: Value) -> Value {
    let controller = data::<Transform>(cx, stream).controller.get();
    let transformer = controller_of(cx, stream).transformer.borrow().clone();
    let result = match transformer {
        Transformer::Script { object, transform, .. } if !transform.is_undefined() => {
            invoke(cx, transform, object, &[chunk, controller])
        }
        Transformer::Script { .. } => {
            let result = enqueue(cx, stream, chunk).map(|()| Value::Undefined);
            promise_of(cx, result)
        }
        Transformer::Encode(state) => {
            let result = text::encode(cx, stream, &state, chunk);
            promise_of(cx, result)
        }
        Transformer::Decode(state) => {
            let result = text::decode(cx, stream, &state, chunk);
            promise_of(cx, result)
        }
        Transformer::Compress(state) => compression::write(cx, stream, &state, chunk),
        Transformer::None => resolved(cx, Value::Undefined),
    };
    react(cx, result, &[stream], |cx, values, result| match result {
        Ok(_) => Ok(Value::Undefined),
        Err(reason) => {
            error(cx, values[0], reason);
            Err(Error::Exception(reason))
        }
    })
}

pub fn abort(cx: &mut Cx, stream: Value, reason: Value) -> Value {
    finish(cx, stream, reason, cancel_transformer, |cx, stream, reason, result| {
        let transform = data::<Transform>(cx, stream);
        let readable = data::<Readable>(cx, transform.readable.get());
        match (result, readable.state.get()) {
            (Ok(()), readable::Status::Errored(reason)) => Err(reason),
            (result, _) => {
                let reason = result.err().unwrap_or(reason);
                controller::error(cx, readable.controller.get(), reason);
                result
            }
        }
    })
}

pub fn close(cx: &mut Cx, stream: Value) -> Value {
    let flush = |cx: &mut Cx, stream: Value, transformer: &Transformer, _| match transformer {
        Transformer::Script { object, flush, .. } => {
            let controller = data::<Transform>(cx, stream).controller.get();
            invoke(cx, *flush, *object, &[controller])
        }
        Transformer::Encode(state) => {
            let result = text::flush_encoder(cx, stream, state);
            promise_of(cx, result)
        }
        Transformer::Decode(state) => {
            let result = text::flush_decoder(cx, stream, state);
            promise_of(cx, result)
        }
        Transformer::Compress(state) => {
            let result = compression::flush(cx, stream, state);
            promise_of(cx, result)
        }
        Transformer::None => resolved(cx, Value::Undefined),
    };
    finish(cx, stream, Value::Undefined, flush, |cx, stream, _, result| {
        let transform = data::<Transform>(cx, stream);
        let readable = data::<Readable>(cx, transform.readable.get());
        match (result, readable.state.get()) {
            (Ok(()), readable::Status::Errored(reason)) => return Err(reason),
            (Ok(()), _) => controller::close(cx, readable.controller.get()),
            (Err(reason), _) => controller::error(cx, readable.controller.get(), reason),
        }
        result
    })
}

// What the readable side does.

pub fn pull(cx: &mut Cx, stream: Value) -> Value {
    set_backpressure(cx, stream, false);
    data::<Transform>(cx, stream).change.get()
}

pub fn cancel(cx: &mut Cx, stream: Value, reason: Value) -> Value {
    finish(cx, stream, reason, cancel_transformer, |cx, stream, reason, result| {
        let writable = data::<Transform>(cx, stream).writable.get();
        match (result, data::<Writable>(cx, writable).state.get()) {
            (Ok(()), writable::Status::Errored(reason)) => Err(reason),
            (result, _) => {
                writable::error_stream(cx, writable, result.err().unwrap_or(reason));
                unblock_write(cx, stream);
                result
            }
        }
    })
}

type LastStep = fn(&mut Cx, Value, &Transformer, Value) -> Value;
type AfterStep = fn(&mut Cx, Value, Value, Result<(), Value>) -> Result<(), Value>;

fn cancel_transformer(cx: &mut Cx, _: Value, transformer: &Transformer, reason: Value) -> Value {
    match transformer {
        Transformer::Script { object, cancel, .. } => invoke(cx, *cancel, *object, &[reason]),
        _ => resolved(cx, Value::Undefined),
    }
}

/// The last thing a transformer does. The first side that ends decides what it
/// is; the other one only waits for it.
fn finish(cx: &mut Cx, stream: Value, reason: Value, last: LastStep, after: AfterStep) -> Value {
    let controller = controller_of(cx, stream);
    if !controller.finish.get().is_undefined() {
        return controller.finish.get();
    }
    let promise = new_promise(cx);
    controller.finish.set(promise);
    let transformer = controller.transformer.borrow().clone();
    let done = last(cx, stream, &transformer, reason);
    controller.transformer.take();
    react(cx, done, &[stream, reason, promise], move |cx, values, result| {
        match after(cx, values[0], values[1], result.map(|_| ())) {
            Ok(()) => resolve(cx, values[2], Value::Undefined),
            Err(reason) => reject(cx, values[2], reason),
        }
        Ok(Value::Undefined)
    });
    promise
}

fn construct(cx: &mut Cx) -> JsResult {
    let object = object_argument(cx, 0)?;
    let write_strategy = Strategy::from_argument(cx, 1)?;
    let read_strategy = Strategy::from_argument(cx, 2)?;
    let cancel = callback(cx, object, "cancel")?;
    let flush = callback(cx, object, "flush")?;
    let readable_type = cx.member(object, "readableType")?;
    let start = callback(cx, object, "start")?;
    let transform = callback(cx, object, "transform")?;
    if readable_type.is_some() || cx.member(object, "writableType")?.is_some() {
        return range_error(cx, "The type of the stream is not known");
    }
    let read_mark = read_strategy.high_water_mark(cx, 0.0)?;
    let write_mark = write_strategy.high_water_mark(cx, 1.0)?;
    let object = object.map_or(Value::Null, Value::Object);
    let stream = cx.construct(Transform::default())?;
    let started = new_promise(cx);
    set_up(cx, stream, started, (write_mark, write_strategy.size), (read_mark, read_strategy.size))?;
    let transformer = Transformer::Script { object, transform, flush, cancel };
    let controller = set_up_controller(cx, stream, transformer)?;
    let result = if start.is_undefined() { start } else { cx.vm.call(start, object, &[controller])? };
    resolve(cx, started, result);
    Ok(stream)
}

pub const TRANSFORM_STREAM: Interface =
    interface("TransformStream").everywhere().constructor(0, construct).members(&[
        Get("readable", |cx| Ok(cx.state::<Transform>()?.readable.get())),
        Get("writable", |cx| Ok(cx.state::<Transform>()?.writable.get())),
    ]);

pub const TRANSFORM_CONTROLLER: Interface =
    interface("TransformStreamDefaultController").everywhere().members(&[
        Get("desiredSize", |cx| {
            let stream = cx.state::<Controller>()?.stream;
            let controller = readable_controller(cx, stream);
            Ok(number_or_null(data::<ReadableController>(cx, controller).desired_size(cx)))
        }),
        Method("enqueue", 0, |cx| {
            let stream = cx.state::<Controller>()?.stream;
            enqueue(cx, stream, cx.arg(0))?;
            Ok(Value::Undefined)
        }),
        Method("error", 0, |cx| {
            let stream = cx.state::<Controller>()?.stream;
            error(cx, stream, cx.arg(0));
            Ok(Value::Undefined)
        }),
        Method("terminate", 0, |cx| {
            let stream = cx.state::<Controller>()?.stream;
            let readable = readable_controller(cx, stream);
            controller::close(cx, readable);
            let reason = new_type_error(cx, "The stream was terminated");
            error_writable(cx, stream, reason);
            Ok(Value::Undefined)
        }),
    ]);
