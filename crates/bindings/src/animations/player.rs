//! `Animation`: <https://drafts.csswg.org/web-animations/#the-animation-interface>

use super::effect::{self, Effect};
use super::{Told, home, timeline, with};
use crate::embedder::Embedder;
use crate::streams::queue_microtask;
use crate::webidl::Member::{AsyncGet, Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_animation::{Animation, Content, Fault, Handle, News, PlayState, Source, Target, Timing};
use spook_css::timeline::{RangeEdge, zoomed_edge};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};

pub struct Player {
    pub handle: Handle,
    /// Its effect, or null. `None` if nobody has asked for that of a style yet.
    pub effect: Cell<Option<Value>>,
    /// Its timeline, or null. `None` for that of the document.
    timeline: Cell<Option<Value>>,
    /// The part of its timeline that it takes, as far as scripts said so.
    range: RefCell<[Option<RangeEdge>; 2]>,
    id: RefCell<String>,
    /// Promises are only made if someone asks for them.
    ready: Cell<Option<ObjectId>>,
    finished: Cell<Option<ObjectId>>,
    /// Whether scripts know that it is finished.
    is_told: Cell<bool>,
}

impl State for Player {
    fn trace(&self, tracer: &mut Tracer) {
        [&self.effect, &self.timeline].into_iter().filter_map(Cell::get).for_each(|v| tracer.value(v));
        [&self.ready, &self.finished].into_iter().filter_map(Cell::get).for_each(|o| tracer.object(o));
    }
}

impl Player {
    pub fn new(handle: Handle) -> Self {
        let is_told = handle.borrow().is_finished();
        Self {
            handle,
            effect: Cell::new(None),
            timeline: Cell::new(None),
            range: RefCell::default(),
            id: RefCell::default(),
            ready: Cell::new(None),
            finished: Cell::new(None),
            is_told: Cell::new(is_told),
        }
    }

    /// Whether a style still has a say in it.
    fn is_styled(&self) -> bool {
        self.handle.borrow().is_owned
    }
}

/// Lets the style that an animation is from say what it has to.
pub fn settle_styles(cx: &mut Cx, object: Value, player: &Player) {
    if player.is_styled() {
        let target = player.handle.borrow().target;
        home(cx, target).view.settle_styles();
        let news = player.handle.borrow_mut().take_news();
        tell(cx, object, news);
    }
}

/// Changes an animation, and tells those who wait for that.
pub fn change(
    cx: &mut Cx,
    object: Value,
    player: &Player,
    run: impl FnOnce(&mut Animation, f64) -> Result<(), Fault>,
) -> JsResult<()> {
    let before = home(cx, player.handle.borrow().target);
    let (result, now) = with(cx, &before, |all| (all.change(&player.handle, run), all.now()))?;
    let news = player.handle.borrow_mut().take_news();
    let window = home(cx, player.handle.borrow().target);
    if player.handle.borrow().is_alive(now) {
        window.animations.keep(&player.handle, object);
    }
    window.view.wake_for_frame();
    tell(cx, object, news);
    let message = match result {
        Ok(()) => return Ok(()),
        Err(Fault::Unresolved) => return cx.type_error("The time cannot be taken away"),
        Err(Fault::Endless) => "The animation has no end",
        Err(Fault::Inactive) => "The timeline has no time",
        Err(Fault::Standing) => "The animation does not move",
    };
    cx.throw("InvalidStateError", message)
}

/// Settles the promises of an animation, and plans its events.
pub fn tell(cx: &mut Cx, object: Value, news: Vec<News>) {
    let Some(player) = cx.state_of::<Player>(object) else { return };
    cx.hold(&[object]);
    for news in news {
        match news {
            News::Ready => {
                if let Some(ready) = player.ready.get() {
                    cx.vm.settle_promise(ready, Ok(object));
                }
            }
            News::Waits => player.ready.set(None),
            News::Restarted => {
                if player.is_told.replace(false) {
                    player.finished.set(None);
                }
            }
            News::Finished { at_once: true } => finish(cx, object, &player),
            News::Finished { at_once: false } => queue_microtask(cx, vec![object], |cx, values| {
                if let Some(player) = cx.state_of::<Player>(values[0])
                    && now(cx, &player)
                        .is_ok_and(|now| player.handle.borrow().play_state(now) == PlayState::Finished)
                {
                    finish(cx, values[0], &player);
                }
            }),
            News::Canceled { was_pending, .. } => {
                if was_pending && let Some(ready) = player.ready.take() {
                    abort(cx, ready);
                }
                player.ready.set(None);
                if let Some(finished) = player.finished.take()
                    && !player.is_told.get()
                {
                    abort(cx, finished);
                }
                player.is_told.set(false);
                let at = now(cx, &player).ok();
                plan(cx, object, &player, "cancel", at, None);
            }
            News::Removed => {
                let at = now(cx, &player).ok();
                let current = at.and_then(|now| player.handle.borrow().current_time(now));
                plan(cx, object, &player, "remove", at, current);
            }
        }
    }
}

