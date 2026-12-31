//! <https://webaudio.github.io/web-audio-api/#AudioParam>

use super::{Context, check, float, to_float, word};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_webaudio::{Fault, Handle, Param, Rate};
use std::rc::Rc;

/// A parameter of a node, which stays as long as this.
pub struct Parameter {
    pub context: Rc<Context>,
    pub node: Rc<Handle>,
    pub index: usize,
}

impl State for Parameter {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.context.object.get());
    }
}

/// The value now, which nobody renders while nothing plays.
fn value(cx: &mut Cx) -> JsResult {
    let this = cx.state::<Parameter>()?;
    let mut graph = this.context.graph();
    let now = graph.time();
    let param = graph.param_mut(this.node.id(), this.index);
    if this.context.is_idle() {
        param.catch_up(now);
    }
    Ok(f64::from(param.value()).into())
}

fn read<T>(cx: &mut Cx, read: impl FnOnce(&Param) -> T) -> JsResult<T> {
    let this = cx.state::<Parameter>()?;
    let graph = this.context.graph();
    Ok(read(&graph.params(this.node.id())[this.index]))
}

/// Changes the parameter, given the time that it is.
fn change(cx: &mut Cx, change: impl FnOnce(&mut Param, f64) -> Result<(), Fault>) -> JsResult {
    let this = cx.state::<Parameter>()?;
    let result = {
        let mut graph = this.context.graph();
        let now = graph.time();
        let param = graph.param_mut(this.node.id(), this.index);
        if this.context.is_idle() {
            param.catch_up(now);
        }
        change(param, now)
    };
    check(cx, result)?;
    Ok(cx.this)
}

/// A time, which must not be negative.
fn time(cx: &mut Cx, index: usize) -> JsResult<f64> {
    cx.double(index)
}

pub const AUDIO_PARAM: Interface = interface("AudioParam").members(&[
    Attr("value", value, |cx| {
        let value = float(cx, 0)?;
        change(cx, |param, now| param.set_value(value, now))
    }),
    Attr(
        "automationRate",
        |cx| {
            let rate = read(cx, Param::rate)?;
            cx.new_string(rate.name())
        },
        |cx| match word(cx, &Rate::ALL, Rate::name)? {
            Some(rate) => change(cx, |param, _| param.set_rate(rate)),
            None => Ok(Value::Undefined),
        },
    ),
    Get("defaultValue", |cx| Ok(f64::from(read(cx, |param| param.traits().default)?).into())),
    Get("minValue", |cx| Ok(f64::from(read(cx, |param| param.traits().least)?).into())),
    Get("maxValue", |cx| Ok(f64::from(read(cx, |param| param.traits().most)?).into())),
    Method("setValueAtTime", 2, |cx| {
        let (value, time) = (float(cx, 0)?, time(cx, 1)?);
        change(cx, |param, now| param.set_value_at(value, time, now))
    }),
    Method("linearRampToValueAtTime", 2, |cx| {
        let (value, time) = (float(cx, 0)?, time(cx, 1)?);
        change(cx, |param, now| param.ramp_to(value, false, time, now))
    }),
    Method("exponentialRampToValueAtTime", 2, |cx| {
        let (value, time) = (float(cx, 0)?, time(cx, 1)?);
        change(cx, |param, now| param.ramp_to(value, true, time, now))
    }),
    Method("setTargetAtTime", 3, |cx| {
        let (value, time, constant) = (float(cx, 0)?, time(cx, 1)?, float(cx, 2)?);
        change(cx, |param, now| param.set_target_at(value, time, constant, now))
    }),
    Method("setValueCurveAtTime", 3, |cx| {
        let values = floats(cx, 0)?;
        let (time, duration) = (time(cx, 1)?, cx.double(2)?);
        change(cx, |param, now| param.set_curve_at(values, time, duration, now))
    }),
    Method("cancelScheduledValues", 1, |cx| {
        let time = time(cx, 0)?;
        change(cx, |param, now| param.cancel(time, now))
    }),
    Method("cancelAndHoldAtTime", 1, |cx| {
        let time = time(cx, 0)?;
        change(cx, |param, now| param.cancel_and_hold(time, now))
    }),
]);

/// A `sequence<float>` argument.
pub fn floats(cx: &mut Cx, index: usize) -> JsResult<Vec<f32>> {
    let value = cx.arg(index);
    to_floats(cx, value)
}

pub fn to_floats(cx: &mut Cx, value: Value) -> JsResult<Vec<f32>> {
    let world = cx.world.clone();
    cx.vm.convert_sequence(value, |vm, item| to_float(&mut Cx::new(vm, &world), item))
}

pub fn to_doubles(cx: &mut Cx, value: Value) -> JsResult<Vec<f64>> {
    let world = cx.world.clone();
    cx.vm.convert_sequence(value, |vm, item| Cx::new(vm, &world).finite(item))
}
