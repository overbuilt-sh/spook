//! Animations of a document, from its styles and from scripts, without
//! anything that shows them: <https://drafts.csswg.org/web-animations/>

mod animation;
mod course;
mod events;
mod line;
mod style;
mod timing;

pub use animation::{
    Animation, Clock, Content, Fault, Handle, News, PlayState, Reversing, Set, Source, Target,
};
pub use course::{Course, Span};
pub use events::{Event, EventKind};
pub use line::{Kind as LineKind, Line, Place, Source as LineSource, Stuck, Subject, WHOLE};
pub use timing::{Moment, Phase, Timing};

use spook_css::{Effect, Effects, Longhand};
use spook_dom::NodeId;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use style::Styled;

/// How somebody watches an animation that is on its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Watch {
    /// All of its frames count.
    Closely,
    /// Nobody can see it.
    Rarely,
    /// It is known until this time, and needs nothing before that.
    Until(f64),
}

/// How long what nobody sees stays as it is, in milliseconds.
const HIDDEN: f64 = 200.0;

/// All animations of a document that do something, or will.
#[derive(Default)]
pub struct Animations {
    /// By their targets.
    active: HashMap<NodeId, Vec<Handle>>,
    /// Those that have no target.
    loose: Vec<Handle>,
    /// What styles ask for.
    styled: HashMap<Target, Styled>,
    last_id: u64,
    now: f64,
    /// Nodes with other effects than were asked for last.
    dirty: HashSet<NodeId>,
    /// Counts changes to effects.
    version: u64,
    /// Those that scripts may have to hear about.
    noted: Vec<Handle>,
    /// Those that ended since events were made.
    leaving: Vec<Handle>,
    /// Elements where some may hide others by now.
    crowded: HashSet<NodeId>,
    /// All that somebody follows, or a script knows.
    lines: Vec<Weak<Line>>,
    /// Those whose style says what to follow.
    askers: Vec<Weak<RefCell<Animation>>>,
    /// Whether nobody has looked for what some of them follow yet.
    has_new_askers: bool,
    /// Whether nobody knows yet where some line is, so that it takes a frame.
    has_new_lines: bool,
}

impl Animations {
    /// The time in milliseconds, as of the last frame.
    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty() && self.loose.is_empty() && self.leaving.is_empty() && self.noted.is_empty()
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// One that a script makes, which does not play yet.
    pub fn create(&mut self, target: Option<Target>, timing: Timing, content: Content) -> Handle {
        let id = self.next_id();
        Animation::new(id, target, timing, content, Source::Script).into_handle()
    }

    /// Those with a target in no particular order.
    pub fn all(&self) -> impl Iterator<Item = &Handle> {
        self.active.values().flatten().chain(&self.loose)
    }

    /// How many elements have some.
    pub fn count(&self) -> usize {
        self.active.len()
    }

    /// Those of an element and its pseudo-elements, the weakest first.
    pub fn of(&self, node: NodeId) -> Vec<Handle> {
        let mut all = self.active.get(&node).cloned().unwrap_or_default();
        all.sort_by_key(|animation| animation.borrow().order());
        all
    }

    fn touch(&mut self, target: Option<Target>) {
        if let Some((node, _)) = target {
            self.dirty.insert(node);
            self.version += 1;
        }
    }

    /// Does something to an animation, which may be another one after that in
    /// every respect.
    pub fn change<T>(&mut self, handle: &Handle, run: impl FnOnce(&mut Animation, f64) -> T) -> T {
        let before = handle.borrow().target;
        let result = run(&mut handle.borrow_mut(), self.now);
        let after = handle.borrow().target;
        self.touch(before);
        if before != after {
            self.touch(after);
            self.leave(handle, before);
        }
        self.note(handle);
        if handle.borrow().is_alive(self.now) {
            self.enter(handle, after);
            if let Some((node, _)) = after
                && self.active.get(&node).is_some_and(|all| all.len() > 1)
            {
                self.crowded.insert(node);
            }
        } else {
            self.leave(handle, after);
            if handle.borrow().owes_events(self.now) {
                self.leaving.push(handle.clone());
            }
        }
        result
    }