fn abort(cx: &mut Cx, promise: ObjectId) {
    let error = cx.new_exception("AbortError", "The animation was canceled");
    cx.vm.set_handled(promise);
    cx.vm.settle_promise(promise, Err(error));
}

fn finish(cx: &mut Cx, object: Value, player: &Player) {
    if player.is_told.replace(true) {
        return;
    }
    if let Some(finished) = player.finished.get() {
        cx.vm.settle_promise(finished, Ok(object));
    }
    let Ok(now) = now(cx, player) else { return };
    let (current, end) = {
        let animation = player.handle.borrow();
        let current = animation.current_time(now);
        (current, current.and_then(|current| animation.time_of(current)))
    };
    plan(cx, object, player, "finish", end.or(Some(now)), current);
}

/// Sends an event with the next frame, about something that happened `at` some
/// time.
fn plan(
    cx: &mut Cx,
    animation: Value,
    player: &Player,
    kind: &'static str,
    at: Option<f64>,
    current: Option<f64>,
) {
    let (target, order) = (player.handle.borrow().target, player.handle.borrow().order());
    let window = home(cx, target);
    let line = player.handle.borrow().line().cloned();
    let now = now(cx, player).ok();
    let (is_percent, timeline) = (line.is_some(), line.map_or(now, |line| line.time()));
    let told = Told { animation, kind, at, current, timeline, is_percent, order };
    window.animations.waiting.borrow_mut().push(told);
    window.view.wake_for_frame();
}

fn now(cx: &mut Cx, player: &Player) -> JsResult<f64> {
    let window = home(cx, player.handle.borrow().target);
    with(cx, &window, |animations| animations.now())
}

/// What is so about an animation at this moment.
fn read<T>(cx: &mut Cx, run: impl FnOnce(&Animation, f64) -> T) -> JsResult<T> {
    let player = cx.state::<Player>()?;
    settle_styles(cx, cx.this, &player);
    let now = now(cx, &player)?;
    Ok(run(&player.handle.borrow(), now))
}

/// Does something to this animation that its style has no say in from then on.
fn act(
    cx: &mut Cx,
    is_about_playing: bool,
    run: impl FnOnce(&mut Animation, f64) -> Result<(), Fault>,
) -> JsResult {
    let player = cx.state::<Player>()?;
    settle_styles(cx, cx.this, &player);
    change(cx, cx.this, &player, |animation, now| {
        let was_paused = animation.play_state(now) == PlayState::Paused;
        let result = run(animation, now);
        let is_paused = animation.play_state(now) == PlayState::Paused;
        if result.is_ok() && (is_about_playing || was_paused != is_paused) {
            animation.set_by_script.playing = true;
        }
        result
    })?;
    Ok(Value::Undefined)
}

/// Reads one of the times of this animation.
fn read_time(cx: &mut Cx, run: impl FnOnce(&Animation, f64) -> Option<f64>) -> JsResult {
    let (time, is_percent) = read(cx, |animation, now| (run(animation, now), animation.line().is_some()))?;
    timeline::time(cx, time, is_percent)
}

/// The time that a script wants to set.
fn given_time(cx: &mut Cx) -> JsResult<Option<f64>> {
    let is_percent = read(cx, |animation, _| animation.line().is_some())?;
    timeline::read_time(cx, cx.arg(0), is_percent)
}

/// The timeline of the document of this window.
fn of_document(cx: &mut Cx) -> JsResult {
    let document = cx.window().document.get();
    let document = cx.wrap(document)?;
    let this = std::mem::replace(&mut cx.this, document);
    let line = timeline::of_document(cx);
    cx.this = this;
    line
}

fn get_timeline(cx: &mut Cx) -> JsResult {
    let player = cx.state::<Player>()?;
    if let Some(timeline) = player.timeline.get() {
        return Ok(timeline);
    }
    settle_styles(cx, cx.this, &player);
    let window = home(cx, player.handle.borrow().target);
    if player.is_styled() {
        window.view.settle_timelines();
    }
    let line = player.handle.borrow().line().cloned();
    match line {
        Some(line) => timeline::of_line(cx, &window, &line),
        None if player.handle.borrow().has_timeline() => of_document(cx),
        None => Ok(Value::Null),
    }
}

