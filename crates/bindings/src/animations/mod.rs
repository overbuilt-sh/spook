//! Animations as scripts see them:
//! <https://drafts.csswg.org/web-animations/#programming-interface>

pub mod effect;
mod keyframes;
pub mod player;
mod timing;
pub mod transition;

use crate::dom::events;
use crate::webidl::Member::{self, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use player::Player;
use spook_animation::{Animations, Event, EventKind, Handle, Source, Target};
use spook_css::PseudoElement;
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What scripts of a window have to do with animations.
#[derive(Default)]
pub struct Objects {
    /// The objects of animations that still do something, by where those are.
    known: RefCell<HashMap<usize, (Handle, Value)>>,
    /// Events about animations that wait for the next frame.
    waiting: RefCell<Vec<Told>>,
}

/// An event that goes to an animation itself.
struct Told {
    animation: Value,
    kind: &'static str,
    /// When it happened. Those without a time come first.
    at: Option<f64>,
    current: Option<f64>,
    order: (u8, usize, u64),
}

impl Objects {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.known.borrow().values().for_each(|(_, object)| tracer.value(*object));
        self.waiting.borrow().iter().for_each(|told| tracer.value(told.animation));
    }

    fn find(&self, handle: &Handle) -> Option<Value> {
        self.known.borrow().get(&(Rc::as_ptr(handle) as usize)).map(|(_, object)| *object)
    }

    fn keep(&self, handle: &Handle, object: Value) {
        self.known.borrow_mut().insert(Rc::as_ptr(handle) as usize, (handle.clone(), object));
    }
}

/// Whether an event is one that styles bring about.
pub fn is_about_styles(kind: &str) -> bool {
    let kind = kind.strip_prefix("webkit").unwrap_or(kind);
    ["animation", "transition", "Animation", "Transition"].iter().any(|start| kind.starts_with(start))
}

/// The window whose document has the element that an animation is for, or else
/// this one.
fn home(cx: &Cx, target: Option<Target>) -> Rc<Window> {
    target.and_then(|(node, _)| cx.world.window_for(node)).unwrap_or_else(|| cx.window())
}

/// Does something with the animations of a window. Those without a view have none.
fn with<T>(cx: &mut Cx, window: &Window, run: impl FnOnce(&mut Animations) -> T) -> JsResult<T> {
    match window.view.animations() {
        Some(animations) => Ok(run(&mut animations.borrow_mut())),
        None => cx.throw("InvalidStateError", "Nothing can be animated here"),
    }
}

/// The object of an animation, which is the same for as long as anyone could tell.
fn object_of(cx: &mut Cx, handle: &Handle) -> JsResult {
    let window = home(cx, handle.borrow().target);
    if let Some(object) = window.animations.find(handle) {
        return Ok(object);
    }
    let interface = match handle.borrow().source {
        Source::Script => "Animation",
        Source::Style(_) => "CSSAnimation",
        Source::Transition(_) => "CSSTransition",
    };
    let object = {
        // What was before does not matter to anyone.
        handle.borrow_mut().take_news();
        cx.in_realm(window.realm, |cx| cx.create(interface, Player::new(handle.clone())))?
    };
    window.animations.keep(handle, object);
    Ok(object)
}

/// Goes on to another frame:
/// <https://drafts.csswg.org/web-animations/#update-animations-and-send-events>
pub fn run_frame(cx: &mut Cx, now: f64) {
    let window = cx.window();
    let mut happened = window.view.animate(now);
    let Some(animations) = window.view.animations() else { return };
    let news = animations.borrow_mut().take_news();
    for (handle, news) in news {
        if let Some(object) = window.animations.find(&handle) {
            player::tell(cx, object, news);
        }
    }
    cx.checkpoint_if_done();
    // Promises may have led to more.
    happened.extend(animations.borrow_mut().take_last_events());
    send(cx, &window, happened);
    transition::finish_frame(cx, &window);
    if !window.animations.known.borrow().is_empty() {
        window.animations.known.borrow_mut().retain(|_, (handle, _)| {
            let animation = handle.borrow();
            animation.is_alive(now) || animation.has_news()
        });
    }
}

