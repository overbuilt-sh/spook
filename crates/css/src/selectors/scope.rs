//! Rules that only apply to a part of the document:
//! <https://drafts.csswg.org/css-cascade-6/#scoped-styles>

use super::marks::Subject;
use super::{SelectorList, Tree};
use spook_dom::NodeId;
use std::rc::Rc;

/// An `@scope` rule.
#[derive(Debug)]
pub struct ScopeRule {
    /// What its roots match, or `None` if that is what is around the style sheet.
    pub start: Option<SelectorList>,
    /// What is not in it any more, seen from a root.
    pub end: Option<SelectorList>,
    /// The scope that this one is in.
    pub outer: Option<Rc<ScopeRule>>,
}

/// An element that a scope starts from.
#[derive(Clone, Copy, Debug)]
pub struct ScopeRoot {
    pub node: NodeId,
    /// The root of the scope around it that led to this.
    outer: Option<NodeId>,
    /// How deep in the tree it is.
    level: u32,
}

/// The roots of the scopes that an element is in, the nearest first.
#[derive(Clone, Debug)]
pub struct InScopes {
    level: u32,
    roots: Rc<[ScopeRoot]>,
}

/// More roots around each other than this are not looked at, so that no page
/// can make lists of them that are as long as its tree is deep.
const MAX_ROOTS: usize = 64;

impl InScopes {
    /// The roots, and how many steps away they are.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, u32)> + '_ {
        self.roots.iter().map(|root| (root.node, self.level - root.level))
    }
}

impl Tree<'_> {
    /// `owner` is the element that the style sheet is in, if it is in one.
    pub fn scopes(&self, rule: &Rc<ScopeRule>, owner: Option<NodeId>, id: NodeId) -> InScopes {
        let key = |id| (Rc::as_ptr(rule), owner, id, self.host.get());
        let (mut next, mut unknown) = (Some(id), Vec::new());
        let mut found = None;
        while let Some(node) = next {
            found = self.scopes.borrow().get(&key(node)).cloned();
            if found.is_some() {
                break;
            }
            unknown.push(node);
            next = self.outer(node);
        }
        if let (None, None, None, Some(top)) = (&found, &rule.start, owner, unknown.last())
            && self.host.get().is_none()
        {
            // The style sheet is not in any element, so the document is the root.
            let node = self.root_of(*top);
            let roots = [ScopeRoot { node, outer: None, level: 0 }].into();
            found = Some(InScopes { level: 0, roots });
        }
        // The answer is kept for others.
        let marks = self.known.map(|known| known.marks);
        let subject = marks.map(|marks| match marks.subject.get() {
            Subject::Nobody => Subject::Nobody,
            _ => marks.subject.replace(Subject::Anybody),
        });
        while let Some(node) = unknown.pop() {
            let scopes = self.scopes_at(rule, owner, node, found.take());
            self.scopes.borrow_mut().insert(key(node), scopes.clone());
            found = Some(scopes);
        }
        if let (Some(marks), Some(subject)) = (marks, subject) {
            marks.subject.set(subject);
        }
        found.unwrap_or_else(|| InScopes { level: 0, roots: Rc::default() })
    }

    /// The same, if it is known for the element around this one.
    fn scopes_at(
        &self,
        rule: &ScopeRule,
        owner: Option<NodeId>,
        id: NodeId,
        around: Option<InScopes>,
    ) -> InScopes {
        let level = around.as_ref().map_or(0, |around| around.level + 1);
        let around = around.map(|around| around.roots).unwrap_or_default();
        let outer = rule.outer.as_ref().map(|outer| self.scopes(outer, owner, id));
        let starts = || match &rule.start {
            Some(list) => list.matches(self, id),
            None => owner.map_or_else(|| self.host.get() == Some(id), |owner| owner == id),
        };
        let start = match &outer {
            None => starts().then_some(None),
            Some(outer) => {
                outer.iter().find(|(root, _)| self.scoped_to(Some(*root), starts)).map(|(root, _)| Some(root))
            }
        };
        let is_in = |root: &ScopeRoot| {
            let is_in_outer = match (&outer, root.outer) {
                (Some(outer), Some(root)) => outer.roots.iter().any(|other| other.node == root),
                _ => true,
            };
            let ends = |end: &SelectorList| self.scoped_to(Some(root.node), || end.matches(self, id));
            is_in_outer && !rule.end.as_ref().is_some_and(ends)
        };
        if start.is_none() && around.iter().all(is_in) {
            return InScopes { level, roots: around };
        }
        let own = start.map(|outer| ScopeRoot { node: id, outer, level });
        let roots = own.into_iter().chain(around.iter().copied()).filter(is_in).take(MAX_ROOTS);
        InScopes { level, roots: roots.collect() }
    }

    /// Finds something while `:scope` stands for an element.
    pub fn scoped_to<T>(&self, scope: Option<NodeId>, find: impl FnOnce() -> T) -> T {
        let before = self.scope.replace(scope);
        let found = find();
        self.scope.set(before);
        found
    }
}