/// Where the part of the timeline starts or ends that this animation takes.
fn get_edge(cx: &mut Cx, side: usize) -> JsResult {
    let player = cx.state::<Player>()?;
    let given = player.range.borrow()[side].clone();
    let edge = match given {
        Some(edge) => edge,
        None => {
            let (edge, target) =
                read(cx, |animation, _| (animation.range()[side].clone(), animation.target))?;
            zoomed_edge(&edge, (1.0 / zoom(cx, target)) as f32)
        }
    };
    timeline::write_edge(cx, &edge)
}

fn zoom(cx: &Cx, target: Option<Target>) -> f64 {
    target.map_or(1.0, |(node, _)| cx.view_of(node).zoom(node))
}

fn set_edges(cx: &mut Cx, object: Value, player: &Player, new: [Option<RangeEdge>; 2]) -> JsResult<()> {
    let target = player.handle.borrow().target;
    let zoom = zoom(cx, target) as f32;
    change(cx, object, player, |animation, now| {
        let mut range = animation.range().clone();
        for (side, edge) in new.iter().enumerate() {
            if let Some(edge) = edge {
                range[side] = zoomed_edge(edge, zoom);
                animation.set_by_script.range[side] = true;
            }
        }
        animation.set_range(range, now);
        Ok(())
    })?;
    let mut given = player.range.borrow_mut();
    given.iter_mut().zip(new).for_each(|(own, new)| *own = new.or(own.take()));
    Ok(())
}

/// What the ends are if only the name of a part is given.
const USUAL: [f32; 2] = [0.0, 100.0];

fn set_edge(cx: &mut Cx, side: usize) -> JsResult {
    let player = cx.state::<Player>()?;
    let edge = timeline::read_edge(cx, cx.arg(0), USUAL[side])?;
    settle_styles(cx, cx.this, &player);
    let mut new = [None, None];
    new[side] = Some(edge);
    set_edges(cx, cx.this, &player, new)?;
    Ok(Value::Undefined)
}

fn effect_of(cx: &mut Cx, player: &Player) -> JsResult {
    if let Some(effect) = player.effect.get() {
        return Ok(effect);
    }
    let effect = effect::of_style(cx, cx.this, &player.handle)?;
    player.effect.set(Some(effect));
    Ok(effect)
}

/// A new animation with an effect, that does not play yet.
fn make(cx: &mut Cx, object: Value, effect: Value, timeline: Option<Value>) -> JsResult<()> {
    let Some(player) = cx.state_of::<Player>(object) else { return Ok(()) };
    player.effect.set(Some(Value::Null));
    if let Some(timeline) = timeline {
        set_timeline(cx, object, &player, timeline)?;
    }
    if let Some(state) = cx.state_of::<Effect>(effect) {
        effect::attach(cx, effect, &state, object)?;
    }
    Ok(())
}

fn blank(cx: &mut Cx) -> JsResult<Player> {
    let window = cx.window();
    let handle = with(cx, &window, |all| all.create(None, Timing::default(), Content::None))?;
    Ok(Player::new(handle))
}

fn set_timeline(cx: &mut Cx, object: Value, player: &Player, timeline: Value) -> JsResult<()> {
    let clock = timeline::clock(cx, timeline)?;
    player.timeline.set(Some(if timeline.is_nullish() { Value::Null } else { timeline }));
    change(cx, object, player, |animation, now| {
        animation.set_by_script.timeline = true;
        animation.set_timeline(clock, now);
        Ok(())
    })
}