/// Whether events wait for a frame.
pub fn wants_frame(window: &Window) -> bool {
    !window.animations.waiting.borrow().is_empty()
}

enum Sent {
    Styled(Event),
    Told(Told),
}

impl Sent {
    fn place(&self) -> (Option<f64>, (u8, usize, u64)) {
        match self {
            Self::Styled(event) => (event.at, event.animation.borrow().order()),
            Self::Told(told) => (told.at, told.order),
        }
    }
}

/// Sends events in the order in which things happened.
fn send(cx: &mut Cx, window: &Window, happened: Vec<Event>) {
    let told = window.animations.waiting.take();
    let is_heard = cx.world.hears_styles.get();
    if told.is_empty() && !is_heard {
        return;
    }
    cx.hold(&told.iter().map(|told| told.animation).collect::<Vec<_>>());
    let styled = happened.into_iter().filter(|_| is_heard).map(Sent::Styled);
    let mut all: Vec<Sent> = styled.chain(told.into_iter().map(Sent::Told)).collect();
    all.sort_by(|a, b| {
        let ((a, first), (b, second)) = (a.place(), b.place());
        // Extreme times may be no number.
        let by_time = match (a, b) {
            (Some(a), Some(b)) if a != b => a.total_cmp(&b),
            _ => a.is_some().cmp(&b.is_some()),
        };
        by_time.then(first.cmp(&second))
    });
    for sent in all {
        match sent {
            Sent::Styled(event) => send_styled(cx, &event),
            Sent::Told(told) => {
                let time = |time: Option<f64>| time.map_or(Value::Null, Value::from);
                let fields = [("currentTime", time(told.current)), ("timelineTime", time(told.at))];
                let event = events::create(cx, "AnimationPlaybackEvent", told.kind, [false; 3], &fields);
                events::dispatch(cx, told.animation, event);
            }
        }
    }
}

/// Tells an element about an animation that its style gave it.
fn send_styled(cx: &mut Cx, event: &Event) {
    let (target, source) = {
        let animation = event.animation.borrow();
        (animation.owner, animation.source.clone())
    };
    let Some((node, part)) = target else { return };
    let (Ok(target), Ok(object)) = (cx.wrap(node), object_of(cx, &event.animation)) else { return };
    let (interface, field, name, kinds) = match &source {
        Source::Script => return,
        Source::Style(name) => {
            let kinds = ["", "animationstart", "animationiteration", "animationend", "animationcancel"];
            ("AnimationEvent", "animationName", name.to_string(), kinds)
        }
        Source::Transition(_) => {
            let name = event.animation.borrow().transitioned().unwrap_or_default();
            let kinds = ["transitionrun", "transitionstart", "", "transitionend", "transitioncancel"];
            ("TransitionEvent", "propertyName", name, kinds)
        }
    };
    let kind = match event.kind {
        EventKind::Run => kinds[0],
        EventKind::Start => kinds[1],
        EventKind::Iteration => kinds[2],
        EventKind::End => kinds[3],
        EventKind::Cancel => kinds[4],
    };
    let name = cx.vm.new_string(&name);
    let part = part.map(|part| part_name(cx, part)).unwrap_or_default();
    let part = cx.vm.new_string(&part);
    let fields = [
        (field, name),
        ("elapsedTime", (event.elapsed / 1000.0).into()),
        ("pseudoElement", part),
        ("animation", object),
    ];
    cx.hold(&[target, object, name, part]);
    let event = events::create(cx, interface, kind, [true, false, false], &fields);
    events::dispatch(cx, target, event);
}

const PARTS: [(&str, PseudoElement); 8] = [
    ("::view-transition", PseudoElement::ViewTransition),
    ("::before", PseudoElement::Before),
    ("::after", PseudoElement::After),
    ("::marker", PseudoElement::Marker),
    ("::scroll-marker", PseudoElement::ScrollMarker),
    ("::scroll-marker-group", PseudoElement::ScrollMarkerGroup),
    ("::backdrop", PseudoElement::Backdrop),
    ("::first-letter", PseudoElement::FirstLetter),
];

