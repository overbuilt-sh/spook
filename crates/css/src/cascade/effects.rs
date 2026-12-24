//! What animations and transitions make of a style:
//! <https://drafts.csswg.org/web-animations/#combining-effects>

use super::ComputedStyle;
use super::custom::{CustomProperties, Fixed};
use crate::hash::FastMap;
use crate::selectors::PseudoElement;
use crate::values::easing::Easing;
use crate::values::mix::How;
use crate::values::motion::Composite;
use crate::values::{Declaration, Longhand};
use std::rc::Rc;

/// The style at some point of an animation.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// From 0 to 1. They are in order.
    pub offset: f64,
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

struct Layer {
    property: Longhand,
    ends: [End; 2],
    at: f32,
    /// The style at the end of an iteration, and how often to add it.
    before: Option<(Rc<ComputedStyle>, u32)>,
}

/// All that effects set, which goes into a style while that is worked out.
#[derive(Default)]
pub(crate) struct Overlay(Vec<Layer>);

/// How far it is between two keyframes for a property.
fn between(places: &[(f64, usize)], at: f64) -> (usize, usize) {
    let last = places.len() - 1;
    if at < 0.0 && places[0].0 == 0.0 {
        // The first two that are not at the same place.
        let next = places.iter().position(|(offset, _)| *offset > 0.0).unwrap_or(last);
        return (0, next.max(1).min(last));
    }
    let from = places.iter().rposition(|(offset, _)| *offset <= at && *offset < 1.0).unwrap_or(0);
    (from, (from + 1).min(last))
}

impl Overlay {
    /// `compute` works out the style with some more declarations at the end.
    pub fn new(
        effects: &[Effect],
        base: &ComputedStyle,
        declarations: &[&Declaration],
        compute: &dyn Fn(&[Declaration]) -> ComputedStyle,
    ) -> Self {
        let mut layers = Vec::new();
        let place = |declaration: &Declaration| match declaration.logical {
            true => declaration.placed(base.writing, base.rtl),
            false => declaration.clone(),
        };
        let important: Vec<Longhand> =
            declarations.iter().filter(|d| d.important).map(|d| place(d).property).collect();
        for effect in effects {
            let (frames, usual, composite, progress, iterations, is_before) = match effect {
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
            let mut order: Vec<Longhand> = Vec::new();
            let mut places: FastMap<Longhand, Vec<(f64, usize)>> = FastMap::default();
            for (index, frame) in frames.iter().enumerate() {
                for declaration in &*frame.declarations {
                    let property = place(declaration).property;
                    if property.is_fixed() || important.contains(&property) {
                        continue;
                    }
                    let known = places.entry(property).or_insert_with(|| {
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
            const MISSING: usize = usize::MAX;
            for property in order {
                let Some(mut places) = places.remove(&property) else { continue };
                if places[0].0 > 0.0 {
                    places.insert(0, (0.0, MISSING));
                }
                if places.last().is_some_and(|(offset, _)| *offset < 1.0) {
                    places.push((1.0, MISSING));
                }
                let (from, to) = between(&places, progress);
                let (start, end) = (places[from].0, places[to].0);
                let at = if start == end {
                    // Two at the same place, of which one is over.
                    f64::from(u8::from(progress >= end))
                } else {
                    let own = frames.get(places[from].1).and_then(|frame| frame.easing.as_ref());
                    own.unwrap_or(usual).ease((progress - start) / (end - start), is_before)
                };
                let mut find = |(_, index): (f64, usize)| match frames.get(index) {
                    Some(frame) => End::Frame(style(index), frame.composite.unwrap_or(composite)),
                    None => End::Under,
                };
                let ends = [find(places[from]), find(places[to])];
                let last = places.last().copied().filter(|(_, index)| *index != MISSING);
                let before = last.filter(|_| iterations > 0).map(|(_, index)| (style(index), iterations));
                layers.push(Layer { property, ends, at: at as f32, before });
            }
        }
        Self(layers)
    }

    /// What custom properties become, which others may refer to.
    pub fn custom(&self, base: &CustomProperties) -> Fixed {
        let names = self.0.iter().filter_map(|layer| match layer.property {
            Longhand::Custom(name) => Some(name.as_str()),
            _ => None,
        });
        let mut names = names.peekable();
        if names.peek().is_none() {
            return Fixed::default();
        }
        let mut style = ComputedStyle::default();
        style.custom = base.clone();
        self.apply(&mut style, |property| matches!(property, Longhand::Custom(_)));
        names.map(|name| (name.into(), style.custom.get(name).cloned())).collect()
    }

    /// Boxes are as if `will-change` had said what changes, so that nothing
    /// else about them is different on the way:
    /// <https://drafts.csswg.org/web-animations/#side-effects-section>
    pub fn announce(&self, style: &mut ComputedStyle) {
        for Layer { property, .. } in &self.0 {
            let will = &mut style.will_change;
            match property {
                Longhand::Opacity => (will.stacks, will.isolates) = (true, true),
                Longhand::Filter => (will.stacks, will.contains, will.isolates) = (true, true, true),
                Longhand::Transform | Longhand::Translate | Longhand::Rotate | Longhand::Scale => {
                    (will.stacks, will.contains) = (true, true);
                    style.transform.get_or_insert_default();
                }
                _ => {}
            }
        }
    }

    /// Sets some of the properties.
    pub fn apply(&self, style: &mut ComputedStyle, is_wanted: impl Fn(Longhand) -> bool) {
        for Layer { property, ends, at, before } in &self.0 {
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
            style.settle(*property);
        }
    }
}
