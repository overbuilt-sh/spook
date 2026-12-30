//! Undo for the values and selections of text controls.

use super::{COMPOSED, changed, edit_event, range};
use crate::webidl::Cx;
use spook_dom::{Element, Extra, NodeId, SelectionDirection};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

// Each direction shares its budget across every control in the page.
const STEPS: usize = 100;
const BYTES: usize = 1024 * 1024;

pub(super) fn allowed(element: &Element) -> bool {
    element.is_html("textarea")
        || (element.is_html("input")
            && matches!(element.input_type(), "text" | "search" | "tel" | "url" | "email"))
}

pub(super) struct Step {
    pub revision: u64,
    pub node: NodeId,
    pub owner: NodeId,
    pub text: String,
    pub before: (u32, u32),
    pub after: (u32, u32),
    pub direction: SelectionDirection,
    pub after_direction: SelectionDirection,
    pub kind: &'static str,
}

#[derive(Default)]
pub(super) struct History {
    revision: u64,
    done: VecDeque<Step>,
    undone: VecDeque<Step>,
    last: Option<Instant>,
    composing: Option<Step>,
}

fn push(steps: &mut VecDeque<Step>, step: Step) {
    steps.push_back(step);
    let mut bytes: usize = steps.iter().map(|step| step.text.capacity()).sum();
    while steps.len() > STEPS || bytes > BYTES {
        bytes -= steps.pop_front().unwrap().text.capacity();
    }
}

impl History {
    pub(super) fn forget(&mut self, node: NodeId) {
        self.done.retain(|s| s.node != node);
        self.undone.retain(|s| s.node != node);
        self.composing.take_if(|step| step.node == node);
    }

    pub(super) fn finish(&mut self, node: NodeId, extra: &Extra) {
        if let Some(mut step) = self.composing.take_if(|step| step.node == node) {
            step.after = extra.selection;
            step.after_direction = extra.selection_direction;
            self.commit(step, extra);
        }
    }

    pub(super) fn record(&mut self, step: Step, extra: &Extra, continuing: bool) {
        if step.kind == COMPOSED {
            // A preedit may be cancelled. Only commit the finished change.
            if !continuing {
                self.composing = (step.text.capacity() <= BYTES).then_some(step);
            }
        } else {
            self.commit(step, extra);
        }
    }

    fn commit(&mut self, mut step: Step, extra: &Extra) {
        let Some(value) = &extra.value else { return };
        if value.capacity() > BYTES || step.text.capacity() > BYTES {
            self.forget(step.node);
            return;
        }
        if step.text == *value {
            return;
        }
        self.undone.retain(|s| s.node != step.node);
        self.revision = self.revision.wrapping_add(1);
        step.revision = self.revision;
        let quick = self.last.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        let typing = matches!(step.kind, "insertText" | "deleteContentBackward" | "deleteContentForward");
        if let Some(last) = self.done.back_mut()
            && last.node == step.node
            && last.owner == step.owner
            && last.kind == step.kind
            && typing
            && quick
            && last.after == step.before
        {
            last.revision = step.revision;
            last.after = step.after;
            last.after_direction = step.after_direction;
            return;
        }
        push(&mut self.done, step);
    }

    fn next(&self, node: NodeId, owner: NodeId, forward: bool) -> Option<(usize, u64)> {
        let steps = if forward { &self.undone } else { &self.done };
        let index = steps.iter().rposition(|s| s.node == node && s.owner == owner)?;
        Some((index, steps[index].revision))
    }

    fn apply(&mut self, node: NodeId, owner: NodeId, forward: bool, extra: &mut Extra) -> Option<()> {
        let (index, _) = self.next(node, owner, forward)?;
        let value = extra.value.as_mut()?;
        self.last = None;
        let (from, to) =
            if forward { (&mut self.undone, &mut self.done) } else { (&mut self.done, &mut self.undone) };
        let mut step = from.remove(index).unwrap();
        self.revision = self.revision.wrapping_add(1);
        step.revision = self.revision;
        // The value we replace is exactly the one the opposite action needs.
        std::mem::swap(value, &mut step.text);
        extra.user_edited = true;
        extra.selection = if forward { step.after } else { step.before };
        extra.selection_direction = if forward { step.after_direction } else { step.direction };
        push(to, step);
        Some(())
    }
}

// A replay can restore the same value with a different selection. Compare
// both stack tops for this field, independent of edits to other controls.
pub(crate) fn revisions(cx: &Cx, node: NodeId) -> [Option<u64>; 2] {
    let owner = cx.world.info_document(node);
    let history = cx.world.input.history.borrow();
    [false, true].map(|forward| history.next(node, owner, forward).map(|s| s.1))
}

pub(crate) fn available(cx: &Cx, node: NodeId, forward: bool) -> Option<NodeId> {
    let tree = cx.world.document.borrow();
    let element = tree.element(node)?;
    let owner = tree.owner(node);
    (tree.interaction().focused == Some(node)
        && allowed(element)
        && !tree.is_disabled(node)
        && element.attr("readonly").is_none()
        && element.extra.as_ref()?.composing.is_none()
        && super::reachable(cx, node)
        && cx.world.input.history.borrow().next(node, owner, forward).is_some())
    .then_some(owner)
}

pub(crate) fn replay(cx: &mut Cx, node: NodeId, forward: bool, user: bool) -> bool {
    let Some(owner) = available(cx, node, forward) else { return false };
    let Ok(target) = cx.wrap(node) else { return false };
    let kind = if forward { "historyRedo" } else { "historyUndo" };
    if user {
        // A nested command can replace the next step or extend it in place.
        // A change to another control's history may only shift its index.
        let revision = |cx: &Cx| cx.world.input.history.borrow().next(node, owner, forward).map(|s| s.1);
        let pending = revision(cx);
        let focus = cx.world.input.focus_revision.get();
        if !edit_event(cx, target, "beforeinput", kind, "")
            || cx.world.input.focus_revision.get() != focus
            || available(cx, node, forward) != Some(owner)
            || revision(cx) != pending
        {
            return true;
        }
    }
    let moved = {
        let mut tree = cx.world.document.borrow_mut();
        let Some(element) = tree.element_mut(node) else { return true };
        let extra = element.extra_mut();
        let before = (extra.selection, extra.selection_direction);
        if cx.world.input.history.borrow_mut().apply(node, owner, forward, extra).is_none() {
            return true;
        }
        cx.world.input.set_anchor(extra.selection, extra.selection_direction);
        before != (extra.selection, extra.selection_direction)
    };
    if moved {
        range::control_changed(cx, node);
    }
    changed(cx, node, target, kind, "");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_budget_is_shared_by_controls() {
        let mut steps = VecDeque::new();
        let step = |index, size| Step {
            revision: 0,
            node: NodeId::from_bits(index),
            owner: NodeId::from_bits(0),
            text: "a".repeat(size),
            before: (0, 0),
            after: (1, 1),
            direction: SelectionDirection::None,
            after_direction: SelectionDirection::None,
            kind: "insertText",
        };
        for n in 1..=STEPS + 1 {
            push(&mut steps, step(n as u64, 1));
        }
        assert_eq!(steps.len(), STEPS);
        assert_eq!(steps.front().unwrap().node, NodeId::from_bits(2));
        push(&mut steps, step(1, BYTES));
        assert_eq!(steps.len(), 1);
        push(&mut steps, step(2, 1));
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].text, "a");
    }
}
