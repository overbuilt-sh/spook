//! Taking back what was edited, and doing it again.

use super::Editor;
use crate::dom::range::{self, Point};
use crate::dom::{mutation, text};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::Tracer;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How many steps are kept.
const MOST: usize = 500;
/// What is typed faster than this belongs together.
const PAUSE: Duration = Duration::from_secs(2);

/// One change of the tree.
pub enum Change {
    Inserted {
        node: NodeId,
        parent: NodeId,
        before: Option<NodeId>,
        /// What the page had locked in it, and that moved along.
        locked: Vec<NodeId>,
    },
    Removed {
        node: NodeId,
        parent: NodeId,
        before: Option<NodeId>,
        /// What the page had locked in it, and that went as a whole.
        locked: Vec<NodeId>,
    },
    Text {
        node: NodeId,
        at: u32,
        old: String,
        new: String,
    },
    Attribute {
        element: NodeId,
        name: String,
        old: Option<String>,
        new: Option<String>,
    },
}

/// What the user did at once.
struct Step {
    changes: Vec<Change>,
    /// What was selected before and after.
    selected: [(Point, Point); 2],
    kind: &'static str,
    host: NodeId,
}

/// The steps of a document.
#[derive(Default)]
pub struct History {
    revision: Cell<u64>,
    done: RefCell<Vec<Step>>,
    undone: RefCell<Vec<Step>>,
    last: Cell<Option<Instant>>,
}

impl History {
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    fn changed(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    /// Removed nodes are still needed.
    pub fn trace(&self, world: &World, tracer: &mut Tracer) {
        for step in self.done.borrow().iter().chain(self.undone.borrow().iter()) {
            for change in &step.changes {
                if let Change::Inserted { node, .. } | Change::Removed { node, .. } = change {
                    world.trace_tree(*node, tracer);
                }
            }
            world.trace_tree(step.host, tracer);
        }
    }

    pub fn is_empty(&self, forward: bool) -> bool {
        if forward { self.undone.borrow().is_empty() } else { self.done.borrow().is_empty() }
    }

    /// Where the next step to take back or do again was.
    pub fn next_host(&self, forward: bool) -> Option<NodeId> {
        let steps = if forward { &self.undone } else { &self.done };
        steps.borrow().last().map(|step| step.host)
    }

    /// Takes the last step back, or does it again.
    pub fn replay(&self, cx: &mut Cx, document: NodeId, forward: bool, boundary: NodeId) -> bool {
        let (from, to) = if forward { (&self.undone, &self.done) } else { (&self.done, &self.undone) };
        // Check the whole step before popping it. A listener may have moved
        // edited text away from the caret without changing the history.
        // Detached fragments can be restored by earlier changes in this step.
        {
            let steps = from.borrow();
            let Some(step) = steps.last() else { return false };
            let tree = cx.world.document.borrow();
            let link = matches!(step.kind, "insertLink" | "unlink");
            let list = matches!(
                step.kind,
                "insertOrderedList" | "insertUnorderedList" | "formatIndent" | "formatOutdent"
            );
            if (link || list || step.kind.starts_with("format"))
                && super::nodes::takes_only_text(&tree, boundary)
            {
                return false;
            }
            let protected =
                |node| tree.is_inert(node) || super::nodes::outer_host(&tree, node) != Some(boundary);
            // What was locked when it was deleted or moved can go back and forth.
            // What the page locked since then cannot.
            let locked: HashSet<NodeId> = step.changes.iter().flat_map(Change::locked).copied().collect();
            let was_locked = |node: NodeId| {
                !locked.is_empty()
                    && !tree.is_inert(node)
                    && std::iter::once(node).chain(tree.ancestors(node)).any(|outer| locked.contains(&outer))
            };
            for change in &step.changes {
                let is_newly = |node: NodeId| protected(node) && !was_locked(node);
                let node = match change {
                    Change::Inserted { node, parent, .. } | Change::Removed { node, parent, .. } => {
                        // Block joins, paste and list conversions move entire subtrees.
                        // A nested inline can become locked after the edit.
                        if (list
                            || matches!(
                                step.kind,
                                "insertFromPaste" | "insertFromDrop" | "insertParagraph" | "insertLineBreak"
                            )
                            || step.kind.starts_with("delete"))
                            && tree.is_connected(*node)
                            && (is_newly(*node)
                                || tree.descendants(*node).any(|n| tree.element(n).is_some() && is_newly(n)))
                        {
                            return false;
                        }
                        // A wrapper can acquire protected children after the edit.
                        if link
                            && tree.is_connected(*node)
                            && !super::commands::link_allowed(&tree, boundary, *node)
                        {
                            return false;
                        }
                        *parent
                    }
                    Change::Text { node, .. } => *node,
                    Change::Attribute { element, .. } => *element,
                };
                if tree.is_connected(node)
                    && (protected(node) || link && !super::commands::link_allowed(&tree, boundary, node))
                {
                    return false;
                }
            }
        }
        let Some(step) = from.borrow_mut().pop() else { return false };
        self.changed();
        self.last.set(None);
        if forward {
            step.changes.iter().for_each(|change| change.replay(cx, true));
        } else {
            step.changes.iter().rev().for_each(|change| change.replay(cx, false));
        }
        let (start, end) = step.selected[usize::from(forward)];
        let is_there = {
            let tree = cx.world.document.borrow();
            let fits = |(node, offset)| {
                tree.is_connected(node)
                    && !tree.is_inert(node)
                    && super::nodes::outer_host(&tree, node) == Some(boundary)
                    && offset <= range::length(&tree, node)
            };
            fits(start) && fits(end)
        };
        if is_there {
            range::with_selection(cx, document, |cx| _ = range::select(cx, start, end));
        }
        to.borrow_mut().push(step);
        true
    }

    pub fn clear(&self) {
        self.changed();
        self.done.borrow_mut().clear();
        self.undone.borrow_mut().clear();
    }

    /// Remembers a step, as part of the last one if both are the same typing.
    fn add(&self, step: Step) {
        // Even coalescing typing changes the pending undo without growing the stack.
        self.changed();
        self.undone.borrow_mut().clear();
        let is_fast = self.last.replace(Some(Instant::now())).is_some_and(|last| last.elapsed() < PAUSE);
        let mut done = self.done.borrow_mut();
        if let Some(last) = done.last_mut()
            && is_fast
            && last.kind == step.kind
            && last.host == step.host
            && matches!(step.kind, "insertText" | "deleteContentBackward" | "deleteContentForward")
            && last.selected[1] == step.selected[0]
        {
            last.changes.extend(step.changes);
            last.selected[1] = step.selected[1];
            return;
        }
        if done.len() >= MOST {
            done.remove(0);
        }
        done.push(step);
    }
}

impl Change {
    fn locked(&self) -> &[NodeId] {
        match self {
            Self::Inserted { locked, .. } | Self::Removed { locked, .. } => locked,
            _ => &[],
        }
    }

