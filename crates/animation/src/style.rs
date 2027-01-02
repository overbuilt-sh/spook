//! Animations that styles ask for:
//! <https://drafts.csswg.org/css-animations/#animations>,
//! <https://drafts.csswg.org/css-transitions/#starting>

use crate::animation::{Animation, Clock, Content, Handle, PlayState, Reversing, Source, Target};
use crate::line::{Kind, Line};
use crate::timing::{Phase, Timing};
use crate::{Animations, Fault};
use spook_css::easing::Easing;
use spook_css::mix::How;
use spook_css::motion::{self, Fill, MotionStyle, cycled};
use spook_css::timeline::{RangeEdge, Timeline};
use spook_css::{ComputedStyle, Display, Keyframe, Longhand, Mixed, PARTS, PseudoElement};
use spook_dom::NodeId;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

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

/// How a transition goes.
struct Course {
    duration: f64,
    delay: f64,
    easing: Easing,
    is_discrete: bool,
}

/// How to get to the value of a property, if its style has a transition.
fn course(style: &MotionStyle, property: Longhand) -> Option<Course> {
    course_of(style, |target| target.covers(property))
}

fn course_of(style: &MotionStyle, covers: impl Fn(&motion::Target) -> bool) -> Option<Course> {
    course_at(style, style.targets.iter().rposition(covers)?)
}

