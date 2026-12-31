//! What animations do: <https://drafts.csswg.org/web-animations/#the-animationeffect-interface>

use super::player::{self, Player};
use super::{home, keyframes, part, part_name, timeline, timing, with};
use crate::webidl::Member::{Attr, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_animation::{Content, Handle, Target, Timing};
use spook_css::PseudoElement;
use spook_css::easing::Easing;
use spook_css::motion::{COMPOSITES, Composite};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};

pub struct Effect {
    /// Its timing, target and keyframes, which are those of the animation that it
    /// belongs to, or else of one that never plays.
    pub handle: RefCell<Handle>,
    /// The animation that it belongs to, or null.
    pub animation: Cell<Value>,
    /// The element, or null.
    target: Cell<Value>,
    part: Cell<Option<PseudoElement>>,
    has_duration: Cell<bool>,
    has_fill: Cell<bool>,
    /// The keyframes as scripts gave them, unless they are from a style.
    given: RefCell<Option<Vec<keyframes::Given>>>,
}

impl State for Effect {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.animation.get());
        tracer.value(self.target.get());
    }
}

impl Effect {
    fn target(&self, cx: &Cx) -> Option<Target> {
        cx.node_of(self.target.get()).map(|node| (node, self.part.get()))
    }

    fn timing(&self) -> timing::Given {
        timing::Given {
            timing: self.handle.borrow().borrow().timing.clone(),
            has_duration: self.has_duration.get(),
            has_fill: self.has_fill.get(),
        }
    }
}

/// The effect of an animation that a style made.
pub fn of_style(cx: &mut Cx, animation: Value, handle: &Handle) -> JsResult {
    let target = handle.borrow().target;
    let element = cx.wrap_opt(target.map(|(node, _)| node))?;
    let effect = Effect {
        handle: RefCell::new(handle.clone()),
        animation: Cell::new(animation),
        target: Cell::new(element),
        part: Cell::new(target.and_then(|(_, part)| part)),
        has_duration: Cell::new(true),
        has_fill: Cell::new(true),
        given: RefCell::new(None),
    };
    cx.create("KeyframeEffect", effect)
}

/// Puts an effect together from a target, keyframes and options.
pub fn new(cx: &mut Cx, target: Value, frames: Value, options: Value) -> JsResult<Effect> {
    let mut given = timing::Given::default();
    let (mut composite, mut accumulates, mut own_part) = (Composite::Replace, false, None);
    if options.is_nullish() || options.as_object().is_some() {
        let options = cx.to_dict(options)?;
        timing::read(cx, options, &mut given)?;
        if let Some(name) = cx.member_string(options, "composite")? {
            composite = timing::choice(cx, &COMPOSITES, &name)?;
        }
        if let Some(name) = cx.member_string(options, "iterationComposite")? {
            accumulates = timing::choice(cx, &[("replace", false), ("accumulate", true)], &name)?;
        }
        let name = cx.member(options, "pseudoElement")?;
        own_part = part(cx, name)?;
    } else {
        given.timing.duration = timing::positive(cx, options)?;
        (given.timing.is_auto, given.has_duration) = (false, true);
    }
    let frames = keyframes::read(cx, frames)?;
    let content = Content::Keyframes {
        frames: keyframes::frames(&frames),
        easing: Easing::Linear,
        composite,
        accumulates,
    };
    let node = cx.node_of(target);
    let window = home(cx, node.map(|node| (node, None)));
    let own = node.map(|node| (node, own_part));
    let handle = with(cx, &window, |animations| animations.create(own, given.timing, content))?;
    Ok(Effect {
        handle: RefCell::new(handle),
        animation: Cell::new(Value::Null),
        target: Cell::new(target),
        part: Cell::new(own_part),
        has_duration: Cell::new(given.has_duration),
        has_fill: Cell::new(given.has_fill),
        given: RefCell::new(Some(frames)),
    })
}

/// Takes an effect away from its animation, which does nothing then.
pub fn detach(cx: &mut Cx, effect: &Effect) -> JsResult<()> {
    let handle = effect.handle.borrow().clone();
    let animation = effect.animation.replace(Value::Null);
    let (target, timing, content) = {
        let old = handle.borrow();
        (old.target, old.timing.clone(), old.content.clone())
    };
    let window = home(cx, target);
    *effect.handle.borrow_mut() = with(cx, &window, |all| all.create(target, timing, content))?;
    if let Some(player) = cx.state_of::<Player>(animation) {
        player.effect.set(Some(Value::Null));
        player::change(cx, animation, &player, |animation, now| {
            (animation.target, animation.content) = (None, Content::None);
            animation.timing = Timing::default();
            animation.set_by_script.take_effect();
            animation.changed(now);
            Ok(())
        })?;
    }
    Ok(())
}

