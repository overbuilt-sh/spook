//! Finds the containers that `@container` and units such as `cqw` ask about:
//! <https://drafts.csswg.org/css-conditional-5/#container-queries>

use super::custom::Known;
use super::engine::Context;
use super::functions::{Facts, has_choices, has_references, substitute};
use super::styles::StyleMap;
use super::{ComputedStyle, FontUnits};
use crate::hash::{FastMap, FastSet};
use crate::syntax::container::{Numeric, OwnStyle};
use crate::syntax::{Container, ContainerQueries, Cursor, Token};
use crate::values::position_try::Try;
use crate::values::typed::Measure;
use crate::values::{Length, wide_keyword};
use spook_dom::{Namespace, NodeId};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What is known about containers.
#[derive(Default)]
pub(super) struct Containers {
    /// The sizes of content boxes in the last layout.
    sizes: FastMap<NodeId, [f32; 2]>,
    /// Only the final placement of each queried container, never a trial.
    fallbacks: FastMap<NodeId, Try>,
    /// Those that something asked about.
    asked: RefCell<FastSet<NodeId>>,
    /// Containers whose position or sibling count has been queried, even by
    /// rules that did not match.
    counted: RefCell<FastSet<NodeId>>,
    /// Those that something asked for an attribute.
    read: RefCell<FastSet<NodeId>>,
    /// How often that were others than before.
    asks: Cell<u64>,
    /// Those with another size than the styles in them know.
    resized: Vec<NodeId>,
    /// Those that had no size before.
    fresh: FastSet<NodeId>,
}

impl Containers {
    /// Whether anything ever looked for a container.
    pub fn is_used(&self) -> bool {
        self.asks.get() > 0
    }

    pub fn asks(&self) -> u64 {
        self.asks.get()
    }

    pub fn asked(&self) -> Vec<NodeId> {
        self.asked.borrow().iter().copied().collect()
    }

    pub fn is_asked(&self, node: NodeId) -> bool {
        self.asked.borrow().contains(&node)
    }

    pub fn has_counts(&self) -> bool {
        !self.counted.borrow().is_empty()
    }

    pub fn counts_siblings(&self, node: NodeId) -> bool {
        self.counted.borrow().contains(&node)
    }

    /// Whether what is in a container can depend on its attributes.
    pub fn shows_attributes(&self, node: NodeId) -> bool {
        self.read.borrow().contains(&node)
    }

    fn ask(&self, node: Option<NodeId>) {
        let is_new = node.is_some_and(|node| self.asked.borrow_mut().insert(node));
        if is_new || !self.is_used() {
            self.asks.set(self.asks.get() + 1);
        }
    }

    pub fn forget(&mut self, node: NodeId) {
        if self.is_used() {
            self.asked.get_mut().remove(&node);
            self.counted.get_mut().remove(&node);
            self.read.get_mut().remove(&node);
            self.sizes.remove(&node);
            self.fallbacks.remove(&node);
            self.fresh.remove(&node);
        }
    }

    /// A winning fallback can change without changing the container size.
    pub fn resize(&mut self, sizes: FastMap<NodeId, [f32; 2]>, fallbacks: FastMap<NodeId, Try>) -> bool {
        for node in self.asked.get_mut().iter() {
            let (before, now) = (self.sizes.get(node), sizes.get(node));
            if before != now || self.fallbacks.get(node) != fallbacks.get(node) {
                self.resized.push(*node);
                if before.is_none() && now.is_some() {
                    self.fresh.insert(*node);
                }
            }
        }
        self.sizes = sizes;
        self.fallbacks = fallbacks;
        !self.resized.is_empty()
    }

    pub fn take_resized(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.resized)
    }

    /// Nothing in a container could know how it looks before that had a size.
    pub fn is_fresh(&self, mut around: impl Iterator<Item = NodeId>) -> bool {
        !self.fresh.is_empty() && around.any(|node| self.fresh.contains(&node))
    }

    pub fn settle(&mut self) {
        self.fresh.clear();
    }

    /// The same sizes for another set of styles.
    pub fn copy(&self) -> Self {
        Self { sizes: self.sizes.clone(), fallbacks: self.fallbacks.clone(), ..Self::default() }
    }
}

