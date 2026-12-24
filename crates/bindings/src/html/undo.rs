//! Undoing what the user typed into text controls.

use crate::dom::text::{length, replace};
use spook_dom::NodeId;
use std::cell::RefCell;

/// A part of a value that became another.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    at: u32,
    old: String,
    new: String,
    /// What was selected before.
    selection: (u32, u32),
    kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Typing,
    Deleting,
    Composing,
    Other,
}

impl Kind {
    fn of(input_type: &str) -> Self {
        match input_type {
            "insertText" => Self::Typing,
            "deleteContentBackward" | "deleteContentForward" => Self::Deleting,
            "insertCompositionText" => Self::Composing,
            _ => Self::Other,
        }
    }
}

impl Step {
    /// Adds what came right after, if both are undone together.
    fn join(&mut self, next: &Self) -> bool {
        if self.kind != next.kind {
            return false;
        }
        match self.kind {
            // Each time, the whole text so far is another one.
            Kind::Composing if next.at == self.at && next.old == self.new => self.new.clone_from(&next.new),
            // A new line starts something new.
            Kind::Typing if next.old.is_empty() && next.at == self.at + length(&self.new) => {
                if self.new.ends_with('\n') || length(&next.new) > 1 {
                    return false;
                }
                self.new += &next.new;
            }
            Kind::Deleting if self.new.is_empty() && next.new.is_empty() => {
                if next.at + length(&next.old) == self.at {
                    self.old.insert_str(0, &next.old);
                    self.at = next.at;
                } else if next.at == self.at {
                    self.old += &next.old;
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }
}

/// What was done in one control.
#[derive(Debug)]
struct Control {
    node: NodeId,
    done: Vec<Step>,
    undone: Vec<Step>,
    /// The value after all of that. A script that sets another one ends it.
    value: String,
    /// Whether the caret stayed where the last step left it.
    goes_on: bool,
}

/// The steps of the controls that were changed last.
#[derive(Default)]
pub struct Steps(RefCell<Vec<Control>>);

impl Steps {
    /// Nobody goes back further, and the texts take memory.
    const MOST_CONTROLS: usize = 8;
    const MOST_STEPS: usize = 100;
    /// In bytes, for each control.
    const MOST_TEXT: usize = 1 << 20;

    /// A part of a value was replaced.
    pub fn add(
        &self,
        node: NodeId,
        input_type: &str,
        (at, old, new): (u32, &str, &str),
        selection: (u32, u32),
        (before, after): (&str, &str),
    ) {
        if before == after {
            return;
        }
        let mut controls = self.0.borrow_mut();
        let known = controls.iter().position(|control| control.node == node);
        let mut control =
            known.map(|index| controls.remove(index)).filter(|c| c.value == before).unwrap_or(Control {
                node,
                done: Vec::new(),
                undone: Vec::new(),
                value: String::new(),
                goes_on: false,
            });
        let kind = Kind::of(input_type);
        let step = Step { at, old: old.to_owned(), new: new.to_owned(), selection, kind };
        let joins = control.goes_on && control.done.last_mut().is_some_and(|last| last.join(&step));
        if !joins {
            control.done.push(step);
        }
        control.undone.clear();
        let size = |steps: &[Step]| steps.iter().map(|step| step.old.len() + step.new.len()).sum::<usize>();
        while control.done.len() > Self::MOST_STEPS
            || control.done.len() > 1 && size(&control.done) > Self::MOST_TEXT
        {
            control.done.remove(0);
        }
        after.clone_into(&mut control.value);
        control.goes_on = true;
        controls.push(control);
        if controls.len() > Self::MOST_CONTROLS {
            controls.remove(0);
        }
    }

    /// The caret moved, so what is typed next is a step of its own.
    pub fn pause(&self, node: NodeId) {
        if let Some(control) = self.0.borrow_mut().iter_mut().find(|control| control.node == node) {
            control.goes_on = false;
        }
    }

    /// Whether something can be undone, or done again.
    pub fn has(&self, node: NodeId, value: &str, forward: bool) -> bool {
        self.0.borrow().iter().any(|control| {
            let steps = if forward { &control.undone } else { &control.done };
            control.node == node && control.value == value && !steps.is_empty()
        })
    }

    /// Goes one step back or forward. Returns the value and what is selected
    /// then.
    pub fn go(&self, node: NodeId, value: &str, forward: bool) -> Option<(String, (u32, u32))> {
        let mut controls = self.0.borrow_mut();
        let control = controls.iter_mut().find(|control| control.node == node && control.value == value)?;
        control.goes_on = false;
        let step = if forward { &mut control.undone } else { &mut control.done }.pop()?;
        let Step { at, old, new, selection, .. } = &step;
        let (from, to) = if forward { (old, new) } else { (new, old) };
        control.value = replace(value, *at, length(from), to);
        let caret = at + length(to);
        let selected = if forward { (caret, caret) } else { *selection };
        if forward { &mut control.done } else { &mut control.undone }.push(step);
        Some((control.value.clone(), selected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Types over a part of a value.
    fn change(steps: &Steps, value: &mut String, kind: &str, (from, to): (u32, u32), new: &str) {
        let old = crate::dom::text::slice(value, from, to - from);
        let after = replace(value, from, to - from, new);
        steps.add(node(), kind, (from, &old, new), (from, to), (value, &after));
        *value = after;
    }

    fn node() -> NodeId {
        spook_dom::Document::new().root()
    }

    #[test]
    fn words_go_together_and_come_back() {
        let (steps, mut value) = (Steps::default(), String::new());
        for (at, letter) in ["a", "ü", "c"].iter().enumerate() {
            change(&steps, &mut value, "insertText", (at as u32, at as u32), letter);
        }
        change(&steps, &mut value, "deleteContentBackward", (2, 3), "");
        change(&steps, &mut value, "deleteContentBackward", (1, 2), "");
        change(&steps, &mut value, "insertFromPaste", (0, 1), "xyz");
        assert_eq!(value, "xyz");
        let mut go = |forward: bool| {
            let (new, selected) = steps.go(node(), &value, forward)?;
            value = new;
            Some((value.clone(), selected))
        };
        assert_eq!(go(true), None);
        assert_eq!(go(false), Some(("a".into(), (0, 1))));
        assert_eq!(go(false), Some(("aüc".into(), (2, 3))));
        assert_eq!(go(false), Some((String::new(), (0, 0))));
        assert_eq!(go(false), None);
        assert_eq!(go(true), Some(("aüc".into(), (3, 3))));
        // A script says something else.
        assert!(!steps.has(node(), "other", false) && steps.has(node(), "aüc", false));
    }

    #[test]
    fn carets_that_move_end_a_step() {
        let (steps, mut value) = (Steps::default(), String::new());
        change(&steps, &mut value, "insertText", (0, 0), "a");
        steps.pause(node());
        change(&steps, &mut value, "insertText", (1, 1), "b");
        assert_eq!(steps.go(node(), "ab", false), Some(("a".into(), (1, 1))));
    }
}