// Effects can outlive a transition and move between elements. Keep the
// indices stable within their JS world, with zero reserved for the viewport.
#[derive(Default)]
pub(crate) struct ViewNames {
    indices: HashMap<Rc<str>, u16>,
    names: Vec<Rc<str>>,
    bytes: usize,
}

impl ViewNames {
    fn lookup(&self, name: &str) -> Option<u16> {
        if name == "root" {
            return Some(0);
        }
        self.indices.get(name).copied()
    }

    fn index(&mut self, name: String) -> Option<u16> {
        if let Some(index) = self.lookup(&name) {
            return Some(index);
        }
        let index = u16::try_from(self.names.len() + 1).ok()?;
        // Bound retained script input independently of the number of targets.
        if name.len() > (1 << 20) - self.bytes {
            return None;
        }
        self.bytes += name.len();
        let name: Rc<str> = name.into();
        self.names.push(name.clone());
        self.indices.insert(name, index);
        Some(index)
    }
}

fn part_name(cx: &Cx, part: PseudoElement) -> String {
    let (kind, index) = match part {
        PseudoElement::ViewGroup(i) => ("group", i),
        PseudoElement::ViewPair(i) => ("image-pair", i),
        PseudoElement::ViewOld(i) => ("old", i),
        PseudoElement::ViewNew(i) => ("new", i),
        _ => return PARTS.iter().find(|(_, known)| *known == part).map_or("", |(name, _)| *name).into(),
    };
    let names = cx.world.view_names.borrow();
    let name = if index == 0 {
        "root"
    } else if let Some(name) = names.names.get(usize::from(index - 1)) {
        name.as_ref()
    } else {
        return String::new();
    };
    format!("::view-transition-{kind}({})", crate::cssom::css::escaped(name))
}

enum Part {
    Known(Option<PseudoElement>),
    Named(fn(u16) -> PseudoElement, String),
}

fn parse_part(cx: &mut Cx, name: Option<Value>) -> JsResult<Part> {
    let Some(name) = name.filter(|name| !name.is_nullish()) else { return Ok(Part::Known(None)) };
    let name = cx.text(name)?;
    if let Some((kind, argument)) = spook_css::named_view_pseudo(&name) {
        let make: fn(u16) -> PseudoElement = match kind.as_str() {
            "view-transition-group" => PseudoElement::ViewGroup,
            "view-transition-image-pair" => PseudoElement::ViewPair,
            "view-transition-old" => PseudoElement::ViewOld,
            "view-transition-new" => PseudoElement::ViewNew,
            _ => return cx.throw("SyntaxError", "Unsupported view transition pseudo-element"),
        };
        return Ok(Part::Named(make, argument));
    }
    let name = name.to_ascii_lowercase();
    let is_old = matches!(name.as_str(), ":before" | ":after" | ":first-letter");
    let name = if is_old { format!(":{name}") } else { name };
    match PARTS.iter().find(|(known, _)| *known == name) {
        Some((_, part)) => Ok(Part::Known(Some(*part))),
        None => cx.throw("SyntaxError", "There is no such pseudo-element to animate"),
    }
}

/// Only effects allocate indices. Queries for absent targets retain no names.
fn part(cx: &mut Cx, name: Option<Value>) -> JsResult<Option<PseudoElement>> {
    match parse_part(cx, name)? {
        Part::Known(part) => Ok(part),
        Part::Named(make, argument) => {
            let index = cx.world.view_names.borrow_mut().index(argument);
            let Some(index) = index else {
                return cx.throw("QuotaExceededError", "Too many view transition names");
            };
            Ok(Some(make(index)))
        }
    }
}

// Timelines.

/// A timeline that starts at some time of the document.
struct Line {
    origin: f64,
}

impl State for Line {}

/// `document.timeline`
pub fn timeline(cx: &mut Cx) -> JsResult {
    cx.cached("timeline", |cx| cx.create("DocumentTimeline", Line { origin: 0.0 }))
}

/// The timeline of this window's document.
fn own_timeline(cx: &mut Cx) -> JsResult {
    let document = cx.window().document.get();
    let document = cx.wrap(document)?;
    let this = std::mem::replace(&mut cx.this, document);
    let line = timeline(cx);
    cx.this = this;
    line
}