    fn note(&mut self, handle: &Handle) {
        if !handle.borrow().news.is_empty() && !self.noted.iter().any(|known| Rc::ptr_eq(known, handle)) {
            self.noted.push(handle.clone());
        }
    }

    fn enter(&mut self, handle: &Handle, target: Option<Target>) {
        let list = match target {
            Some((node, _)) => self.active.entry(node).or_default(),
            None => &mut self.loose,
        };
        if !list.iter().any(|known| Rc::ptr_eq(known, handle)) {
            list.push(handle.clone());
        }
    }

    fn leave(&mut self, handle: &Handle, target: Option<Target>) {
        let Some((node, _)) = target else {
            return self.loose.retain(|known| !Rc::ptr_eq(known, handle));
        };
        if let Some(list) = self.active.get_mut(&node) {
            list.retain(|known| !Rc::ptr_eq(known, handle));
            if list.is_empty() {
                self.active.remove(&node);
            }
        }
    }

    /// Whether anything follows something else than time.
    pub fn has_lines(&self) -> bool {
        !self.lines.is_empty() || !self.askers.is_empty()
    }

    pub fn has_askers(&self) -> bool {
        !self.askers.is_empty()
    }

    pub fn has_new_askers(&self) -> bool {
        self.has_new_askers
    }

    /// Everything that anybody follows, for whoever finds out where that is.
    pub fn take_lines(&mut self) -> Vec<Rc<Line>> {
        self.has_new_lines = false;
        self.lines()
    }

    fn lines(&mut self) -> Vec<Rc<Line>> {
        self.lines.retain(|line| line.strong_count() > 0);
        self.lines.iter().filter_map(Weak::upgrade).collect()
    }

    /// Has a line be among [`Self::lines`] for as long as it is used.
    pub fn add_line(&mut self, line: &Rc<Line>) {
        if !self.lines.iter().any(|known| std::ptr::eq(known.as_ptr(), Rc::as_ptr(line))) {
            self.lines.push(Rc::downgrade(line));
        }
    }

    /// Goes on with what follows a line, after some of these have moved but
    /// before the next frame.
    pub fn catch_up(&mut self) {
        let all: Vec<Handle> = self.all().filter(|one| one.borrow().line().is_some()).cloned().collect();
        for handle in all {
            let now = self.now;
            handle.borrow_mut().catch_up(now);
            if handle.borrow_mut().has_moved(now) {
                let target = handle.borrow().target;
                self.touch(target);
            }
            self.note(&handle);
        }
    }

    /// Starts what began to wait for a frame since this one did, before that is
    /// drawn.
    pub fn start_waiting(&mut self) {
        let waits = |one: &&Handle| one.borrow().is_pending() && one.borrow().line().is_none();
        let all: Vec<Handle> = self.all().filter(waits).cloned().collect();
        for handle in all {
            self.change(&handle, |animation, now| animation.settle(now));
        }
    }

    /// Forgets one that nobody can reach any more.
    pub fn let_go(&mut self, handle: &Handle) {
        let target = handle.borrow().target;
        self.leave(handle, target);
    }

    /// What promises have to be told, in the order that it happened.
    pub fn take_news(&mut self) -> Vec<(Handle, Vec<News>)> {
        let noted = std::mem::take(&mut self.noted);
        noted.into_iter().map(|handle| (handle.clone(), handle.borrow_mut().take_news())).collect()
    }

    /// What happened since the last frame to those that ended.
    pub fn take_last_events(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for handle in std::mem::take(&mut self.leaving) {
            events::collect(&handle, self.now, &mut events);
        }
        events
    }

    /// The effects on an element up to those of one animation, which counts
    /// even if others hide it for good.
    pub fn effects_up_to(&self, handle: &Handle, node: NodeId) -> Vec<Effect> {
        let last = handle.borrow().order();
        let mut all = self.of(node);
        all.retain(|other| {
            let other = other.borrow();
            other.order() < last && other.target == Some((node, None))
        });
        let own = handle.borrow().effect_to_commit(self.now);
        all.iter().filter_map(|other| other.borrow().effect(self.now)).chain(own).collect()
    }

