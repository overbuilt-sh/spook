//! Elements that animate others, without scripts:
//! <https://svgwg.org/specs/animations/>
//!
//! Each outermost `<svg>` has a timeline of its own. What animations do is
//! kept beside the attributes of elements, where styles and drawings look for
//! it.

mod clock;
mod effect;
mod timing;
mod value;

pub use clock::{Time, clock_value};
pub use effect::Around;
pub use timing::Change;

use crate::outermost;
use crate::scene::{href, is_wanted};
use clock::Base;
use effect::{NO_MOTION, Values, by_id, is_both, is_property, list_of, takes_transform, target_of};
use spook_dom::{Animated, Document, Element, Namespace, NodeId};
use std::collections::HashMap;
use timing::{Interval, Origin, Rules, Timing};
use value::Value;

/// The element that an animation is about.
pub fn target(document: &Document, node: NodeId) -> Option<NodeId> {
    match href(document.element(node)?) {
        Some(address) => target_of(document, node, address),
        None => document.parent(node).filter(|parent| document.element(*parent).is_some()),
    }
}

/// How long an animation takes once in seconds, if it says that.
pub fn simple_duration(element: &Element) -> Option<f64> {
    let simple = Rules::new(element).simple;
    simple.is_definite().then(|| simple.seconds())
}

/// An element that animates another one.
#[derive(Debug)]
struct Animation {
    node: NodeId,
    target: Option<NodeId>,
    timing: Timing,
    /// Which animations its times depend on: whether that is about its end,
    /// the place of the condition, and the other one.
    links: Vec<(bool, usize, Option<usize>)>,
}

/// Something that scripts are told about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub node: NodeId,
    pub change: Change,
}

/// The animations of an outermost `<svg>`.
#[derive(Debug)]
pub struct Timeline {
    pub root: NodeId,
    now: Time,
    /// In the order of the document.
    animations: Vec<Animation>,
    /// The version of the document that they are from.
    version: Option<u64>,
    /// The elements that something is done to.
    touched: Vec<NodeId>,
}

/// When a timeline has something to do next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    /// In every frame.
    Always,
    /// After some seconds.
    After(f64),
    Never,
}

