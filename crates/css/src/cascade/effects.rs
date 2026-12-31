//! What animations and transitions make of a style:
//! <https://drafts.csswg.org/web-animations/#combining-effects>

use super::ComputedStyle;
use crate::hash::FastMap;
use crate::selectors::PseudoElement;
use crate::values::easing::Easing;
use crate::values::mix::How;
use crate::values::motion::Composite;
use crate::values::timeline::RangePoint;
use crate::values::{Declaration, Longhand, Value};
use std::rc::Rc;

/// The style at some point of an animation.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// From 0 to 1, in order. This is infinite as long as `range` says it, and
    /// can be anywhere once that is resolved.
    pub offset: f64,
    /// Where it is in a part of the timeline. No [`Effect`] has any of these.
    pub range: Option<RangePoint>,
    /// How to get to the next one, if this says so.
    pub easing: Option<Easing>,
    pub composite: Option<Composite>,
    pub declarations: Rc<[Declaration]>,
}

/// Something that changes a style over time, at some moment.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Keyframes {
        frames: Rc<[Keyframe]>,
        /// For those that say nothing about it.
        easing: Easing,
        composite: Composite,
        /// How much of an iteration is over.
        at: f64,
        /// How many iterations are added up under this one.
        iterations: u32,
        is_before: bool,
    },
    Transition {
        property: Longhand,
        from: Rc<ComputedStyle>,
        to: Rc<ComputedStyle>,
        at: f64,
    },
}

impl Effect {
    /// Which keyframe each property has its value from, if none of them can be
    /// on the way between two. Nothing changes while this stays the same.
    pub fn stands(&self, registered: &dyn Fn(&str) -> bool) -> Option<Vec<usize>> {
        let Self::Keyframes { frames, easing, at, is_before, .. } = self else { return None };
        let mut places: Vec<(&Rc<str>, Vec<Place>)> = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            for declaration in &*frame.declarations {
                let Value::Custom(name, _) = &declaration.value else { return None };
                if registered(name) {
                    return None;
                }
                let place = (frame.offset, index);
                match places.iter_mut().find(|(known, _)| *known == name) {
                    Some((_, places)) => places.push(place),
                    None => places.push((name, vec![place])),
                }
            }
        }
        let stand = |(_, mut places): (_, Vec<Place>)| {
            fill(&mut places);
            let (ends, at) = way(&places, frames, easing, *at, *is_before);
            ends[usize::from(at as f32 >= 0.5)].1
        };
        Some(places.into_iter().map(stand).collect())
    }
}

/// The effects on an element and its pseudo-elements, the strongest last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effects {
    pub own: Vec<Effect>,
    pub parts: Vec<(PseudoElement, Vec<Effect>)>,
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.parts.is_empty()
    }

    pub(super) fn of(&self, part: PseudoElement) -> &[Effect] {
        self.parts.iter().find(|(other, _)| *other == part).map_or(&[], |(_, effects)| effects)
    }
}

/// One end of the way that a value is on.
enum End {
    /// What is there without this effect.
    Under,
    Frame(Rc<ComputedStyle>, Composite),
}

/// The property that a layer is about, which for custom ones is a name.
type Property = (Longhand, Option<Rc<str>>);

/// One end of the way that a custom property is on.
#[derive(Clone)]
pub(crate) enum Side {
    /// What is there without this effect.
    Under,
    /// What it is in a style.
    Known(Rc<ComputedStyle>),
    /// What a keyframe says, which can refer to other custom properties that
    /// are on their way.
    Declared(Rc<Value>, Composite),
}

/// What an effect does to a custom property.
pub(crate) struct Move {
    pub name: Rc<str>,
    pub ends: [Side; 2],
    pub at: f32,
    /// The value at the end of an iteration, and how often to add it.
    pub before: Option<(Side, u32)>,
}

struct Layer {
    property: Longhand,
    ends: [End; 2],
    at: f32,
    /// The style at the end of an iteration, and how often to add it.
    before: Option<(Rc<ComputedStyle>, u32)>,
}

/// All that effects set, which goes into a style while that is worked out.
#[derive(Default)]
pub(crate) struct Overlay {
    layers: Vec<Layer>,
    moves: Vec<Move>,
}

fn property(declaration: &Declaration) -> Property {
    match &declaration.value {
        Value::Custom(name, _) => (Longhand::Custom, Some(name.clone())),
        _ => (declaration.property, None),
    }
}