/// Looks for the containers of an element.
#[derive(Clone, Copy)]
pub(super) struct Lookup<'a> {
    pub context: &'a Context<'a>,
    pub styles: &'a StyleMap,
    pub node: NodeId,
    /// The style of the element itself, for its pseudo-elements.
    pub own: Option<&'a ComputedStyle>,
}

impl<'a> Lookup<'a> {
    /// The elements around, the closest first.
    fn around(self) -> impl Iterator<Item = Found<'a>> {
        let found = move |node, style| Found { lookup: Self { node, own: None, ..self }, style };
        let own = self.own.map(|style| found(self.node, style));
        let ancestors = self.context.document.flat_ancestors(self.node).skip(1);
        own.into_iter().chain(ancestors.filter_map(move |node| Some(found(node, self.styles.get(&node)?))))
    }

    /// Whether what is in these rules applies.
    pub fn matches(self, rules: &[Rc<ContainerQueries>]) -> bool {
        let containers = self.context.containers;
        rules.iter().all(|queries| {
            queries.matches(&|is_wanted: &dyn Fn(&Found<'a>) -> bool| {
                let found = self.around().find(|container| is_wanted(container));
                containers.ask(found.as_ref().map(|container| container.lookup.node));
                found
            })
        })
    }

    /// The width and height that units are parts of, before any zoom.
    pub fn units(self) -> [f32; 2] {
        let mut sides = [None; 2];
        self.context.containers.ask(None);
        for container in self.around().filter(|container| container.style.containment(false).width) {
            let mut has = container.has_size();
            if container.is_vertical() {
                has.reverse();
            }
            for side in 0..2 {
                if has[side] && sides[side].is_none() {
                    let viewport = self.context.viewport;
                    let known = container.size().map(|size| size[side] / container.style.scale);
                    sides[side] = Some(known.unwrap_or([viewport.width, viewport.height][side]));
                }
            }
            if sides.iter().all(Option::is_some) {
                break;
            }
        }
        let viewport = self.context.viewport;
        [sides[0].unwrap_or(viewport.width), sides[1].unwrap_or(viewport.height)]
    }
}

/// An element that may be a container.
struct Found<'a> {
    lookup: Lookup<'a>,
    style: &'a ComputedStyle,
}

impl Container for Found<'_> {
    fn is_named(&self, name: &str) -> bool {
        self.style.container_name.iter().any(|names| names.iter().any(|own| **own == *name))
    }

    fn is_vertical(&self) -> bool {
        self.style.writing.is_vertical()
    }

    fn has_size(&self) -> [bool; 2] {
        let containment = self.style.container_type.containment();
        [containment.width, containment.height]
    }

    fn is_anchored(&self) -> bool {
        self.style.container_type.anchored()
    }

    fn fallback(&self) -> Option<&Try> {
        self.lookup.context.containers.fallbacks.get(&self.lookup.node)
    }

    fn size(&self) -> Option<[f32; 2]> {
        // What is within an SVG cannot be contained, so its size is nothing to go by.
        let document = self.lookup.context.document;
        let is_svg = |node| document.element(node).is_some_and(|element| element.namespace == Namespace::Svg);
        if is_svg(self.lookup.node) && document.parent(self.lookup.node).is_some_and(is_svg) {
            return None;
        }
        let containers = self.lookup.context.containers;
        containers.ask(Some(self.lookup.node));
        containers.sizes.get(&self.lookup.node).copied()
    }

    fn length(&self, length: &Length) -> f32 {
        let Context { viewport, .. } = *self.lookup.context;
        let units: FontUnits = self.lookup.context.units;
        let root = self.lookup.around().last();
        if let (Length::RootFont(..), Some(root)) = (length, &root) {
            self.lookup.context.containers.ask(Some(root.lookup.node));
        }
        let root = root.map(|root| root.style);
        let root_font_size =
            root.map_or(self.style.font_size, |root| root.font_size / root.scale * self.style.scale);
        let sizes = || self.lookup.units();
        self.style.own_length(length, root, root_font_size, viewport, units, Some(&sizes))
    }

    fn sibling_counts(&self) -> [usize; 2] {
        let Lookup { context, node, .. } = self.lookup;
        context.containers.counted.borrow_mut().insert(node);
        context.document.sibling_counts(node)
    }
}