/// What a style says for one of its targets.
fn course_at(style: &MotionStyle, index: usize) -> Option<Course> {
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
        (own.duration, own.is_auto) = (timing.duration, timing.is_auto);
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

/// What a style wants, as far as nobody has to look for it.
fn clock(wanted: &Timeline) -> Option<Clock> {
    match wanted {
        Timeline::Auto => Some(Clock::Document(0.0)),
        Timeline::None => Some(Clock::Nothing),
        Timeline::Named(_) | Timeline::Scroll(..) | Timeline::View(..) => None,
    }
}

impl Animation {
    /// Follows what its style wants from now on.
    fn want(&mut self, wanted: Timeline, now: f64) {
        if self.wanted == wanted {
            return;
        }
        if !self.set_by_script.timeline {
            match clock(&wanted) {
                Some(clock) => self.set_timeline(clock, now),
                // It goes on as before until somebody has looked.
                None if self.line().is_some() => {}
                None => self.set_timeline(Clock::Line(Line::missing()), now),
            }
        }
        self.wanted = wanted;
    }

    fn want_range(&mut self, [start, end]: [RangeEdge; 2], now: f64) {
        let [old_start, old_end] = self.range().clone();
        let [keeps_start, keeps_end] = self.set_by_script.range;
        let start = if keeps_start { old_start } else { start };
        self.set_range([start, if keeps_end { old_end } else { end }], now);
    }

    /// Whether somebody has to look for what it follows.
    fn asks(&self) -> bool {
        self.is_owned && !self.set_by_script.timeline && clock(&self.wanted).is_none()
    }
}

impl Animations {
    /// Those whose styles say what to follow, in words that depend on what is
    /// around them.
    pub fn askers(&mut self) -> Vec<(Handle, Target, Timeline)> {
        self.has_new_askers = false;
        self.askers.retain(|weak| weak.upgrade().is_some_and(|handle| handle.borrow().asks()));
        let all = self.askers.iter().filter_map(|weak| {
            let handle = weak.upgrade()?;
            let (owner, wanted) = (handle.borrow().owner?, handle.borrow().wanted.clone());
            Some((handle, owner, wanted))
        });
        all.collect()
    }

    /// Has one of them follow something, or nothing if that is not there.
    pub fn follow(&mut self, handle: &Handle, kind: Option<Kind>) {
        let kind = kind.unwrap_or(Line::NOWHERE);
        if handle.borrow().line().is_some_and(|line| line.is_styled && line.kind == kind) {
            return;
        }
        let known = self.lines().into_iter().find(|line| line.is_styled && line.kind == kind);
        let line = known.unwrap_or_else(|| {
            self.has_new_lines = true;
            Line::new(kind, true)
        });
        self.add_line(&line);
        self.change(handle, |animation, now| animation.set_timeline(Clock::Line(line), now));
    }

    fn ask(&mut self, handle: &Handle) {
        let is_known = |weak: &Weak<_>| std::ptr::eq(weak.as_ptr(), Rc::as_ptr(handle));
        if handle.borrow().asks() {
            self.has_new_askers = true;
            if !self.askers.iter().any(is_known) {
                self.askers.push(Rc::downgrade(handle));
            }
        }
    }

    /// An element has another style, apart from what animates it. `after` is
    /// `None` if it has none any more. In what `is_hidden` nothing moves.
    pub fn restyle(
        &mut self,
        node: NodeId,
        before: Option<&Rc<ComputedStyle>>,
        after: Option<&Rc<ComputedStyle>>,
        is_hidden: bool,
        find: Find,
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
        self.restyle_one((node, None), before, after, is_boxless, &find);
        let is_item = after.is_some_and(|style| style.display == Display::ListItem);
        for part in PARTS {
            let of = |style: Option<&Rc<ComputedStyle>>| {
                style.and_then(|style| style.parts.as_ref()?.get(part).cloned())
            };
            let (before, after) = (of(before), of(after));
            if before.is_some() || after.is_some() {
                let has_none = |style: &Rc<ComputedStyle>| match part {
                    PseudoElement::Before
                    | PseudoElement::After
                    | PseudoElement::PickerIcon
                    | PseudoElement::Checkmark => style.generated.content.is_none(),
                    PseudoElement::Marker => !is_item,
                    _ => false,
                };
                let is_boxless = is_boxless || after.as_ref().is_none_or(has_none);
                self.restyle_one((node, Some(part)), before.as_ref(), after.as_ref(), is_boxless, &find);
            }
        }
    }

    /// Ends what belongs to an element that left the document.
    fn forget(&mut self, node: NodeId) {
        self.end_all((node, None));
        PARTS.iter().for_each(|part| self.end_all((node, Some(*part))));
    }

    /// The same for many, few of which have anything.
    pub fn forget_all(&mut self, gone: &[NodeId]) {
        if self.styled.is_empty() {
            return;
        }
        let styled: HashSet<NodeId> = self.styled.keys().map(|(node, _)| *node).collect();
        gone.iter().filter(|node| styled.contains(node)).for_each(|node| self.forget(*node));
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

    pub fn restyle_one(
        &mut self,
        target: Target,
        before: Option<&Rc<ComputedStyle>>,
        after: Option<&Rc<ComputedStyle>>,
        is_boxless: bool,
        find: Find,
    ) {
        let Some(after) = after else { return self.end_all(target) };
        let none = MotionStyle::default();
        let motion = after.motion.as_deref().unwrap_or(&none);
        let mut styled = self.styled.remove(&target).unwrap_or_default();
        self.restyle_animations(target, &mut styled, motion, find);
        self.restyle_transitions(target, &mut styled, motion, before, after, is_boxless);
        if !styled.animations.is_empty() || !styled.transitions.is_empty() {
            self.styled.insert(target, styled);
        }
    }

    fn restyle_animations(&mut self, target: Target, styled: &mut Styled, motion: &MotionStyle, find: Find) {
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
            let duration = cycled(&motion.durations, index).flatten();
            let timing = Timing {
                delay: cycled(&motion.delays, index).flatten().unwrap_or(0.0),
                duration: duration.unwrap_or(0.0),
                is_auto: duration.is_none(),
                iterations: cycled(&motion.counts, index).unwrap_or(1.0),
                direction: cycled(&motion.directions, index).unwrap_or_default(),
                fill: cycled(&motion.fills, index).unwrap_or_default(),
                ..Timing::default()
            };
            let easing = cycled(&motion.easings, index).unwrap_or(Easing::EASE);
            let composite = cycled(&motion.composites, index).unwrap_or_default();
            let content = Content::Keyframes { frames, easing, composite, accumulates: false };
            let is_paused = cycled(&motion.paused, index).unwrap_or(false);
            let wanted = cycled(&motion.timelines, index).unwrap_or_default();
            let range = [&motion.range_starts, &motion.range_ends].map(|all| cycled(all, index).flatten());
            let is_other = known.as_ref().is_none_or(|known| known.borrow().wanted != wanted);
            let handle = if let Some(handle) = known {
                self.change(&handle, |animation, now| {
                    animation.index = index;
                    take(animation, timing, content);
                    animation.want(wanted, now);
                    animation.want_range(range, now);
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
                animation.want(wanted, self.now);
                animation.want_range(range, self.now);
                self.begin(animation, is_paused)
            };
            if is_other {
                self.ask(&handle);
            }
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
        let mut start = |property: Longhand, own: Course| {
            if !known.contains(&property)
                && !covered.contains(&property)
                && probe.can_go(property, before, after, &own)
            {
                let ends = [before.clone(), after.clone()];
                let next = self.transition(target, property, ends, own, before.clone(), 1.0);
                styled.transitions.push((property, next));
            }
        };
        let targets: Vec<_> = motion.targets.iter().map(motion::Target::covered).collect();
        #[cfg(test)]
        tests::LOOKED_UP.set(tests::LOOKED_UP.get() + targets.len());
        Longhand::with_all(|all| {
            for property in all.iter().filter(|property| !property.is_fixed()) {
                let index = targets.iter().rposition(|target| target.covers(*property));
                if let Some(own) = index.and_then(|index| course_at(motion, index)) {
                    start(*property, own);
                }
            }
        });
        let is_discrete = motion.discrete.contains(&true);
        for name in before.custom_changes(after, is_discrete) {
            let own = course_of(motion, |target| target.covers_custom(&name));
            if let Some((own, property)) = own.zip(Longhand::custom(&name)) {
                start(property, own);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// How many names of properties styles were asked for.
        pub static LOOKED_UP: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn names_of_targets_are_looked_up_once() {
        let style = |opacity| {
            let targets = ["margin", "opacity"].map(|name| motion::Target::Named(name.into())).into();
            let motion =
                MotionStyle { targets, target_durations: vec![Some(100.0)], ..MotionStyle::default() };
            let mut style = ComputedStyle::default();
            (style.opacity, style.motion) = (opacity, Some(motion.into()));
            Rc::new(style)
        };
        let mut document = spook_dom::Document::new();
        let (moved, other) = (document.create_text("a"), document.create_text("b"));
        let mut animations = Animations::default();
        for (round, node) in [moved, other].into_iter().enumerate() {
            animations.restyle(node, Some(&style(0.5)), Some(&style(1.0)), false, &|_| None);
            assert_eq!(LOOKED_UP.get(), 2 * (round + 1));
            assert_eq!(animations.styled[&(node, None)].transitions.len(), 1);
        }
        animations.forget_all(&[other]);
        assert_eq!(animations.styled.keys().collect::<Vec<_>>(), [&(moved, None)]);
        animations.forget_all(&[other, moved]);
        assert!(animations.styled.is_empty());
    }
}
