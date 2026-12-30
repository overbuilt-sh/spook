//! When effects play: <https://drafts.csswg.org/web-animations/#the-effecttiming-dictionaries>

use crate::webidl::Cx;
use spook_animation::Timing;
use spook_css::easing::Easing;
use spook_css::motion::{DIRECTIONS, FILLS, Fill};
use spook_js::{JsResult, ObjectId, Value};

/// How an effect plays, with what the browser decides for `auto`.
#[derive(Clone)]
pub struct Given {
    pub timing: Timing,
    pub has_duration: bool,
    pub has_fill: bool,
}

impl Default for Given {
    fn default() -> Self {
        let timing = Timing { is_auto: true, ..Timing::default() };
        Self { timing, has_duration: false, has_fill: false }
    }
}

pub fn easing(cx: &mut Cx, text: &str) -> JsResult<Easing> {
    match Easing::from_css(text) {
        Some(easing) => Ok(easing),
        None => cx.type_error("The easing is not valid"),
    }
}

/// How an easing function is written.
pub fn easing_text(easing: &Easing) -> String {
    spook_css::easing_text(easing)
}

pub fn choice<T: Copy>(cx: &mut Cx, all: &[(&str, T)], name: &str) -> JsResult<T> {
    match all.iter().find(|(known, _)| *known == name) {
        Some((_, value)) => Ok(*value),
        None => cx.type_error(&format!("There is no \"{name}\" here")),
    }
}

/// Changes what `options` says. Nothing changes if any of that is not valid.
pub fn read(cx: &mut Cx, options: Option<ObjectId>, given: &mut Given) -> JsResult<()> {
    let mut new = given.clone();
    let timing = &mut new.timing;
    if let Some(delay) = cx.member(options, "delay")? {
        timing.delay = cx.finite(delay)?;
    }
    if let Some(direction) = cx.member_string(options, "direction")? {
        timing.direction = choice(cx, &DIRECTIONS, &direction)?;
    }
    if let Some(duration) = cx.member(options, "duration")? {
        if matches!(duration, Value::String(_)) {
            if cx.text(duration)? != "auto" {
                return cx.type_error("The duration is neither a number nor \"auto\"");
            }
            timing.duration = 0.0;
            (timing.is_auto, new.has_duration) = (true, false);
        } else {
            timing.duration = positive(cx, duration)?;
            (timing.is_auto, new.has_duration) = (false, true);
        }
    }
    let curve = cx.member_string(options, "easing")?;
    if let Some(end_delay) = cx.member(options, "endDelay")? {
        timing.end_delay = cx.finite(end_delay)?;
    }
    if let Some(fill) = cx.member_string(options, "fill")? {
        new.has_fill = fill != "auto";
        timing.fill = if new.has_fill { choice(cx, &FILLS, &fill)? } else { Fill::None };
    }
    if let Some(start) = cx.member(options, "iterationStart")? {
        let start = cx.finite(start)?;
        if start < 0.0 {
            return cx.type_error("The iteration to start with is negative");
        }
        timing.iteration_start = start;
    }
    if let Some(iterations) = cx.member(options, "iterations")? {
        timing.iterations = positive(cx, iterations)?;
    }
    if let Some(curve) = curve {
        timing.easing = easing(cx, &curve)?;
    }
    *given = new;
    Ok(())
}

/// A number that can be endless, but not negative.
pub fn positive(cx: &mut Cx, value: Value) -> JsResult<f64> {
    let number = cx.vm.to_number(value)?;
    if number.is_nan() || number < 0.0 {
        return cx.type_error("The number is negative, or is none");
    }
    Ok(number)
}

/// An object with all of it, or with what `auto` stands for if `is_computed`.
pub fn write(cx: &mut Cx, given: &Given, is_computed: bool) -> ObjectId {
    let timing = &given.timing;
    let object = cx.vm.new_object();
    let name = |all: &[(&'static str, _)], value| {
        all.iter().find(|(_, known)| *known == value).map_or("", |(name, _)| *name)
    };
    let auto = "auto";
    let fill = if given.has_fill || is_computed { name(&FILLS, timing.fill) } else { auto };
    let direction =
        DIRECTIONS.iter().find(|(_, known)| *known == timing.direction).map_or("", |(name, _)| *name);
    let texts = [
        ("direction", direction.to_owned()),
        ("easing", easing_text(&timing.easing)),
        ("fill", fill.to_owned()),
    ];
    let duration = match given.has_duration || is_computed {
        true => timing.duration.into(),
        false => cx.vm.new_string(auto),
    };
    cx.put(object, "delay", timing.delay.into());
    cx.put(object, "endDelay", timing.end_delay.into());
    cx.put(object, "iterationStart", timing.iteration_start.into());
    cx.put(object, "iterations", timing.iterations.into());
    cx.put(object, "duration", duration);
    for (name, text) in texts {
        let text = cx.vm.new_string(&text);
        cx.put(object, name, text);
    }
    object
}