impl Timeline {
    pub fn new(root: NodeId) -> Self {
        Self { root, now: Time::EARLIEST, animations: Vec::new(), version: None, touched: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.animations.is_empty() && self.touched.is_empty()
    }

    /// Finds the animations again if the document changed. Those that were
    /// there go on.
    pub fn sync(&mut self, document: &Document) {
        if self.version.replace(document.version()) == Some(document.version()) {
            return;
        }
        let mut known: HashMap<NodeId, Animation> =
            self.animations.drain(..).map(|animation| (animation.node, animation)).collect();
        let mut nodes: Vec<NodeId> = document.animations().collect();
        nodes.retain(|node| outermost(document, *node) == self.root);
        nodes.sort_by(|a, b| document.compare(*a, *b));
        for (node, element) in nodes.into_iter().filter_map(|node| Some((node, document.element(node)?))) {
            let elements = document.ancestors(node).filter_map(|other| document.element(other));
            if !is_wanted(element) || !elements.take_while(|e| e.namespace == Namespace::Svg).all(is_wanted) {
                continue;
            }
            let target = target(document, node);
            let rules = Rules::new(element);
            let animation = match known.remove(&node) {
                Some(mut animation) => {
                    animation.target = target;
                    if animation.timing.rules != rules {
                        animation.timing.change(rules, self.now);
                    }
                    animation
                }
                None => {
                    // Numbers of intervals say which element they are from.
                    let timing = Timing::new(rules, node.to_bits() << 32);
                    Animation { node, target, timing, links: Vec::new() }
                }
            };
            self.animations.push(animation);
        }
        let places: HashMap<NodeId, usize> =
            self.animations.iter().enumerate().map(|(place, animation)| (animation.node, place)).collect();
        let mut ids = HashMap::new();
        for (own, animation) in self.animations.iter_mut().enumerate() {
            let rules = &animation.timing.rules;
            let all = [(false, &rules.begins), (true, &rules.ends)];
            let conditions =
                all.into_iter().flat_map(|(ends, list)| list.iter().enumerate().map(move |c| (ends, c)));
            let links = conditions.filter_map(|(ends, (place, condition))| {
                let base = match &condition.base {
                    Base::Sync { id, .. } | Base::Repeat { id: Some(id), .. } => {
                        let node = *ids
                            .entry((document.root_of(animation.node), id.clone()))
                            .or_insert_with(|| by_id(document, animation.node, id));
                        node.and_then(|node| places.get(&node).copied())
                    }
                    Base::Repeat { id: None, .. } => Some(own),
                    _ => return None,
                };
                Some((ends, place, base))
            });
            animation.links = links.collect();
        }
    }

    /// Passes times on between animations that depend on each other. Returns
    /// whether that changed any.
    fn connect(&mut self) -> bool {
        let mut changed = false;
        for own in 0..self.animations.len() {
            if self.animations[own].links.is_empty() {
                continue;
            }
            let links = std::mem::take(&mut self.animations[own].links);
            let mut news = Vec::new();
            let mut valid = Vec::new();
            for (ends, place, base) in &links {
                let Some(base) = base.map(|base| &self.animations[base].timing) else { continue };
                let rules = &self.animations[own].timing.rules;
                let condition = &(if *ends { &rules.ends } else { &rules.begins })[*place];
                let mut add = |time: Time, id: u64| {
                    valid.push((*ends, *place, id));
                    let time = time.plus(condition.offset);
                    news.push((*ends, time, Origin::Sync(*place, id)));
                };
                match condition.base {
                    Base::Sync { ends, .. } => {
                        for Interval { id, begin, end } in base.past.iter().chain(&base.current) {
                            add(if ends { *end } else { *begin }, *id);
                        }
                    }
                    Base::Repeat { count, .. } => {
                        if let Some((time, id)) = base.repeated(count) {
                            add(time, id);
                        }
                    }
                    _ => {}
                }
            }
            let timing = &mut self.animations[own].timing;
            // Intervals that are only long over still count.
            let oldest = |ends: bool, place: usize| {
                valid.iter().filter(|v| (v.0, v.1) == (ends, place)).map(|v| v.2).min()
            };
            let mut is_new = timing.retain_synced(|ends, place, id| {
                valid.contains(&(ends, place, id))
                    || oldest(ends, place).is_some_and(|oldest| id < oldest && id >> 32 == oldest >> 32)
            });
            for (ends, time, origin) in news {
                is_new |= timing.add(ends, time, origin);
            }
            if is_new {
                changed |= timing.adapt(self.now);
            }
            self.animations[own].links = links;
        }
        changed
    }

    /// Lets everything happen that does at the current time.
    fn settle(&mut self, count: bool, events: &mut Vec<Event>) {
        // Those that wait for each other could go on forever.
        const MAX_ROUNDS: usize = 100;
        let mut changes = Vec::new();
        for _ in 0..MAX_ROUNDS {
            let mut moved = false;
            for animation in &mut self.animations {
                moved |= animation.timing.update(self.now, count, &mut changes);
                events.extend(changes.drain(..).map(|change| Event { node: animation.node, change }));
            }
            if !self.connect() && !moved {
                break;
            }
        }
    }

    /// Goes to a later time, through everything on the way.
    fn go(&mut self, to: Time, count: bool, events: &mut Vec<Event>) {
        const MAX_STEPS: usize = 100_000;
        self.connect();
        for _ in 0..MAX_STEPS {
            let next = self.animations.iter().filter_map(|a| a.timing.next_change(self.now)).min();
            self.now = next.filter(|next| *next < to).unwrap_or(to);
            self.settle(count, events);
            if self.now == to {
                return;
            }
        }
        self.now = to;
    }

    /// Lets time pass, unless it stands still.
    pub fn advance(&mut self, document: &Document, seconds: f64, is_paused: bool) -> Vec<Event> {
        self.sync(document);
        let mut events = Vec::new();
        self.go(Time::from_seconds(seconds).max(self.now), !is_paused, &mut events);
        events
    }

    /// Jumps to a time. Only what is different there is an event.
    pub fn seek(&mut self, document: &Document, seconds: f64) -> Vec<Event> {
        self.sync(document);
        let to = Time::from_seconds(seconds);
        let active = |timing: &Timing| timing.current.filter(|_| timing.is_active).map(|current| current.id);
        let before: Vec<(Option<u64>, u64)> =
            self.animations.iter().map(|a| (active(&a.timing), a.timing.repetition)).collect();
        if to < self.now {
            self.animations.iter_mut().for_each(|animation| animation.timing.rewind(to));
            self.now = Time::EARLIEST;
        }
        self.go(to, false, &mut Vec::new());
        let mut events = Vec::new();
        for (animation, (old, repetition)) in self.animations.iter_mut().zip(before) {
            let (node, timing) = (animation.node, &mut animation.timing);
            let new = active(timing);
            if old == new {
                timing.repetition = repetition.min(timing.repetition_at(to));
                continue;
            }
            events.extend(old.map(|_| Event { node, change: Change::End }));
            events.extend(new.map(|_| Event { node, change: Change::Begin }));
        }
        events
    }

    fn animation(&mut self, node: NodeId) -> Option<&mut Animation> {
        self.animations.iter_mut().find(|animation| animation.node == node)
    }

    /// Begins or ends an animation now, or some seconds later.
    pub fn trigger(&mut self, document: &Document, node: NodeId, ends: bool, offset: f64) -> Vec<Event> {
        self.sync(document);
        let mut events = Vec::new();
        self.settle(true, &mut events);
        let now = self.now.max(Time::ZERO);
        if let Some(animation) = self.animation(node) {
            animation.timing.trigger(ends, now, Time::from_seconds(offset));
        }
        self.settle(true, &mut events);
        events
    }

    /// What animations do when an event is at an element: `path` are those that
    /// listeners would be called at.
    pub fn hear(&mut self, document: &Document, kind: &str, path: &[NodeId]) -> Vec<Event> {
        self.sync(document);
        let now = self.now.max(Time::ZERO);
        let mut heard = false;
        for animation in &mut self.animations {
            let rules = &animation.timing.rules;
            let mut offsets = Vec::new();
            for (ends, list) in [(true, &rules.ends), (false, &rules.begins)] {
                for condition in list {
                    let Base::Event { id, kind: wanted } = &condition.base else { continue };
                    let is_wanted = wanted == kind || is_other_name(wanted, kind);
                    let base = || match id {
                        Some(id) => by_id(document, animation.node, id),
                        None => animation.target,
                    };
                    if is_wanted && base().is_some_and(|base| path.contains(&base)) {
                        offsets.push((ends, condition.offset));
                    }
                }
            }
            for (ends, offset) in offsets {
                animation.timing.trigger(ends, now, offset);
                heard = true;
            }
        }
        let mut events = Vec::new();
        if heard {
            self.settle(true, &mut events);
        }
        events
    }

    /// Whether any animation waits for events.
    pub fn listens(&self) -> bool {
        self.animations.iter().any(|animation| {
            let rules = &animation.timing.rules;
            rules
                .begins
                .iter()
                .chain(&rules.ends)
                .any(|condition| matches!(condition.base, Base::Event { .. }))
        })
    }

    /// When the current interval of an animation begins, or the next one.
    pub fn start_of(&mut self, document: &Document, node: NodeId) -> Option<f64> {
        self.sync(document);
        if self.now == Time::EARLIEST {
            self.connect();
        }
        self.animation(node)?.timing.current.map(|current| current.begin.seconds())
    }

    pub fn next(&self) -> Next {
        let mut next: Option<Time> = None;
        for Animation { timing, .. } in &self.animations {
            if timing.is_running(self.now) && timing.rules.simple.is_definite() {
                return Next::Always;
            }
            next = next.into_iter().chain(timing.next_change(self.now)).min();
        }
        next.map_or(Next::Never, |next| Next::After(next.minus(self.now).seconds()))
    }

    /// The same for what matters to others or to scripts, while nobody sees how the
    /// elements look.
    pub fn next_unseen(&self) -> Next {
        let next = self.animations.iter().filter_map(|one| one.timing.next_change(self.now)).min();
        next.map_or(Next::Never, |next| Next::After(next.minus(self.now).seconds()))
    }

    /// The elements with an `id` through which others can show what is animated, such
    /// as a `<use>` elsewhere. `None` if it can show without that, as it is the
    /// `<svg>` itself or in another one.
    pub fn named(&self, document: &Document) -> Option<Vec<NodeId>> {
        let has_name = |node: &NodeId| {
            document.element(*node).is_some_and(|element| element.attr("id").is_some_and(|id| !id.is_empty()))
        };
        let mut found = Vec::new();
        for target in self.animations.iter().filter_map(|animation| animation.target) {
            let mut around = document.ancestors(target);
            if target == self.root || !around.any(|node| node == self.root) {
                return None;
            }
            let inside = std::iter::once(target).chain(document.ancestors(target));
            found.extend(inside.take_while(|node| *node != self.root).filter(has_name));
        }
        found.extend(Some(self.root).filter(has_name));
        found.sort_unstable();
        found.dedup();
        Some(found)
    }

    /// Whether anything goes along a path that can be somewhere else.
    pub fn has_paths(&self, document: &Document) -> bool {
        let is_path = |node| document.element(node).is_some_and(|element| element.name == "mpath");
        self.animations.iter().any(|animation| document.children(animation.node).any(is_path))
    }

    /// Changes what the elements look like. Shapes that others move along
    /// come before those.
    pub fn show(&mut self, document: &std::cell::RefCell<Document>, around: &dyn Around) {
        let mut done: HashMap<NodeId, Animated> = HashMap::new();
        {
            let document = document.borrow();
            let mut values: HashMap<(NodeId, String), Option<Value>> = HashMap::new();
            for (animation, progress) in self.effects() {
                let Some(node) = animation.target else { continue };
                let (Some(own), Some(target)) = (document.element(animation.node), document.element(node))
                else {
                    continue;
                };
                let name = own.attr("attributeName").unwrap_or("").trim_ascii();
                let name = name.strip_prefix("xlink:").unwrap_or(name);
                if name.is_empty() || own.name == "animateMotion" {
                    continue;
                }
                let is_transform = takes_transform(&target.name, name);
                if own.name == "animateTransform" {
                    if is_transform {
                        let list = &mut done.entry(node).or_default().attributes;
                        let place = list.iter().position(|(known, _)| known == name);
                        let under = place.map(|place| list[place].1.as_str());
                        let under = under.unwrap_or_else(|| list_of(target.attr(name))).to_owned();
                        if let Some(text) = Values::new(own).transform(progress, &under) {
                            put(list, name, text);
                        }
                    }
                    continue;
                }
                if is_transform || matches!(name, "id" | "style") {
                    continue;
                }
                let under = values.get(&(node, name.to_owned())).cloned().flatten();
                let value = Values::new(own).value((node, target), name, progress, under, around);
                let Some(value) = value else { continue };
                let animated = done.entry(node).or_default();
                let is_property = is_property(&target.name, name);
                if name == "pathLength" {
                    put(&mut animated.properties, "path-length", value.text());
                }
                if is_property {
                    let text = value.text();
                    let text = if name == "d" { format!("path(\"{text}\")") } else { text };
                    put(&mut animated.properties, name, text);
                }
                if !is_property || is_both(&target.name, name) || name == "d" {
                    put(&mut animated.attributes, name, value.text());
                }
                values.insert((node, name.to_owned()), Some(value));
            }
        }
        done.retain(|_, animated| *animated != Animated::default());
        let has_motion = {
            let document = document.borrow();
            self.animations
                .iter()
                .any(|a| document.element(a.node).is_some_and(|e| e.name == "animateMotion"))
        };
        if has_motion {
            // They can follow shapes that are animated too.
            self.write(document, &done, true);
            let document = document.borrow();
            for (animation, progress) in self.effects() {
                let Some(node) = animation.target else { continue };
                let Some(own) = document.element(animation.node).filter(|own| own.name == "animateMotion")
                else {
                    continue;
                };
                let animated = done.entry(node).or_default();
                let under = animated.motion.unwrap_or(NO_MOTION);
                let motion = Values::new(own).motion(&document, animation.node, progress, under, around);
                animated.motion = motion.or(animated.motion);
            }
        }
        done.retain(|_, animated| *animated != Animated::default());
        self.write(document, &done, false);
        self.touched = done.into_keys().collect();
    }

    /// The animations that have an effect, from the weakest one.
    fn effects(&self) -> Vec<(&Animation, timing::Progress)> {
        let all = self.animations.iter().filter_map(|a| Some((a, a.timing.progress(self.now)?)));
        let mut all: Vec<_> = all.collect();
        all.sort_by_key(|(_, progress)| progress.begin);
        all
    }

    /// `keeps_motion` is for before it is known.
    fn write(
        &self,
        document: &std::cell::RefCell<Document>,
        done: &HashMap<NodeId, Animated>,
        keeps_motion: bool,
    ) {
        let mut document = document.borrow_mut();
        for node in self.touched.iter().chain(done.keys()) {
            let mut new = done.get(node).cloned();
            let old = document.element(*node).and_then(|element| element.animated());
            if let Some(motion) = old.and_then(|old| old.motion).filter(|_| keeps_motion) {
                new.get_or_insert_default().motion = Some(motion);
            }
            if old != new.as_ref() {
                document.set_animated(*node, new);
            }
        }
    }
}

fn put(list: &mut Vec<(String, String)>, name: &str, value: String) {
    match list.iter_mut().find(|(known, _)| known == name) {
        Some(known) => known.1 = value,
        None => list.push((name.to_owned(), value)),
    }
}

/// Events of animations had other names in `begin` and `end`.
fn is_other_name(wanted: &str, kind: &str) -> bool {
    kind.strip_suffix("Event")
        .is_some_and(|short| short == wanted && matches!(short, "begin" | "end" | "repeat"))
        || matches!(
            (wanted, kind),
            ("focusin", "DOMFocusIn") | ("focusout", "DOMFocusOut") | ("activate", "DOMActivate")
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_dom::{Attribute, NodeData};
    use spook_text::OutlineCommand;
    use std::cell::RefCell;

    /// An environment where every property is `10`.
    struct Tens;

    impl Around for Tens {
        fn unit(&self, _: NodeId, _: &str, _: crate::Side) -> f32 {
            1.0
        }

        fn computed(&self, _: NodeId, _: &str, value: Option<&str>) -> Option<String> {
            Some(value.unwrap_or("10").to_owned())
        }

        fn outline(&self, _: NodeId) -> Vec<OutlineCommand> {
            Vec::new()
        }
    }

    struct Page {
        document: RefCell<Document>,
        rect: NodeId,
        line: Timeline,
    }

    impl Page {
        /// A rectangle with animations, each with attributes like `a=1|b=2`.
        fn new(animations: &[(&str, &str)]) -> Self {
            let mut document = Document::new();
            let root = document.root();
            let mut add = |parent: NodeId, name: &str, attributes: &str| {
                let read = |part: &str| {
                    let (name, value) = part.split_once('=').unwrap();
                    Attribute::new(name, value)
                };
                let attributes = attributes.split('|').filter(|part| !part.is_empty()).map(read).collect();
                let element = Element { namespace: Namespace::Svg, ..Element::new(name, attributes) };
                let node = document.create(NodeData::Element(element));
                document.append(parent, node);
                node
            };
            let svg = add(root, "svg", "");
            let rect = add(svg, "rect", "width=100");
            for (name, attributes) in animations {
                add(rect, name, attributes);
            }
            Self { document: document.into(), rect, line: Timeline::new(svg) }
        }

        fn at(&mut self, seconds: f64, name: &str) -> Option<String> {
            self.line.advance(&self.document.borrow(), seconds, false);
            self.line.show(&self.document, &Tens);
            let document = self.document.borrow();
            document.element(self.rect)?.shown_attr(name).map(str::to_owned)
        }
    }

    #[test]
    fn attributes_are_animated_for_a_while() {
        let mut page = Page::new(&[("animate", "attributeName=width|to=200|begin=1s|dur=2s")]);
        assert_eq!(page.at(0.5, "width").unwrap(), "100");
        assert_eq!(page.at(2.0, "width").unwrap(), "150");
        assert_eq!(page.at(3.0, "width").unwrap(), "100");
        assert_eq!(page.document.borrow().element(page.rect).unwrap().attr("width"), Some("100"));
    }

    #[test]
    fn animations_stack() {
        let mut page = Page::new(&[
            ("animate", "attributeName=width|from=0|to=10|dur=1s|repeatCount=3|accumulate=sum|fill=freeze"),
            ("animate", "attributeName=width|by=100|dur=4s"),
        ]);
        assert_eq!(page.at(1.5, "width").unwrap(), "52.5");
        assert_eq!(page.at(5.0, "width").unwrap(), "30");
    }

    #[test]
    fn transforms_and_syncbases() {
        let mut page = Page::new(&[
            ("animateTransform", "id=a|attributeName=transform|type=scale|from=1|to=3|dur=2s"),
            ("animateTransform", "attributeName=transform|type=rotate|from=0|to=90|dur=2s|begin=a.end+1s"),
        ]);
        assert_eq!(page.at(1.0, "transform").unwrap(), "scale(2 2)");
        assert_eq!(page.at(2.5, "transform"), None);
        assert_eq!(page.at(4.0, "transform").unwrap(), "rotate(45 0 0)");
        // Back, and there again.
        page.line.seek(&page.document.borrow(), 0.5);
        assert_eq!(page.at(0.5, "transform").unwrap(), "scale(1.5 1.5)");
        assert_eq!(page.at(4.0, "transform").unwrap(), "rotate(45 0 0)");
    }

    #[test]
    fn things_move_along_paths() {
        let mut page = Page::new(&[("animateMotion", "path=M0 0H10V10|dur=2s|rotate=auto")]);
        page.at(1.5, "width");
        let motion = page.document.borrow().element(page.rect).unwrap().animated().unwrap().motion.unwrap();
        assert!((motion[4] - 10.0).abs() < 1e-3 && (motion[5] - 5.0).abs() < 1e-3, "{motion:?}");
        assert!((motion[1] - 1.0).abs() < 1e-3, "{motion:?}");
    }
}