/// How far it is between two keyframes for a property.
fn between(places: &[(f64, usize)], at: f64) -> (usize, usize) {
    let last = places.len() - 1;
    // Beyond several at the same end, only the outermost counts:
    // <https://drafts.csswg.org/web-animations/#the-effect-value-of-a-keyframe-animation-effect>
    if at < 0.0 && last > 0 && places[1].0 == 0.0 {
        return (0, 0);
    }
    if at >= 1.0 && last > 0 && places[last - 1].0 == 1.0 {
        return (last, last);
    }
    let from = places.iter().rposition(|(offset, _)| *offset <= at && *offset < 1.0).unwrap_or(0);
    (from, (from + 1).min(last))
}

/// The offset of a keyframe, and its number.
type Place = (f64, usize);

/// Stands for a keyframe that is not there.
const MISSING: usize = usize::MAX;

/// Adds the start and the end where no keyframe says anything.
fn fill(places: &mut Vec<Place>) {
    if places[0].0 > 0.0 {
        places.insert(0, (0.0, MISSING));
    }
    if places.last().is_some_and(|(offset, _)| *offset < 1.0) {
        places.push((1.0, MISSING));
    }
}

/// The two keyframes that a property is between, and how much of the way is
/// over.
fn way(
    places: &[Place],
    frames: &[Keyframe],
    usual: &Easing,
    progress: f64,
    is_before: bool,
) -> ([Place; 2], f64) {
    let (from, to) = between(places, progress);
    let (start, end) = (places[from].0, places[to].0);
    let at = if start == end {
        // Two at the same place, of which one is over.
        f64::from(u8::from(progress >= end))
    } else {
        let own = frames.get(places[from].1).and_then(|frame| frame.easing.as_ref());
        own.unwrap_or(usual).ease((progress - start) / (end - start), is_before)
    };
    ([places[from], places[to]], at)
}

impl Overlay {
    /// `compute` works out the style with some more declarations at the end.
    pub fn new(
        effects: &[Effect],
        base: &ComputedStyle,
        declarations: &[&Declaration],
        compute: &dyn Fn(&[Declaration]) -> ComputedStyle,
    ) -> Self {
        let (mut layers, mut moves) = (Vec::new(), Vec::new());
        let place = |declaration: &Declaration| match declaration.logical {
            true => Declaration { logical: false, ..declaration.placed(base.writing, base.rtl) },
            false => declaration.clone(),
        };
        let important: Vec<Property> =
            declarations.iter().filter(|d| d.important).map(|d| property(&place(d))).collect();
        for effect in effects {
            let (frames, usual, composite, progress, iterations, is_before) = match effect {
                Effect::Transition { property: Longhand::Named(id), from, to, at } => {
                    moves.extend(id.name().map(|name| Move {
                        name,
                        ends: [from, to].map(|style| Side::Known(style.clone())),
                        at: *at as f32,
                        before: None,
                    }));
                    continue;
                }
                Effect::Transition { property, from, to, at } => {
                    let end = |style: &Rc<ComputedStyle>| End::Frame(style.clone(), Composite::Replace);
                    layers.push(Layer {
                        property: *property,
                        ends: [end(from), end(to)],
                        at: *at as f32,
                        before: None,
                    });
                    continue;
                }
                Effect::Keyframes { frames, easing, composite, at, iterations, is_before } => {
                    (frames, easing, *composite, *at, *iterations, *is_before)
                }
            };
            // Where each property is set.
            let mut order: Vec<Property> = Vec::new();
            let mut places: FastMap<Property, Vec<(f64, usize)>> = FastMap::default();
            for (index, frame) in frames.iter().enumerate() {
                for declaration in &*frame.declarations {
                    let property = property(&place(declaration));
                    if declaration.property.is_fixed() && property.1.is_none()
                        || important.contains(&property)
                    {
                        continue;
                    }
                    let known = places.entry(property.clone()).or_insert_with(|| {
                        order.push(property);
                        Vec::new()
                    });
                    if known.last().is_none_or(|(_, last)| *last != index) {
                        known.push((frame.offset, index));
                    }
                }
            }
            let mut styles: Vec<Option<Rc<ComputedStyle>>> = vec![None; frames.len()];
            let mut style = |index: usize| {
                styles[index].get_or_insert_with(|| compute(&frames[index].declarations).into()).clone()
            };
            for property in order {
                let Some(mut places) = places.remove(&property) else { continue };
                fill(&mut places);
                let (ends, at) = way(&places, frames, usual, progress, is_before);
                let last = places.last().copied().filter(|(_, index)| *index != MISSING);
                let last = last.filter(|_| iterations > 0);
                if let Some(name) = property.1 {
                    let find = |(_, index): Place| {
                        let Some(frame) = frames.get(index) else { return Side::Under };
                        let mut own = frame.declarations.iter().rev();
                        let value = own.find_map(|declaration| match &declaration.value {
                            Value::Custom(other, value) if *other == name => Some(value.clone()),
                            _ => None,
                        });
                        let composite = frame.composite.unwrap_or(composite);
                        value.map_or(Side::Under, |value| Side::Declared(value, composite))
                    };
                    let before = last.map(|place| (find(place), iterations));
                    moves.push(Move { ends: ends.map(find), name, at: at as f32, before });
                    continue;
                }
                let mut find = |(_, index): (f64, usize)| match frames.get(index) {
                    Some(frame) => End::Frame(style(index), frame.composite.unwrap_or(composite)),
                    None => End::Under,
                };
                let ends = ends.map(&mut find);
                let before = last.map(|(_, index)| (style(index), iterations));
                layers.push(Layer { property: property.0, ends, at: at as f32, before });
            }
        }
        Self { layers, moves }
    }