/// Gives an effect to an animation that has none.
pub fn attach(cx: &mut Cx, object: Value, effect: &Effect, animation: Value) -> JsResult<()> {
    if cx.is(effect.animation.get(), "Animation") {
        detach(cx, effect)?;
    }
    let Some(player) = cx.state_of::<Player>(animation) else { return Ok(()) };
    let old = effect.handle.replace(player.handle.clone());
    let (target, timing, content) = {
        let old = old.borrow();
        (old.target, old.timing.clone(), old.content.clone())
    };
    effect.animation.set(animation);
    player.effect.set(Some(object));
    player::change(cx, animation, &player, |animation, now| {
        (animation.target, animation.timing, animation.content) = (target, timing, content);
        animation.set_by_script.take_effect();
        animation.changed(now);
        Ok(())
    })
}

/// Changes an effect, and what its animation does with it.
fn change(cx: &mut Cx, effect: &Effect, run: impl FnOnce(&mut spook_animation::Animation)) -> JsResult {
    let handle = effect.handle.borrow().clone();
    match cx.state_of::<Player>(effect.animation.get()) {
        Some(player) => player::change(cx, effect.animation.get(), &player, |animation, now| {
            run(animation);
            animation.changed(now);
            Ok(())
        })?,
        None => run(&mut handle.borrow_mut()),
    }
    Ok(Value::Undefined)
}

fn retarget(cx: &mut Cx) -> JsResult {
    let effect = cx.state::<Effect>()?;
    let target = effect.target(cx);
    change(cx, &effect, |animation| animation.target = target)
}

/// What a style says by now, if the effect is from one.
fn settle(cx: &mut Cx, effect: &Effect) {
    if let Some(player) = cx.state_of::<Player>(effect.animation.get()) {
        player::settle_styles(cx, effect.animation.get(), &player);
    }
}

pub const EFFECT: Interface = interface("AnimationEffect").members(&[
    Method("getTiming", 0, |cx| {
        let effect = cx.state::<Effect>()?;
        settle(cx, &effect);
        Ok(timing::write(cx, &effect.timing(), false).into())
    }),
    Method("getComputedTiming", 0, |cx| {
        let effect = cx.state::<Effect>()?;
        settle(cx, &effect);
        let object = timing::write(cx, &effect.timing(), true);
        computed(cx, &effect, object)?;
        Ok(object.into())
    }),
    Method("updateTiming", 0, |cx| {
        let (effect, options) = (cx.state::<Effect>()?, cx.dict(0)?);
        let mut given = effect.timing();
        timing::read(cx, options, &mut given)?;
        let mut set = Vec::new();
        for name in ["duration", "delay", "iterations", "direction", "fill"] {
            set.push(cx.member(options, name)?.is_some());
        }
        effect.has_duration.set(given.has_duration);
        effect.has_fill.set(given.has_fill);
        change(cx, &effect, |animation| {
            animation.timing = given.timing;
            let own = &mut animation.set_by_script;
            let all =
                [&mut own.duration, &mut own.delay, &mut own.iterations, &mut own.direction, &mut own.fill];
            all.into_iter().zip(set).for_each(|(own, is_set)| *own |= is_set);
        })
    }),
]);

/// <https://drafts.csswg.org/web-animations/#the-computedeffecttiming-dictionary>
fn computed(cx: &mut Cx, effect: &Effect, object: ObjectId) -> JsResult<()> {
    let handle = effect.handle.borrow().clone();
    let target = handle.borrow().target;
    let is_percent = handle.borrow().line().is_some();
    let used = handle.borrow().used_timing().into_owned();
    let time = if cx.is(effect.animation.get(), "Animation") {
        let window = home(cx, target);
        let now = with(cx, &window, |animations| animations.now())?;
        Some((handle.borrow().moment(now), handle.borrow().current_time(now)))
    } else {
        None
    };
    let or_null = |value: Option<f64>| value.map_or(Value::Null, Value::from);
    // Nothing groups effects, so that all of them start with their animation.
    let mut times = vec![
        ("startTime", Some(0.0)),
        ("endTime", Some(used.end())),
        ("activeDuration", Some(used.active_duration())),
        ("localTime", time.and_then(|(_, time)| time)),
    ];
    if is_percent {
        times.push(("duration", Some(used.duration)));
    }
    for (name, time) in times {
        let time = timeline::time(cx, time, is_percent)?;
        cx.put(object, name, time);
    }
    cx.put(object, "progress", or_null(time.and_then(|(moment, _)| moment.progress)));
    cx.put(object, "currentIteration", or_null(time.and_then(|(moment, _)| moment.iteration)));
    Ok(())
}