/// Writes what an animation does into the `style` of its element:
/// <https://drafts.csswg.org/web-animations/#dom-animation-commitstyles>
fn commit(cx: &mut Cx) -> JsResult {
    let player = cx.state::<Player>()?;
    let target = player.handle.borrow().target;
    let mut has_style = false;
    if let Some((node, None)) = target {
        let element = cx.wrap(node)?;
        has_style = ["HTMLElement", "SVGElement", "MathMLElement"].iter().any(|kind| cx.is(element, kind));
    }
    let node = match target {
        Some((node, None)) if has_style => node,
        _ => return cx.throw("NoModificationAllowedError", "The target has no style attribute"),
    };
    let view = cx.view_of(node);
    let is_shown = |view: &dyn Embedder, node| {
        view.computed_value(node, None, "display").is_some_and(|display| display != "none")
    };
    let mut around = Some(node);
    while let Some(node) = around {
        if !is_shown(&*view, node) {
            return cx.throw("InvalidStateError", "The target is not shown");
        }
        let document = cx.world.document.borrow();
        around = document.flat_parent(node).filter(|parent| document.element(*parent).is_some());
    }
    let Some(style) = view.style_up_to(node, &player.handle) else { return Ok(Value::Undefined) };
    let declarations = player.handle.borrow().declarations();
    let mut values: Vec<(String, String)> = Vec::new();
    for name in declarations.iter().filter_map(|declaration| declaration.written_name(&style)) {
        if let Some(value) =
            style.value_text(&name).filter(|_| !values.iter().any(|(known, _)| *known == name))
        {
            values.push((name, value));
        }
    }
    let element = cx.wrap(node)?;
    crate::cssom::declaration::set_inline(cx, element, &values)?;
    Ok(Value::Undefined)
}

/// `element.animate(keyframes, options)`
pub fn animate(cx: &mut Cx) -> JsResult {
    let (this, options) = (cx.this, cx.arg(1));
    let node = cx.this_node()?;
    let effect = effect::new(cx, this, cx.arg(0), options)?;
    let (mut id, mut timeline, mut range) = (None, None, [None, None]);
    if options.as_object().is_some() {
        let options = cx.to_dict(options)?;
        id = cx.member_string(options, "id")?;
        timeline = cx.member(options, "timeline")?;
        for (side, name) in ["rangeStart", "rangeEnd"].into_iter().enumerate() {
            if let Some(edge) = cx.member(options, name)? {
                range[side] = Some(timeline::read_edge(cx, edge, USUAL[side])?);
            }
        }
    }
    let player = blank(cx)?;
    *player.id.borrow_mut() = id.unwrap_or_default();
    // Both belong to where the element is.
    let realm = cx.world.window_for(node).map_or(cx.window().realm, |window| window.realm);
    let effect = cx.in_realm(realm, |cx| cx.create("KeyframeEffect", effect))?;
    cx.hold(&[effect]);
    let object = cx.in_realm(realm, |cx| cx.create("Animation", player))?;
    cx.hold(&[effect, object]);
    make(cx, object, effect, timeline)?;
    if let Some(player) = cx.state_of::<Player>(object) {
        if range != [None, None] {
            set_edges(cx, object, &player, range)?;
        }
        change(cx, object, &player, |animation, now| animation.play(true, now))?;
    }
    Ok(object)
}

