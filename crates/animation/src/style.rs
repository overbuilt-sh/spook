//! Animations that styles ask for:
//! <https://drafts.csswg.org/css-animations/#animations>,
//! <https://drafts.csswg.org/css-transitions/#starting>

use crate::animation::{Animation, Content, Handle, PlayState, Reversing, Source, Target};
use crate::scroll::{ScrollSource, ScrollTimeline};
use crate::timing::{Phase, Timing};
use crate::{Animations, Fault};
use spook_css::LengthPercentage;
use spook_css::easing::Easing;
use spook_css::mix::How;
use spook_css::motion::{Fill, MotionStyle, cycled};
use spook_css::timeline::{RangeBound, Timeline};
use spook_css::{ComputedStyle, Display, Keyframe, Longhand, Mixed, PARTS, PseudoElement};
use spook_dom::NodeId;
use std::rc::Rc;

/// What the style of an element or pseudo-element asked for.
#[derive(Default)]
pub(crate) struct Styled {
    /// By the names in the style, in order.
    animations: Vec<(Rc<str>, Handle)>,
    /// Those that are over stay until the value is another one.
    transitions: Vec<(Longhand, Handle)>,
}

/// Finds the keyframes with a name.
pub type Find<'a> = &'a dyn Fn(&str) -> Option<Rc<[Keyframe]>>;

/// What drives an animation that follows scrolling.
fn scroll_timeline(
    target: Target,
    motion: &MotionStyle,
    index: usize,
    timeline: &Timeline<LengthPercentage>,
    named: &dyn Fn(&str) -> Option<ScrollSource>,
) -> Option<ScrollTimeline> {
    let source = match timeline {
        Timeline::Scroll { scroller, axis } => {
            ScrollSource::Scroll { node: target.0, scroller: *scroller, axis: *axis }
        }
        Timeline::View(view) => ScrollSource::View {
            node: target.0,
            axis: view.axis,
            start: view.start.clone(),
            end: view.end.clone(),
        },
        Timeline::Named(name) => named(name)?,
        _ => return None,
    };
    Some(ScrollTimeline {
        source,
        range_start: cycled(&motion.ranges_start, index).unwrap_or(RangeBound::Normal),
        range_end: cycled(&motion.ranges_end, index).unwrap_or(RangeBound::Normal),
    })
}

/// How a transition goes.
struct Course {
    duration: f64,
    delay: f64,
    easing: Easing,
    is_discrete: bool,
}

/// How to get to the value of a property, if its style has a transition.
fn course(style: &MotionStyle, property: Longhand) -> Option<Course> {
    let index = style.targets.iter().rposition(|target| target.covers(property))?;
    let course = Course {
        duration: cycled(&style.target_durations, index).flatten().unwrap_or(0.0).max(0.0),
        delay: cycled(&style.target_delays, index).flatten().unwrap_or(0.0),
        easing: cycled(&style.target_easings, index).unwrap_or(Easing::EASE),
        is_discrete: cycled(&style.discrete, index).unwrap_or(false),
    };
    (course.duration + course.delay > 0.0).then_some(course)
}

/// Compares styles by their properties.
struct Probe(ComputedStyle);

impl Probe {
    fn compare(&mut self, property: Longhand, a: &ComputedStyle, b: &ComputedStyle) -> Mixed {
        match self.0.mix(property, a, b, How::Between(0.5)) {
            // That there is nothing between them does not make them different.
            Mixed::Discrete if a.agrees(b, property) => Mixed::Same,
            mixed => mixed,
        }
    }

    fn can_go(&mut self, property: Longhand, a: &ComputedStyle, b: &ComputedStyle, course: &Course) -> bool {
        match self.0.mix(property, a, b, How::Between(0.5)) {
            Mixed::Same => false,
            Mixed::Smooth => true,
            Mixed::Discrete => course.is_discrete && !a.agrees(b, property),
        }
    }
}