pub const TIMELINE: Interface = interface("AnimationTimeline").members(&[
    Get("currentTime", |cx| {
        let origin = cx.state::<Line>()?.origin;
        let window = cx.window();
        with(cx, &window, |animations| (animations.now() - origin).into())
    }),
    Get("duration", |_| Ok(Value::Null)),
]);

pub const DOCUMENT_TIMELINE: Interface =
    interface("DocumentTimeline").extends("AnimationTimeline").constructor(0, |cx| {
        let options = cx.dict(0)?;
        let origin = match cx.member(options, "originTime")? {
            Some(origin) => cx.finite(origin)?,
            None => 0.0,
        };
        cx.construct(Line { origin })
    });

// Elements, and trees of them.

/// <https://drafts.csswg.org/web-animations/#the-animatable-interface-mixin>
pub const ANIMATABLE: &[Member] = &[
    Method("animate", 1, player::animate),
    Method("getAnimations", 0, |cx| {
        let (node, options) = (cx.this_node()?, cx.dict(0)?);
        let name = cx.member(options, "pseudoElement")?;
        let only = parse_part(cx, name)?;
        let has_all = cx.member_bool(options, "subtree")?;
        let only = match only {
            Part::Known(part) => part,
            Part::Named(make, name) => {
                let Some(index) = cx.world.view_names.borrow().lookup(&name) else {
                    return Ok(cx.vm.new_array(Vec::new()).into());
                };
                Some(make(index))
            }
        };
        list(cx, node, |cx, (target, part)| {
            if target == node {
                return has_all && only.is_none() || part == only;
            }
            has_all && only.is_none() && is_within(cx, target, node)
        })
    }),
];

/// `getAnimations` of a document or shadow root.
pub fn all_in_tree(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    list(cx, root, |cx, (target, _)| cx.world.document.borrow().root_of(target) == root)
}

fn is_within(cx: &Cx, node: NodeId, top: NodeId) -> bool {
    let document = cx.world.document.borrow();
    std::iter::successors(Some(node), |node| document.parent(*node)).any(|node| node == top)
}

/// Those that do something or will, the weakest first.
fn list(cx: &mut Cx, node: NodeId, is_wanted: impl Fn(&Cx, Target) -> bool) -> JsResult {
    let view = cx.view_of(node);
    view.settle_styles();
    let Some(animations) = view.animations() else { return Ok(cx.vm.new_array(Vec::new()).into()) };
    let (all, now) = {
        let animations = animations.borrow();
        (animations.all().cloned().collect::<Vec<_>>(), animations.now())
    };
    let mut found: Vec<(Target, Handle)> = Vec::new();
    for handle in all {
        let animation = handle.borrow();
        if let Some(target) = animation.target
            && animation.is_relevant(now)
            && !animation.is_removed()
            && is_wanted(cx, target)
        {
            drop(animation);
            let owner = handle.borrow().owner.unwrap_or(target);
            found.push((owner, handle));
        }
    }
    let place = |part: Option<PseudoElement>| match part {
        None => 0,
        Some(PseudoElement::Marker) => 1,
        Some(PseudoElement::Before) => 2,
        Some(PseudoElement::After) => 4,
        Some(_) => 3,
    };
    {
        let document = cx.world.document.borrow();
        let keys = |(target, handle): &(Target, Handle)| {
            let order = handle.borrow().order();
            // Those of scripts do not care whose they are.
            let tree = (order.0 < 2).then(|| (path(&document, target.0), place(target.1)));
            (order.0, tree, order.1, order.2)
        };
        found.sort_by_cached_key(keys);
    }
    let mut objects = Vec::with_capacity(found.len());
    for (_, handle) in found {
        let object = object_of(cx, &handle)?;
        cx.hold(&[object]);
        objects.push(object);
    }
    Ok(cx.vm.new_array(objects).into())
}

/// The way from the root to a node, which sorts nodes like the tree does.
fn path(document: &spook_dom::Document, node: NodeId) -> Vec<usize> {
    let mut path = Vec::new();
    let mut node = node;
    while let Some(parent) = document.parent(node) {
        path.push(document.children(parent).position(|child| child == node).unwrap_or(0));
        node = parent;
    }
    path.reverse();
    path
}
