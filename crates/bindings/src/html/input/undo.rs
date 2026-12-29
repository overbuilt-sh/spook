//! Undo for the values and selections of text controls.

use super::{COMPOSED, changed, edit_event};
use crate::webidl::Cx;
use spook_dom::{Element, Extra, NodeId};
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
    pub node: NodeId,
    pub owner: NodeId,
    pub text: String,
    pub before: (u32, u32),
    pub after: (u32, u32),
    pub kind: &'static str,
}

#[derive(Default)]
pub(super) struct History {
    done: VecDeque<Step>,
    undone: VecDeque<Step>,
    last: Option<Instant>,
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
    }

    pub(super) fn record(&mut self, step: Step, extra: &Extra, continuing: bool) {
        let Some(value) = &extra.value else { return };
        if value.capacity() > BYTES || step.text.capacity() > BYTES {
            self.forget(step.node);
            return;
        }
        if step.text == *value && !continuing {
            return;
        }
        self.undone.retain(|s| s.node != step.node);
        let quick = self.last.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        let typing = matches!(step.kind, "insertText" | "deleteContentBackward" | "deleteContentForward");
        if let Some(last) = self.done.back_mut()
            && last.node == step.node
            && last.owner == step.owner
            && last.kind == step.kind
            && ((typing && quick && last.after == step.before) || (step.kind == COMPOSED && continuing))
        {
            last.after = step.after;
            return;
        }
        push(&mut self.done, step);
    }

    fn next(&self, node: NodeId, owner: NodeId, forward: bool) -> Option<usize> {
        let steps = if forward { &self.undone } else { &self.done };
        steps.iter().rposition(|s| s.node == node && s.owner == owner)
    }

    fn apply(&mut self, node: NodeId, owner: NodeId, forward: bool, extra: &mut Extra) -> bool {
        let Some(index) = self.next(node, owner, forward) else { return false };
        let Some(value) = &mut extra.value else { return false };
        self.last = None;
        let (from, to) =
            if forward { (&mut self.undone, &mut self.done) } else { (&mut self.done, &mut self.undone) };
        let mut step = from.remove(index).unwrap();
        // The value we replace is exactly the one the opposite action needs.
        std::mem::swap(value, &mut step.text);
        extra.selection = if forward { step.after } else { step.before };
        push(to, step);
        true
    }
}

pub(super) fn replay(cx: &mut Cx, node: NodeId, forward: bool) -> bool {
    let editable = |cx: &Cx| {
        let tree = cx.world.document.borrow();
        let element = tree.element(node)?;
        (tree.interaction().focused == Some(node)
            && allowed(element)
            && !tree.is_disabled(node)
            && element.attr("readonly").is_none()
            && element.extra.as_ref()?.composing.is_none())
        .then(|| tree.owner(node))
    };
    let Some(owner) = editable(cx) else { return false };
    if cx.world.input.history.borrow().next(node, owner, forward).is_none() {
        return false;
    }
    let Ok(target) = cx.wrap(node) else { return false };
    let kind = if forward { "historyRedo" } else { "historyUndo" };
    // The handler may move focus, reset the form or replace the value.
    if !edit_event(cx, target, "beforeinput", kind, "") || editable(cx) != Some(owner) {
        return true;
    }
    {
        let mut tree = cx.world.document.borrow_mut();
        let Some(element) = tree.element_mut(node) else { return true };
        let extra = element.extra_mut();
        if !cx.world.input.history.borrow_mut().apply(node, owner, forward, extra) {
            return true;
        }
        cx.world.input.anchor.set(Some(extra.selection.0));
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
            node: NodeId::from_bits(index),
            owner: NodeId::from_bits(0),
            text: "a".repeat(size),
            before: (0, 0),
            after: (1, 1),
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