    /// Goes to another time. Returns the events that come from that.
    pub fn advance(&mut self, now: f64) -> Vec<Event> {
        self.now = now;
        let mut events = self.take_last_events();
        let all: Vec<Handle> = self.all().cloned().collect();
        let mut done = std::mem::take(&mut self.crowded);
        for handle in all {
            let (target, was_done) = {
                let mut animation = handle.borrow_mut();
                let was_done = animation.is_finished();
                animation.advance(now);
                (animation.target, was_done)
            };
            if handle.borrow_mut().has_moved(now) {
                self.touch(target);
            }
            events::collect(&handle, now, &mut events);
            self.note(&handle);
            if !handle.borrow().is_alive(now) {
                self.leave(&handle, target);
            } else if !was_done && handle.borrow().is_finished() {
                done.extend(target.map(|(node, _)| node));
            }
        }
        for node in done {
            self.remove_replaced(node);
        }
        events
    }

    /// Lets go of what others hide for good:
    /// <https://drafts.csswg.org/web-animations/#removing-replaced-animations>
    fn remove_replaced(&mut self, node: NodeId) {
        let mut covered: HashSet<(Option<spook_css::PseudoElement>, Longhand)> = HashSet::new();
        for handle in self.of(node).into_iter().rev() {
            let (part, properties, is_replaceable, target) = {
                let animation = handle.borrow();
                let part = animation.target.and_then(|(_, part)| part);
                let is_replaceable = animation.is_replaceable(self.now);
                (part, animation.properties(), is_replaceable, animation.target)
            };
            if !is_replaceable {
                continue;
            }
            // Beyond some number, custom ones share a name here.
            let is_hidden =
                |property: &Longhand| *property != Longhand::Custom && covered.contains(&(part, *property));
            if !properties.is_empty() && properties.iter().all(is_hidden) && !handle.borrow().persists {
                handle.borrow_mut().remove();
                self.touch(target);
                self.note(&handle);
                self.leave(&handle, target);
            } else {
                covered.extend(properties.into_iter().map(|property| (part, property)));
            }
        }
    }

    /// When to go on, or `None` if nothing happens by itself. This is the
    /// current time if something always moves. If scripts hear of iterations,
    /// `has_listeners`.
    pub fn next_change(&self, has_listeners: bool, watch: &dyn Fn(&Animation) -> Watch) -> Option<f64> {
        if !self.leaving.is_empty() || !self.noted.is_empty() || self.has_new_askers || self.has_new_lines {
            return Some(self.now);
        }
        let mut next: Option<f64> = None;
        for animation in self.all() {
            let animation = animation.borrow();
            let Some(mut change) = animation.next_change(self.now) else { continue };
            if change <= self.now {
                if animation.is_pending() {
                    return Some(self.now);
                }
                let until = match watch(&animation) {
                    Watch::Closely => return Some(self.now),
                    Watch::Rarely => self.now + HIDDEN,
                    Watch::Until(time) => time,
                };
                change = until.min(animation.next_event(self.now, has_listeners));
            }
            next = Some(next.map_or(change, |next| next.min(change)));
        }
        next
    }

    /// Whether effects are different since they were taken.
    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// The effects that are different.
    pub fn take_effects(&mut self) -> Vec<(NodeId, Effects)> {
        let dirty = std::mem::take(&mut self.dirty);
        dirty.into_iter().map(|node| (node, self.effects(node))).collect()
    }

    fn effects(&self, node: NodeId) -> Effects {
        let mut effects = Effects::default();
        for animation in self.of(node) {
            let animation = animation.borrow();
            let Some(effect) = animation.effect(self.now) else { continue };
            let Some(part) = animation.target.and_then(|(_, part)| part) else {
                effects.own.push(effect);
                continue;
            };
            match effects.parts.iter_mut().find(|(other, _)| *other == part) {
                Some((_, list)) => list.push(effect),
                None => effects.parts.push((part, vec![effect])),
            }
        }
        effects
    }
}