    /// Does it again, or takes it back, unless the page changed too much since.
    fn replay(&self, cx: &mut Cx, forward: bool) {
        let place = |cx: &mut Cx, node: NodeId, parent: NodeId, before: Option<NodeId>| {
            let fits = {
                let tree = cx.world.document.borrow();
                let before_fits = before.is_none_or(|before| tree.parent(before) == Some(parent));
                tree.parent(node).is_none() && before_fits && !tree.is_host_including_ancestor(node, parent)
            };
            if fits {
                mutation::insert(cx, parent, node, before, true);
            }
        };
        let take = |cx: &mut Cx, node: NodeId, parent: NodeId| {
            if cx.world.document.borrow().parent(node) == Some(parent) {
                mutation::remove(cx, node, true);
            }
        };
        match (self, forward) {
            (Self::Inserted { node, parent, before, .. }, true)
            | (Self::Removed { node, parent, before, .. }, false) => place(cx, *node, *parent, *before),
            (Self::Inserted { node, parent, .. }, false) | (Self::Removed { node, parent, .. }, true) => {
                take(cx, *node, *parent);
            }
            (Self::Text { node, at, old, new }, _) => {
                let (from, to) = if forward { (old, new) } else { (new, old) };
                let now = mutation::character_data(cx, *node).unwrap_or_default();
                if text::slice(&now, *at, text::length(from)) == *from {
                    _ = mutation::replace_data(cx, *node, *at, text::length(from), to);
                }
            }
            (Self::Attribute { element, name, old, new }, _) => match if forward { new } else { old } {
                Some(value) => mutation::set_attr(cx, *element, name, value),
                None => mutation::remove_attr(cx, *element, name),
            },
        }
    }
}

impl Editor<'_, '_> {
    /// Remembers what was changed since this editor was made.
    pub fn finish(&mut self, kind: &'static str, host: NodeId, after: (Point, Point)) -> bool {
        let changes = std::mem::take(&mut self.changes);
        if changes.is_empty() {
            return false;
        }
        let selected = [self.before, after];
        self.state.history.add(Step { changes, selected, kind, host });
        true
    }
}
