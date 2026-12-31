//! The functions of pages that an element can use, by the tree that calls them:
//! <https://drafts.csswg.org/css-mixins-1/#function-rule>

use super::{Key, Lookup, StyleEngine, tree_at};
use crate::cascade::calls::{Calls, address};
use crate::syntax::ContainerQueries;
use crate::syntax::function::Function;
use crate::values::{Declaration, Value};
use spook_dom::NodeId;
use std::cell::Cell;
use std::rc::Rc;

pub(super) struct OwnCalls<'a> {
    pub engine: &'a StyleEngine,
    pub lookup: Lookup<'a>,
    /// The declarations for the element, with where they are from.
    pub matched: &'a [(Key, &'a Declaration)],
    /// Set once the style is only for elements at the same place.
    pub asks: &'a Cell<bool>,
}

impl OwnCalls<'_> {
    /// The trees that keyframes for the element can be from, the closest first.
    fn trees(&self) -> impl Iterator<Item = NodeId> {
        let (document, node) = (self.lookup.context.document, self.lookup.node);
        let around = std::iter::successors(Some(document.root_of(node)), |root| {
            document.host(*root).map(|host| document.root_of(host))
        });
        document.shadow_root(node).into_iter().chain(around)
    }
}

impl Calls for OwnCalls<'_> {
    fn tree(&self, value: *const Value) -> NodeId {
        let (document, node) = (self.lookup.context.document, self.lookup.node);
        if !document.has_shadow_roots() {
            return document.root_of(node);
        }
        let own = |declaration: &Declaration| std::ptr::eq(address(&declaration.value), value);
        if let Some(((origin, tree, ..), _)) = self.matched.iter().rev().find(|(_, d)| own(d)) {
            // The order of trees is the other way around without importance.
            return tree_at(document, node, if *origin < 2 { u32::MAX - tree } else { *tree });
        }
        // The rest is from keyframes.
        let has = |root: &NodeId| {
            let tree = document.host(*root).map(|_| *root);
            let mut rules = self.engine.keyframes.iter().filter(|(own, _)| *own == tree);
            rules.any(|(_, rule)| rule.frames.iter().any(|frame| frame.declarations.iter().any(own)))
        };
        self.trees().find(has).unwrap_or_else(|| document.root_of(node))
    }

    fn find(&self, name: &str, mut tree: NodeId) -> Option<(Rc<Function>, NodeId)> {
        let (document, viewport) = (self.lookup.context.document, self.lookup.context.viewport);
        if document.has_shadow_roots() {
            self.asks.set(true);
        }
        loop {
            let host = document.host(tree);
            let own = host.map(|_| tree);
            let mut rules = self.engine.functions.iter().rev();
            let found = rules.find(|(root, rule)| {
                *root == own
                    && *rule.function.name == *name
                    && rule.media.iter().all(|media| media.matches(viewport))
            });
            if let Some((_, rule)) = found {
                return Some((rule.function.clone(), tree));
            }
            tree = document.root_of(host?);
        }
    }

    fn matches(&self, containers: &[Rc<ContainerQueries>]) -> bool {
        self.asks.set(true);
        self.lookup.matches(containers)
    }
}