pub const ANIMATION: Interface = interface("Animation")
    .extends("EventTarget")
    .constructor(0, |cx| {
        let effect = cx.arg(0);
        if !effect.is_nullish() && !cx.is(effect, "AnimationEffect") {
            return cx.type_error("That is not an effect");
        }
        let timeline = Some(cx.arg(1)).filter(|timeline| !timeline.is_undefined());
        let player = blank(cx)?;
        let object = cx.construct(player)?;
        cx.hold(&[object]);
        make(cx, object, effect, timeline)?;
        Ok(object)
    })
    .members(&[
        Attr(
            "id",
            |cx| {
                let id = cx.state::<Player>()?.id.borrow().clone();
                cx.new_string(&id)
            },
            |cx| {
                let id = cx.string(0)?;
                *cx.state::<Player>()?.id.borrow_mut() = id;
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "effect",
            |cx| {
                let player = cx.state::<Player>()?;
                effect_of(cx, &player)
            },
            |cx| {
                let (player, effect) = (cx.state::<Player>()?, cx.arg(0));
                let new = cx.state_of::<Effect>(effect);
                if new.is_none() && !effect.is_nullish() {
                    return cx.type_error("That is not an effect");
                }
                let old = effect_of(cx, &player)?;
                if old == effect {
                    return Ok(Value::Undefined);
                }
                if let Some(old) = cx.state_of::<Effect>(old) {
                    effect::detach(cx, &old)?;
                }
                if let Some(new) = new {
                    effect::attach(cx, effect, &new, cx.this)?;
                }
                Ok(Value::Undefined)
            },
        ),
        Attr("timeline", get_timeline, |cx| {
            let player = cx.state::<Player>()?;
            set_timeline(cx, cx.this, &player, cx.arg(0))?;
            Ok(Value::Undefined)
        }),
        Attr("rangeStart", |cx| get_edge(cx, 0), |cx| set_edge(cx, 0)),
        Attr("rangeEnd", |cx| get_edge(cx, 1), |cx| set_edge(cx, 1)),
        Attr(
            "startTime",
            |cx| read_time(cx, |animation, _| animation.start_time()),
            |cx| {
                let to = given_time(cx)?;
                act(cx, false, |animation, now| {
                    animation.set_start_time(to, now);
                    Ok(())
                })
            },
        ),
        Attr(
            "currentTime",
            |cx| read_time(cx, Animation::current_time),
            |cx| {
                let to = given_time(cx)?;
                act(cx, false, |animation, now| animation.set_current_time(to, now))
            },
        ),
        Attr(
            "playbackRate",
            |cx| read(cx, |animation, _| animation.rate().into()),
            |cx| {
                let rate = cx.finite(cx.arg(0))?;
                act(cx, false, |animation, now| {
                    animation.set_rate(rate, now);
                    Ok(())
                })
            },
        ),
        Get("playState", |cx| {
            let state = read(cx, Animation::play_state)?;
            cx.new_string(match state {
                PlayState::Idle => "idle",
                PlayState::Running => "running",
                PlayState::Paused => "paused",
                PlayState::Finished => "finished",
            })
        }),
        Get("replaceState", |cx| {
            let state = read(cx, |animation, _| match () {
                () if animation.is_removed() => "removed",
                () if animation.persists => "persisted",
                () => "active",
            })?;
            cx.new_string(state)
        }),
        Get("pending", |cx| read(cx, |animation, _| animation.is_pending().into())),
        Get("overallProgress", |cx| {
            read(cx, |animation, now| {
                let (end, current) = (animation.end(), animation.current_time(now));
                let has_effect = !matches!(animation.content, Content::None);
                let progress = current.filter(|_| has_effect).map(|current| match end {
                    0.0 if current < 0.0 => 0.0,
                    0.0 => 1.0,
                    _ => (current / end).clamp(0.0, 1.0),
                });
                progress.map_or(Value::Null, Value::from)
            })
        }),
        AsyncGet("ready", |cx| {
            let player = cx.state::<Player>()?;
            settle_styles(cx, cx.this, &player);
            if let Some(ready) = player.ready.get() {
                return Ok(ready.into());
            }
            let ready = cx.vm.new_host_promise();
            player.ready.set(Some(ready));
            if !player.handle.borrow().is_pending() {
                cx.vm.settle_promise(ready, Ok(cx.this));
            }
            Ok(ready.into())
        }),
        AsyncGet("finished", |cx| {
            let player = cx.state::<Player>()?;
            settle_styles(cx, cx.this, &player);
            if let Some(finished) = player.finished.get() {
                return Ok(finished.into());
            }
            let finished = cx.vm.new_host_promise();
            player.finished.set(Some(finished));
            if player.is_told.get() {
                cx.vm.settle_promise(finished, Ok(cx.this));
            }
            Ok(finished.into())
        }),
        Handler("onfinish"),
        Handler("oncancel"),
        Handler("onremove"),
        Method("cancel", 0, |cx| {
            act(cx, false, |animation, now| {
                animation.cancel(now);
                Ok(())
            })
        }),
        Method("finish", 0, |cx| act(cx, false, Animation::finish)),
        Method("play", 0, |cx| act(cx, true, |animation, now| animation.play(true, now))),
        Method("pause", 0, |cx| act(cx, true, Animation::pause)),
        Method("reverse", 0, |cx| act(cx, false, Animation::reverse)),
        Method("updatePlaybackRate", 1, |cx| {
            let rate = cx.finite(cx.arg(0))?;
            act(cx, false, |animation, now| {
                animation.update_rate(rate, now);
                Ok(())
            })
        }),
        Method("commitStyles", 0, commit),
        Method("persist", 0, |cx| {
            act(cx, false, |animation, _| {
                animation.persist();
                Ok(())
            })
        }),
    ]);

pub const CSS_ANIMATION: Interface =
    interface("CSSAnimation").extends("Animation").members(&[Get("animationName", |cx| {
        let source = cx.state::<Player>()?.handle.borrow().source.clone();
        cx.new_string(if let Source::Style(name) = &source { name } else { "" })
    })]);

pub const CSS_TRANSITION: Interface =
    interface("CSSTransition").extends("Animation").members(&[Get("transitionProperty", |cx| {
        let name = cx.state::<Player>()?.handle.borrow().transitioned();
        cx.new_string(&name.unwrap_or_default())
    })]);
