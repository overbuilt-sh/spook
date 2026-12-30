//! Nested scroll positions belonging to live session history entries. Node
//! handles are generational and never leave the view that owns them.

use super::{MAX_STEPS, View};
use spook_dom::{Document, NodeId};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

const MAX_BOXES: usize = 64;
const MAX_CANDIDATES: usize = 1024;
type Positions = Vec<(NodeId, [f32; 2])>;

#[derive(Default)]
pub(super) struct History {
    current: String,
    saved: VecDeque<(String, Positions)>,
    pending: Option<Pending>,
    /// While rebuilding a discarded document, requests can precede matching
    /// its old boxes. If too many boxes move, skip restoration altogether.
    touched: Option<HashSet<NodeId>>,
}

struct Pending {
    /// Once an axis reaches its destination, layout can anchor it normally
    /// even while the other axis is still waiting for content.
    boxes: Vec<(NodeId, [Option<f32>; 2])>,
    until: Instant,
    layout: Option<u64>,
}

impl History {
    pub(super) fn requested(&mut self, node: NodeId) {
        if let Some(pending) = &mut self.pending {
            pending.boxes.retain(|(id, _)| *id != node);
        }
        if let Some(touched) = &mut self.touched
            && touched.len() < MAX_BOXES
        {
            touched.insert(node);
        }
    }
}

fn eligible(document: &Document, root: NodeId, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    !spook_dom::forms::is_listed(element)
        && !document.is_content_editable(node)
        && !element.attr("autocomplete").is_some_and(|v| v.trim().eq_ignore_ascii_case("off"))
        && document.root_of(node) == root
}

impl View {
    pub(crate) fn is_current_entry(&self, id: &str) -> bool {
        self.nested.borrow().current == id
    }

    pub(crate) fn set_box_entry(&self, id: &str) {
        let mut history = self.nested.borrow_mut();
        if history.current != id {
            if !history.current.is_empty() {
                history.touched = None;
            }
            history.current = id.to_owned();
            history.pending = None;
        }
    }

    pub(crate) fn save_boxes(&self) {
        let mut history = self.nested.borrow_mut();
        history.pending = None;
        let id = history.current.clone();
        if id.is_empty() {
            return;
        }
        history.saved.retain(|(key, _)| *key != id);
        let mut boxes = self.scrolled_boxes();
        // Include boxes at the origin, even if this entry never moved them.
        // Reuse the last layout; pushState must not force a layout.
        if let Some(laid) = self.laid.borrow().as_ref() {
            let document = self.document.borrow();
            for mover in laid.movers.movers.iter().take(MAX_CANDIDATES) {
                if boxes.len() == MAX_BOXES {
                    break;
                }
                if let Some(node) = mover.node
                    && mover.scroller().is_some()
                    && self.offset(Some(node)) == [0.0; 2]
                    && eligible(&document, self.root, node)
                {
                    boxes.push((node, [0.0; 2]));
                }
            }
        }
        if !boxes.is_empty() {
            if history.saved.len() == MAX_STEPS {
                history.saved.pop_front();
            }
            history.saved.push_back((id, boxes));
        }
    }

    pub(crate) fn scrolled_boxes(&self) -> Positions {
        let document = self.document.borrow();
        self.offsets
            .borrow()
            .iter()
            .take(MAX_CANDIDATES)
            .filter(|(node, to)| **to != [0.0; 2] && eligible(&document, self.root, **node))
            .take(MAX_BOXES)
            .map(|(node, to)| (*node, *to))
            .collect()
    }

    /// Arm before popstate so even a no-op scroll in the handler wins.
    pub(crate) fn begin_box_restore(&self) {
        let mut history = self.nested.borrow_mut();
        let Some(index) = history.saved.iter().position(|(id, _)| *id == history.current) else { return };
        if let Some((_, boxes)) = history.saved.remove(index) {
            let until = Instant::now() + Duration::from_secs(1);
            let boxes = boxes.into_iter().map(|(node, to)| (node, to.map(Some))).collect();
            history.pending = Some(Pending { boxes, until, layout: None });
        }
    }

    pub(crate) fn restore_boxes(&self, automatic: bool) {
        let Some(mut pending) = self.nested.borrow_mut().pending.take() else { return };
        if !automatic || pending.boxes.is_empty() || Instant::now() >= pending.until {
            return;
        }
        let laid = self.ranged();
        if pending.layout != Some(laid.number) {
            pending.layout = Some(laid.number);
            pending.boxes.retain_mut(|(node, axes)| {
                let node = *node;
                if !eligible(&self.document.borrow(), self.root, node) {
                    return false;
                }
                if !laid.movers.scrolls(node) {
                    return true;
                }
                let current = self.offset(Some(node));
                let to = [0, 1].map(|axis| axes[axis].unwrap_or(current[axis]));
                if current != to {
                    self.scroll_target(Some(node), to, false);
                }
                let reached = self.offset(Some(node));
                for axis in 0..2 {
                    if reached[axis] == to[axis] {
                        axes[axis] = None;
                    }
                }
                axes.iter().any(Option::is_some)
            });
        }
        if !pending.boxes.is_empty() {
            self.nested.borrow_mut().pending = Some(pending);
        }
    }

    pub(crate) fn watch_box_requests(&self, watch: bool) {
        self.nested.borrow_mut().touched = watch.then(HashSet::new);
    }

    pub(crate) fn may_restore_box(&self, node: NodeId) -> bool {
        eligible(&self.document.borrow(), self.root, node)
            && self
                .nested
                .borrow()
                .touched
                .as_ref()
                .is_some_and(|touched| touched.len() < MAX_BOXES && !touched.contains(&node))
    }
}