/// The end of a transition, and what its property is now.
fn ends(animation: &Animation, now: f64) -> Option<(Rc<ComputedStyle>, Rc<ComputedStyle>, f64)> {
    // Scripts may have given it something else to do.
    let Source::Transition(Reversing { property, from, to, timing, .. }) = &animation.source else {
        return None;
    };
    let moment = timing.at(animation.current_time(now), animation.rate() < 0.0);
    let at = match moment.phase {
        Phase::Before | Phase::Idle => 0.0,
        Phase::After => 1.0,
        Phase::Active => moment.progress.unwrap_or(0.0),
    };
    let mut current = (**from).clone();
    current.mix(*property, from, to, How::Between(at as f32));
    Some((to.clone(), current.into(), at))
}

/// Changes an animation as far as scripts have not.
fn take(animation: &mut Animation, timing: Timing, content: Content) {
    let set = animation.set_by_script;
    let own = &mut animation.timing;
    if !set.duration {
        own.duration = timing.duration;
    }
    if !set.delay {
        own.delay = timing.delay;
    }
    if !set.iterations {
        own.iterations = timing.iterations;
    }
    if !set.direction {
        own.direction = timing.direction;
    }
    if !set.fill {
        own.fill = timing.fill;
    }
    let (
        Content::Keyframes { frames, easing, composite, .. },
        Content::Keyframes { frames: new_frames, easing: new_easing, composite: new_composite, .. },
    ) = (&mut animation.content, content)
    else {
        return;
    };
    if !set.frames {
        (*frames, *easing) = (new_frames, new_easing);
    }
    if !set.composite {
        *composite = new_composite;
    }
}

impl Animations {
    /// An element has another style, apart from what animates it. `after` is
    /// `None` if it has none any more. In what `is_hidden` nothing moves.
    pub fn restyle(
        &mut self,
        node: NodeId,
        before: Option<&Rc<ComputedStyle>>,
        after: Option<&Rc<ComputedStyle>>,
        is_hidden: bool,
        find: Find,
        named: &dyn Fn(&str) -> Option<ScrollSource>,
    ) {
        let is_boxless = is_hidden || after.is_none_or(|style| style.display == Display::None);
        let find = |name: &str| {
            // Only what may show an element goes on without a box.
            let shows = |frames: &Rc<[Keyframe]>| {
                let mut all = frames.iter().flat_map(|frame| &*frame.declarations);
                all.any(|declaration| declaration.property == Longhand::Display)
            };
            find(name).filter(|frames| !is_boxless || !is_hidden && shows(frames))
        };
        self.restyle_one((node, None), before, after, is_boxless, &find, named);
        let is_item = after.is_some_and(|style| style.display == Display::ListItem);
        for part in PARTS {
            let of = |style: Option<&Rc<ComputedStyle>>| {
                style.and_then(|style| style.parts.as_ref()?.get(part).cloned())
            };
            let (before, after) = (of(before), of(after));
            if before.is_some() || after.is_some() {
                let has_none = |style: &Rc<ComputedStyle>| match part {
                    PseudoElement::Before | PseudoElement::After => style.generated.content.is_none(),
                    PseudoElement::Marker => !is_item,
                    _ => false,
                };
                let is_boxless = is_boxless || after.as_ref().is_none_or(has_none);
                self.restyle_one(
                    (node, Some(part)),
                    before.as_ref(),
                    after.as_ref(),
                    is_boxless,
                    &find,
                    named,
                );
            }
        }
    }

    /// Ends what belongs to an element that left the document.
    pub fn forget(&mut self, node: NodeId) {
        self.end_all((node, None));
        PARTS.iter().for_each(|part| self.end_all((node, Some(*part))));
    }

    /// Ends what belongs to elements that have no style any more.
    pub fn retain(&mut self, is_there: impl Fn(NodeId) -> bool) {
        let gone: Vec<Target> = self.styled.keys().filter(|(node, _)| !is_there(*node)).copied().collect();
        for target in gone {
            self.end_all(target);
        }
    }

    fn end_all(&mut self, target: Target) {
        let Some(styled) = self.styled.remove(&target) else { return };
        let transitions = styled.transitions.into_iter().map(|(_, handle)| handle);
        for handle in styled.animations.into_iter().map(|(_, handle)| handle).chain(transitions) {
            self.end(&handle);
        }
    }

    /// Cancels one that its style does not want any more.
    fn end(&mut self, handle: &Handle) {
        self.change(handle, |animation, now| {
            animation.is_owned = false;
            animation.cancel(now);
        });
    }