pub const KEYFRAME_EFFECT: Interface = interface("KeyframeEffect")
    .extends("AnimationEffect")
    .constructor(1, |cx| {
        if let Some(source) = cx.state_of::<Effect>(cx.arg(0)) {
            let old = source.handle.borrow().clone();
            let (target, timing, content) = {
                let old = old.borrow();
                (old.target, old.timing.clone(), old.content.clone())
            };
            let window = home(cx, target);
            let handle = with(cx, &window, |animations| animations.create(target, timing, content))?;
            return cx.construct(Effect {
                handle: RefCell::new(handle),
                animation: Cell::new(Value::Null),
                target: source.target.clone(),
                part: source.part.clone(),
                has_duration: source.has_duration.clone(),
                has_fill: source.has_fill.clone(),
                given: source.given.clone(),
            });
        }
        if cx.arg_count() < 2 {
            return cx.type_error("The keyframes are missing");
        }
        let target = element(cx, cx.arg(0))?;
        let effect = new(cx, target, cx.arg(1), cx.arg(2))?;
        cx.construct(effect)
    })
    .members(&[
        Attr(
            "target",
            |cx| Ok(cx.state::<Effect>()?.target.get()),
            |cx| {
                let target = element(cx, cx.arg(0))?;
                cx.state::<Effect>()?.target.set(target);
                retarget(cx)
            },
        ),
        Attr(
            "pseudoElement",
            |cx| {
                let own = cx.state::<Effect>()?.part.get();
                let name = own.map(|part| part_name(cx, part));
                cx.nullable(name.as_deref())
            },
            |cx| {
                let own = part(cx, Some(cx.arg(0)))?;
                cx.state::<Effect>()?.part.set(own);
                retarget(cx)
            },
        ),
        Attr(
            "composite",
            |cx| {
                let effect = cx.state::<Effect>()?;
                settle(cx, &effect);
                let own = match &effect.handle.borrow().borrow().content {
                    Content::Keyframes { composite, .. } => *composite,
                    _ => Composite::Replace,
                };
                cx.new_string(
                    COMPOSITES.iter().find(|(_, known)| *known == own).map_or("", |(name, _)| *name),
                )
            },
            |cx| {
                let (effect, name) = (cx.state::<Effect>()?, cx.string(0)?);
                let Some((_, new)) = COMPOSITES.iter().find(|(known, _)| *known == name) else {
                    return Ok(Value::Undefined);
                };
                change(cx, &effect, |animation| {
                    animation.set_by_script.composite = true;
                    if let Content::Keyframes { composite, .. } = &mut animation.content {
                        *composite = *new;
                    }
                })
            },
        ),
        Attr(
            "iterationComposite",
            |cx| {
                let effect = cx.state::<Effect>()?;
                let is_on = matches!(
                    effect.handle.borrow().borrow().content,
                    Content::Keyframes { accumulates: true, .. }
                );
                cx.new_string(if is_on { "accumulate" } else { "replace" })
            },
            |cx| {
                let (effect, name) = (cx.state::<Effect>()?, cx.string(0)?);
                let is_on = name == "accumulate";
                if !is_on && name != "replace" {
                    return Ok(Value::Undefined);
                }
                change(cx, &effect, |animation| {
                    if let Content::Keyframes { accumulates, .. } = &mut animation.content {
                        *accumulates = is_on;
                    }
                })
            },
        ),
        Method("getKeyframes", 0, |cx| {
            let effect = cx.state::<Effect>()?;
            settle(cx, &effect);
            let given = effect.given.borrow().clone();
            let handle = effect.handle.borrow().clone();
            let given = given.unwrap_or_else(|| {
                let animation = handle.borrow();
                let is_whole = animation.is_owned && !animation.set_by_script.frames;
                keyframes::of_style(&*home(cx, animation.target).view, &animation, is_whole)
            });
            keyframes::write(cx, &given, &handle)
        }),
        Method("setKeyframes", 1, |cx| {
            let effect = cx.state::<Effect>()?;
            let given = keyframes::read(cx, cx.arg(0))?;
            let new = keyframes::frames(&given);
            *effect.given.borrow_mut() = Some(given);
            change(cx, &effect, |animation| {
                animation.set_by_script.frames = true;
                if let Content::Keyframes { frames, easing, .. } = &mut animation.content {
                    (*frames, *easing) = (new, Easing::Linear);
                } else {
                    let composite = Composite::Replace;
                    animation.content = Content::Keyframes {
                        frames: new,
                        easing: Easing::Linear,
                        composite,
                        accumulates: false,
                    };
                }
            })
        }),
    ]);

fn element(cx: &mut Cx, value: Value) -> JsResult {
    if value.is_nullish() {
        return Ok(Value::Null);
    }
    if cx.is(value, "Element") { Ok(value) } else { cx.type_error("That is not an element") }
}