impl Found<'_> {
    /// What a value in a condition comes to. No element makes random choices
    /// there, so there is nothing for one with these.
    fn substituted(&self, property: &str, value: &[Token], typed: bool) -> Option<Vec<Token>> {
        if has_choices(value) {
            return None;
        }
        let place = || self.sibling_counts();
        let Lookup { context, node, .. } = self.lookup;
        let attribute = |name: &str| {
            context.containers.read.borrow_mut().insert(node);
            context.document.element(node)?.attr(name).map(str::to_owned)
        };
        let facts = Facts {
            attribute: Some(&attribute),
            viewport: Some(self.lookup.context.viewport),
            place: if typed { Some(&place) } else { None },
            ..Facts::default()
        };
        let known = Known { custom: &self.style.custom, parent: None, facts, compute: None };
        Some(substitute(property, value, &mut known.working())?.0)
    }
}

impl OwnStyle for Found<'_> {
    fn numeric(&self, value: &[Token]) -> Option<Numeric> {
        let value = match value {
            [Token::Ident(name)] => &**self.style.custom.get(name)?,
            _ => value,
        };
        let replaced;
        let value = if has_references(value) {
            replaced = self.substituted("", value, true)?;
            &replaced[..]
        } else {
            value
        };
        Numeric::read(value, |length| self.length(length))
    }

    fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool {
        let own = self.style.custom.get(property);
        let initial = self.style.custom.registry().and_then(|registry| registry.initial(property));
        match value {
            None => own.is_some() && own != initial,
            Some([Token::Ident(word)]) if word.eq_ignore_ascii_case("initial") => own == initial,
            Some([Token::Ident(word)])
                if word.eq_ignore_ascii_case("inherit") || word.eq_ignore_ascii_case("unset") =>
            {
                let inherits = word.eq_ignore_ascii_case("inherit")
                    || self.style.custom.registered(property).is_none_or(|registered| registered.inherits);
                let around = self.lookup.around().next().filter(|_| inherits);
                let Some(around) = around else { return own == initial };
                // What is in here has to know once that one changes.
                self.lookup.context.containers.ask(Some(around.lookup.node));
                own == around.style.custom.get(property)
            }
            Some(value) => {
                let typed = self.style.custom.registered(property).filter(|registered| registered.is_typed());
                let replaced;
                let mut value = value;
                if has_references(value) {
                    let Some(known) = self.substituted(property, value, typed.is_some()) else {
                        return own.is_none() && !has_choices(value);
                    };
                    replaced = known;
                    value = trimmed(&replaced);
                }
                if wide_keyword(Cursor::new(value)).is_some() {
                    return false;
                }
                if let Some(typed) = typed {
                    let Context { viewport, .. } = *self.lookup.context;
                    let units: FontUnits = self.lookup.context.units;
                    let root = self.lookup.around().last().map(|root| root.style);
                    let sizes = || self.lookup.units();
                    let length = |length: &Length| {
                        self.style.plain_length(length, root, viewport, units, Some(&sizes))
                    };
                    let measure = Measure { length: &length, sides: self.style.sides() };
                    let value = typed.syntax.compute(value, &measure);
                    return value.is_some_and(|value| own.is_some_and(|own| **own == *value));
                }
                own.is_some_and(|own| trimmed(own) == value)
            }
        }
    }
}

fn trimmed(mut tokens: &[Token]) -> &[Token] {
    while let [Token::Whitespace, rest @ ..] | [rest @ .., Token::Whitespace] = tokens {
        tokens = rest;
    }
    tokens
}

/// Whether other queries may match in an element since it had another style.
pub(super) fn is_other(before: &ComputedStyle, now: &ComputedStyle, is_asked: bool) -> bool {
    before.container_type != now.container_type
        || before.container_name != now.container_name
        || is_asked
            && (before.writing != now.writing
                || before.custom != now.custom
                || before.scale != now.scale
                || before.font() != now.font()
                || before.line_height != now.line_height)
}