    fn restyle_one(
        &mut self,
        target: Target,
        before: Option<&Rc<ComputedStyle>>,
        after: Option<&Rc<ComputedStyle>>,
        is_boxless: bool,
        find: Find,
        named: &dyn Fn(&str) -> Option<ScrollSource>,
    ) {
        let Some(after) = after else { return self.end_all(target) };
        let none = MotionStyle::default();
        let motion = after.motion.as_deref().unwrap_or(&none);
        let mut styled = self.styled.remove(&target).unwrap_or_default();
        self.restyle_animations(target, &mut styled, motion, find, named);
        self.restyle_transitions(target, &mut styled, motion, before, after, is_boxless);
        if !styled.animations.is_empty() || !styled.transitions.is_empty() {
            self.styled.insert(target, styled);
        }
    }

    fn restyle_animations(
        &mut self,
        target: Target,
        styled: &mut Styled,
        motion: &MotionStyle,
        find: Find,
        named: &dyn Fn(&str) -> Option<ScrollSource>,
    ) {
        let names = &motion.names;
        if names.iter().flatten().next().is_none() && styled.animations.is_empty() {
            return;
        }
        let mut old = std::mem::take(&mut styled.animations);
        // The last ones with a name go on, if there are fewer of them now.
        for (index, name) in names.iter().enumerate().rev() {
            let Some(name) = name else { continue };
            let Some(frames) = find(name) else { continue };
            let known = old.iter().rposition(|(other, _)| other == name).map(|at| old.remove(at).1);
            let timing = Timing {
                delay: cycled(&motion.delays, index).flatten().unwrap_or(0.0),
                duration: cycled(&motion.durations, index).flatten().unwrap_or(0.0),
                iterations: cycled(&motion.counts, index).unwrap_or(1.0),
                direction: cycled(&motion.directions, index).unwrap_or_default(),
                fill: cycled(&motion.fills, index).unwrap_or_default(),
                ..Timing::default()
            };
            let easing = cycled(&motion.easings, index).unwrap_or(Easing::EASE);
            let composite = cycled(&motion.composites, index).unwrap_or_default();
            let content = Content::Keyframes { frames, easing, composite, accumulates: false };
            let is_paused = cycled(&motion.paused, index).unwrap_or(false);
            let timeline = cycled(&motion.timelines, index).unwrap_or(Timeline::Auto);
            let scroll = scroll_timeline(target, motion, index, &timeline, named);
            let has_timeline = matches!(timeline, Timeline::Auto) || scroll.is_some();
            let handle = if let Some(handle) = known {
                self.change(&handle, |animation, now| {
                    animation.index = index;
                    take(animation, timing, content);
                    if !animation.set_by_script.timeline {
                        animation.set_scroll(scroll.clone());
                        if animation.had_timeline != has_timeline {
                            animation.set_timeline(has_timeline.then_some(0.0), now);
                        }
                    }
                    animation.had_timeline = has_timeline;
                    animation.changed(now);
                    if !animation.set_by_script.playing
                        && animation.was_paused != is_paused
                        && animation.play_state(now) != PlayState::Idle
                    {
                        // Neither fails, as these never run backwards.
                        _ = if is_paused { animation.pause(now) } else { animation.play(false, now) };
                    }
                    animation.was_paused = is_paused;
                });
                handle
            } else {
                let source = Source::Style(name.clone());
                let mut animation = Animation::new(self.next_id(), Some(target), timing, content, source);
                (animation.index, animation.was_paused) = (index, is_paused);
                animation.set_scroll(scroll.clone());
                (animation.has_timeline, animation.had_timeline) = (has_timeline, has_timeline);
                self.begin(animation, is_paused)
            };
            styled.animations.push((name.clone(), handle));
        }
        styled.animations.reverse();
        old.iter().for_each(|(_, handle)| self.end(handle));
    }

    fn begin(&mut self, animation: Animation, is_paused: bool) -> Handle {
        let handle = animation.into_handle();
        let start = |animation: &mut Animation, now: f64| -> Result<(), Fault> {
            if is_paused { animation.pause(now) } else { animation.play(true, now) }
        };
        _ = self.change(&handle, start);
        handle
    }

