//! Keywords that go back to what weaker rules say, and `all`:
//! <https://drafts.csswg.org/css-cascade-5/#default>

use super::engine::Key;
use super::functions::Facts;
use crate::values::{Declaration, Longhand, Value};
use std::rc::Rc;

/// The declarations for an element in ascending order of precedence, and where
/// the first of them come from.
#[derive(Clone, Copy)]
pub(crate) struct Cascaded<'a, 'b> {
    pub declarations: &'b [&'a Declaration],
    /// Those without one are stronger than all others.
    pub keys: &'b [(Key, &'a Declaration)],
    /// What units such as `cqw` are parts of, if not of the window.
    pub containers: Option<&'b dyn Fn() -> [f32; 2]>,
    pub facts: Facts<'b>,
}

impl<'a, 'b> From<&'b [&'a Declaration]> for Cascaded<'a, 'b> {
    /// For declarations that all come from one place.
    fn from(declarations: &'b [&'a Declaration]) -> Self {
        Self { declarations, keys: &[], containers: None, facts: Facts::default() }
    }
}

/// How far a keyword goes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Origin,
    Layer,
    Rule,
}

/// What a declaration goes away with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    is_ours: bool,
    /// The tree, whether this is an attribute, and the layer.
    layer: (u32, bool, u32),
    rule: usize,
}

impl Place {
    const LAST: Self = Self { is_ours: false, layer: (0, true, u32::MAX), rule: usize::MAX };

    fn new((origin, tree, inline, layer, .., rule): Key) -> Self {
        // Importance turned these around.
        let (tree, layer) = if origin >= 2 { (tree, u32::MAX - layer) } else { (u32::MAX - tree, layer) };
        Self { is_ours: matches!(origin, 0 | 3), layer: (tree, inline, layer), rule }
    }

    fn is_within(self, reach: Reach, other: Self) -> bool {
        self.is_ours == other.is_ours
            && (reach == Reach::Origin || self.layer == other.layer)
            && (reach != Reach::Rule || self.rule == other.rule)
    }
}

fn reach(value: &Value) -> Option<Reach> {
    match value {
        Value::Revert => Some(Reach::Origin),
        Value::RevertLayer => Some(Reach::Layer),
        Value::RevertRule => Some(Reach::Rule),
        Value::Custom(_, value) => reach(value),
        _ => None,
    }
}

/// Whether a declaration is about others.
pub fn is_special(declaration: &Declaration) -> bool {
    declaration.property == Longhand::All || reach(&declaration.value).is_some()
}

/// What `all: initial` and `all: inherit` stand for, without what happens by
/// itself.
#[derive(Clone)]
pub struct Whole {
    initial: Rc<[Declaration]>,
    inherit: Rc<[Declaration]>,
}

impl Whole {
    pub fn get() -> Self {
        thread_local! {
            static WHOLE: Whole = {
                let with = |value: Value, inherited: bool| {
                    let is_wanted = |property: &&Longhand| {
                        property.is_inherited() == inherited && !is_apart(**property)
                    };
                    let declaration = |property: &Longhand| Declaration {
                        property: *property,
                        value: value.clone(),
                        important: false,
                        logical: false,
                    };
                    Longhand::with_all(|all| all.iter().filter(is_wanted).map(declaration).collect())
                };
                Whole { initial: with(Value::Initial, true), inherit: with(Value::Inherit, false) }
            };
        }
        WHOLE.with(Clone::clone)
    }
}

/// Whether `all` does nothing to a property.
fn is_apart(property: Longhand) -> bool {
    matches!(property, Longhand::Custom | Longhand::Direction | Longhand::UnicodeBidi)
}

/// What is there of a custom property after some values turned out to be words
/// that go back, which `words` has with where the values are, strongest first.
pub fn weaker<'a>(
    declarations: &[&'a Declaration],
    keys: &[(Key, &Declaration)],
    name: &str,
    words: &[(Value, *const Value)],
) -> Option<&'a Value> {
    let (word, last) = words.last()?;
    reach(word)?;
    let mut gone: Vec<(Reach, Place)> = Vec::new();
    let mut is_after = false;
    for (index, declaration) in declarations.iter().enumerate().rev() {
        let Value::Custom(own, value) = &declaration.value else { continue };
        let value: &'a Value = value;
        let place = keys.get(index).map_or(Place::LAST, |(key, _)| Place::new(*key));
        if **own != *name || gone.iter().any(|(reach, from)| place.is_within(*reach, *from)) {
            continue;
        }
        let word = words.iter().find(|(_, at)| std::ptr::eq(*at, value));
        match reach(word.map_or(value, |(word, _)| word)) {
            Some(reach) => gone.push((reach, place)),
            None if is_after => return Some(value),
            None => {}
        }
        is_after |= std::ptr::eq(*last, value);
    }
    None
}

type Property<'a> = (Longhand, Option<&'a str>);

fn property(declaration: &Declaration) -> Property<'_> {
    match &declaration.value {
        Value::Custom(name, _) => (Longhand::Custom, Some(name)),
        _ => (declaration.property, None),
    }
}

/// Takes away what declarations go back from, and puts others in the place of
/// `all`. `declarations` come with their place in `keys`.
pub fn settle<'a>(
    declarations: &[(usize, &'a Declaration)],
    keys: &[(Key, &Declaration)],
    whole: &'a Whole,
) -> Vec<(usize, &'a Declaration)> {
    let mut gone: Vec<(Property, Reach, Place)> = Vec::new();
    // The same for everything that `all` is about.
    let mut all_gone: Vec<(Reach, Place)> = Vec::new();
    // Once an `all` hides what is before it: the properties that went back
    // further than that.
    let mut hidden: Option<Vec<Property>> = None;
    let mut out = Vec::with_capacity(declarations.len());
    for (index, declaration) in declarations.iter().rev() {
        let place = keys.get(*index).map_or(Place::LAST, |(key, _)| Place::new(*key));
        let is_gone = |all: &[(Reach, Place)]| all.iter().any(|(reach, from)| place.is_within(*reach, *from));
        let went_back = |gone: &[(Property, Reach, Place)], own: Property| {
            gone.iter().any(|(other, reach, from)| *other == own && place.is_within(*reach, *from))
        };
        let back = reach(&declaration.value);
        if declaration.property == Longhand::All {
            if hidden.is_some() || is_gone(&all_gone) {
                continue;
            }
            let resets = match &declaration.value {
                Value::Unparsed(_) => {
                    out.push((*index, *declaration));
                    continue;
                }
                Value::Initial => &whole.initial[..],
                Value::Inherit => &whole.inherit[..],
                _ => &[],
            };
            if let Some(reach) = back {
                all_gone.push((reach, place));
                continue;
            }
            let applies = |reset: &&Declaration| !went_back(&gone, (reset.property, None));
            out.extend(resets.iter().filter(applies).map(|reset| (*index, reset)));
            let further = gone.iter().filter(|(own, ..)| went_back(&gone, *own));
            hidden = Some(further.map(|(own, ..)| *own).collect());
            continue;
        }
        let own = property(declaration);
        let is_hidden = !is_apart(own.0)
            && (is_gone(&all_gone) || hidden.as_ref().is_some_and(|further| !further.contains(&own)));
        if is_hidden || went_back(&gone, own) {
            continue;
        }
        match back {
            Some(reach) => gone.push((own, reach, place)),
            None => out.push((*index, *declaration)),
        }
    }
    out.reverse();
    out
}