    /// What to do to custom properties, which others may refer to.
    pub fn moves(&self) -> &[Move] {
        &self.moves
    }

    /// Boxes are as if `will-change` had said what changes, so that nothing
    /// else about them is different on the way:
    /// <https://drafts.csswg.org/web-animations/#side-effects-section>
    pub fn announce(&self, style: &mut ComputedStyle) {
        for Layer { property, .. } in &self.layers {
            let will = &mut style.will_change;
            match property {
                Longhand::Opacity => (will.stacks, will.isolates) = (true, true),
                Longhand::Filter => (will.stacks, will.is_filtered, will.isolates) = (true, true, true),
                Longhand::Transform
                | Longhand::Translate
                | Longhand::Rotate
                | Longhand::Scale
                | Longhand::OffsetPath => {
                    (will.stacks, will.contains) = (true, true);
                    style.transform.get_or_insert_default();
                }
                _ => {}
            }
        }
    }

    /// Whether a value on its way is made of one of the parent's that others do
    /// not get, so that it changes along with that.
    pub fn copies_parent(&self) -> bool {
        self.layers.iter().any(|Layer { ends, before, .. }| {
            let copies = |end: &End| matches!(end, End::Frame(frame, _) if frame.copies_parent);
            ends.iter().any(copies) || before.as_ref().is_some_and(|(last, _)| last.copies_parent)
        })
    }

    /// Sets some of the properties.
    pub fn apply(&self, style: &mut ComputedStyle, is_wanted: impl Fn(Longhand) -> bool) {
        for Layer { property, ends, at, before } in &self.layers {
            if !is_wanted(*property) {
                continue;
            }
            let adds = |end: &End| !matches!(end, End::Frame(_, Composite::Replace));
            let under = ends.iter().any(adds).then(|| style.clone());
            let zoom = style.scale;
            // A frame can be for another zoom.
            let fitted = |frame: &Rc<ComputedStyle>| match frame.scale == zoom {
                true => frame.clone(),
                false => Rc::new(frame.zoomed(zoom / frame.scale)),
            };
            let value = |end: &End| {
                let (mut value, how) = match (end, &under) {
                    (End::Frame(frame, Composite::Replace), _) => (fitted(frame), None),
                    (End::Frame(frame, Composite::Add), _) => (fitted(frame), Some(How::Add)),
                    (End::Frame(frame, Composite::Accumulate), _) => (fitted(frame), Some(How::Accumulate)),
                    (End::Under, Some(under)) => return Rc::new(under.clone()),
                    (End::Under, None) => return Rc::default(),
                };
                if let Some((last, count)) = before {
                    let last = &fitted(last);
                    // Beyond some number nothing sensible is left.
                    for _ in 0..(*count).min(1000) {
                        let mut sum = (*value).clone();
                        sum.mix(*property, last, &value, How::Accumulate);
                        value = sum.into();
                    }
                }
                if let (Some(how), Some(under)) = (how, &under) {
                    let mut sum = under.clone();
                    sum.mix(*property, under, &value, how);
                    value = sum.into();
                }
                value
            };
            let [from, to] = [value(&ends[0]), value(&ends[1])];
            style.mix(*property, &from, &to, How::Between(*at));
            style.note_anchors(*property);
            style.settle(*property);
        }
    }
}
