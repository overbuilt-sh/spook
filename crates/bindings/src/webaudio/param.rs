//! `AudioParam`: <https://webaudio.github.io/web-audio-api/#AudioParam>

use super::{double_arg, finish, float_arg, float_of};
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use spook_webaudio::{AutomationRate, NodeId, ParamIndex};
use std::rc::Rc;

pub struct ScriptParam {
    pub context: Rc<super::Context>,
    pub node: NodeId,
    pub index: ParamIndex,
}

impl State for ScriptParam {}

fn this_param(cx: &mut Cx) -> JsResult<Rc<ScriptParam>> {
    cx.state::<ScriptParam>()
}

fn rate_from(cx: &mut Cx, value: Value) -> JsResult<AutomationRate> {
    let name = cx.text(value)?;
    match AutomationRate::from_name(&name) {
        Some(rate) => Ok(rate),
        None => cx.type_error("The automation rate is not a-rate or k-rate"),
    }
}

fn this_or(cx: &mut Cx) -> Value {
    cx.this
}

pub const AUDIO_PARAM: Interface = interface("AudioParam").members(&[
    Attr(
        "value",
        |cx| {
            let param = this_param(cx)?;
            Ok(f64::from(param.context.graph.borrow().param_value(param.node, param.index)).into())
        },
        |cx| {
            let value = float_arg(cx, 0)?;
            let param = this_param(cx)?;
            let result = param.context.graph.borrow_mut().set_param_value(param.node, param.index, value);
            finish(cx, result)?;
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "automationRate",
        |cx| {
            let param = this_param(cx)?;
            let rate = param.context.graph.borrow().param_automation_rate(param.node, param.index);
            cx.new_string(rate.name())
        },
        |cx| {
            let rate = rate_from(cx, cx.arg(0))?;
            let param = this_param(cx)?;
            let result =
                param.context.graph.borrow_mut().set_param_automation_rate(param.node, param.index, rate);
            finish(cx, result)?;
            Ok(Value::Undefined)
        },
    ),
    Get("defaultValue", |cx| {
        let param = this_param(cx)?;
        Ok(f64::from(param.context.graph.borrow().param_default_value(param.node, param.index)).into())
    }),
    Get("minValue", |cx| {
        let param = this_param(cx)?;
        Ok(f64::from(param.context.graph.borrow().param_min_value(param.node, param.index)).into())
    }),
    Get("maxValue", |cx| {
        let param = this_param(cx)?;
        Ok(f64::from(param.context.graph.borrow().param_max_value(param.node, param.index)).into())
    }),
    Method("setValueAtTime", 2, |cx| {
        let value = float_arg(cx, 0)?;
        let time = double_arg(cx, 1)?;
        let param = this_param(cx)?;
        let result =
            param.context.graph.borrow_mut().set_param_value_at_time(param.node, param.index, value, time);
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("linearRampToValueAtTime", 2, |cx| {
        let value = float_arg(cx, 0)?;
        let time = double_arg(cx, 1)?;
        let param = this_param(cx)?;
        let result = param.context.graph.borrow_mut().linear_ramp_param_to_value_at_time(
            param.node,
            param.index,
            value,
            time,
        );
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("exponentialRampToValueAtTime", 2, |cx| {
        let value = float_arg(cx, 0)?;
        let time = double_arg(cx, 1)?;
        let param = this_param(cx)?;
        let result = param.context.graph.borrow_mut().exponential_ramp_param_to_value_at_time(
            param.node,
            param.index,
            value,
            time,
        );
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("setTargetAtTime", 3, |cx| {
        let target = float_arg(cx, 0)?;
        let time = double_arg(cx, 1)?;
        let constant = float_arg(cx, 2)?;
        let param = this_param(cx)?;
        let result = param.context.graph.borrow_mut().set_param_target_at_time(
            param.node,
            param.index,
            target,
            time,
            constant,
        );
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("setValueCurveAtTime", 3, |cx| {
        let items = cx.vm.values_of(cx.arg(0))?;
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            values.push(float_of(cx, item)?);
        }
        let time = double_arg(cx, 1)?;
        let duration = double_arg(cx, 2)?;
        let param = this_param(cx)?;
        let result = param.context.graph.borrow_mut().set_param_value_curve_at_time(
            param.node,
            param.index,
            values,
            time,
            duration,
        );
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("cancelScheduledValues", 1, |cx| {
        let time = double_arg(cx, 0)?;
        let param = this_param(cx)?;
        let result =
            param.context.graph.borrow_mut().cancel_scheduled_param_values(param.node, param.index, time);
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
    Method("cancelAndHoldAtTime", 1, |cx| {
        let time = double_arg(cx, 0)?;
        let param = this_param(cx)?;
        let result =
            param.context.graph.borrow_mut().cancel_and_hold_param_at_time(param.node, param.index, time);
        finish(cx, result)?;
        Ok(this_or(cx))
    }),
]);