    fn restyle_transitions(
        &mut self,
        target: Target,
        styled: &mut Styled,
        motion: &MotionStyle,
        before: Option<&Rc<ComputedStyle>>,
        after: &Rc<ComputedStyle>,
        is_boxless: bool,
    ) {
        let has_any =
            motion.target_durations.iter().chain(&motion.target_delays).any(|time| *time > Some(0.0));
        if !has_any && styled.transitions.is_empty() {
            return;
        }
        let now = self.now;
        // Scripts may have ended some of them.
        styled.transitions.retain(|(_, handle)| handle.borrow().play_state(now) != PlayState::Idle);
        if is_boxless && course(motion, Longhand::Display).is_none_or(|course| !course.is_discrete) {
            for (_, handle) in std::mem::take(&mut styled.transitions) {
                self.end(&handle);
            }
            return;
        }
        // Another zoom alone does not start any.
        let (before, after) = (before.map(ComputedStyle::without_zoom), &after.without_zoom());
        let before = before.as_ref();
        let mut probe = Probe((**after).clone());
        // Those that go on, turn around or end.
        let mut known = Vec::new();
        for (property, handle) in std::mem::take(&mut styled.transitions) {
            known.push(property);
            let Some((to, current, at)) = ends(&handle.borrow(), now) else { continue };
            let own = course(motion, property);
            let is_covered = motion.targets.iter().any(|target| target.covers(property));
            let is_same = probe.compare(property, &to, after) == Mixed::Same;
            let is_over = handle.borrow().is_finished();
            if is_same && is_covered {
                styled.transitions.push((property, handle));
                continue;
            }
            if is_over {
                // It has no effect any more, so that this is like any other change.
                known.pop();
                self.end(&handle);
                continue;
            }
            let own = own.filter(|own| probe.can_go(property, &current, after, own));
            if let Some(own) = own {
                let Source::Transition(old) = handle.borrow().source.clone() else { continue };
                let is_back = probe.compare(property, &old.start, after) == Mixed::Same;
                let (start, factor) = if is_back {
                    (to, (at * old.factor + (1.0 - old.factor)).abs().min(1.0))
                } else {
                    (current.clone(), 1.0)
                };
                self.end(&handle);
                let next = self.transition(target, property, [current, after.clone()], own, start, factor);
                styled.transitions.push((property, next));
            } else {
                self.end(&handle);
            }
        }
        let Some(before) = before.filter(|before| has_any && before.display != Display::None) else { return };
        let covered = self.covered(target);
        Longhand::with_all(|all| {
            for property in all {
                if property.is_fixed() || known.contains(property) || covered.contains(property) {
                    continue;
                }
                let Some(own) = course(motion, *property) else { continue };
                if probe.can_go(*property, before, after, &own) {
                    let ends = [before.clone(), after.clone()];
                    let next = self.transition(target, *property, ends, own, before.clone(), 1.0);
                    styled.transitions.push((*property, next));
                }
            }
        });
    }

    /// What other animations change, so that it does not matter what a style
    /// says about it.
    fn covered(&self, (node, part): Target) -> Vec<Longhand> {
        let all = self.active.get(&node).into_iter().flatten().map(|handle| handle.borrow());
        all.filter(|animation| {
            !matches!(animation.content, Content::Transition { .. })
                && animation.target == Some((node, part))
                && animation.is_in_effect(self.now)
        })
        .flat_map(|animation| animation.properties())
        .collect()
    }

    fn transition(
        &mut self,
        target: Target,
        property: Longhand,
        [from, to]: [Rc<ComputedStyle>; 2],
        course: Course,
        start: Rc<ComputedStyle>,
        factor: f64,
    ) -> Handle {
        let timing = Timing {
            delay: if course.delay < 0.0 { course.delay * factor } else { course.delay },
            duration: course.duration * factor,
            easing: course.easing,
            fill: Fill::Backwards,
            ..Timing::default()
        };
        let (whole, own) = ((from.clone(), to.clone()), timing.clone());
        let source = Source::Transition(Reversing {
            property,
            from: whole.0,
            to: whole.1,
            timing: own,
            start,
            factor,
        });
        let content = Content::Transition { property, from, to };
        let animation = Animation::new(self.next_id(), Some(target), timing, content, source);
        self.begin(animation, false)
    }
}
