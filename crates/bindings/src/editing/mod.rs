//! Editing documents: <https://w3c.github.io/editing/docs/execCommand/>, and
//! what the user types where that is allowed.

mod blocks;
mod commands;
mod delete;
mod inline;
mod insert;
mod lists;
mod moves;
mod nodes;
pub mod typing;
mod undo;

use crate::dom::range::{self, LiveRange, Point};
use crate::dom::text::length;
use crate::embedder::TextStep;
use crate::webidl::Cx;
use crate::world::World;
use inline::{Look, Override};
use spook_dom::NodeId;
use spook_js::Tracer;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use undo::{Change, History};

pub use commands::{enabled, execute, is_mixed, state, supported, value};
pub use nodes::host_of;
pub(crate) use nodes::{NO_PARAGRAPH_CHILDREN, outer_host, takes_only_text};

/// Ordinary caret movement and Selection.modify share the same editor
/// boundaries. A read-only label inside a message is a single step.
pub(crate) fn next_caret(cx: &Cx, from: Point, step: TextStep, forward: bool) -> Option<Point> {
    let to = cx.view_of(from.0).text_step(from, step, forward)?;
    let tree = cx.world.document.borrow();
    let Some(host) = outer_host(&tree, from.0) else { return Some(to) };
    if !tree.is_inclusive_descendant(to.0, host) {
        return None;
    }
    if outer_host(&tree, to.0) == Some(host) {
        return Some(to);
    }
    let fixed = std::iter::once(to.0)
        .chain(tree.ancestors(to.0))
        .take_while(|node| *node != host)
        .filter(|node| {
            let value = tree.element(*node).and_then(|element| element.attr("contenteditable"));
            value.is_some_and(|value| value.eq_ignore_ascii_case("false"))
        })
        .last()?;
    let parent = tree.parent(fixed)?;
    let index = tree.index_of(fixed);
    let near = (parent, index + u32::from(!forward));
    // Coming from the preceding line lands at the start of the label. It
    // takes another arrow to cross it, likewise from the following line.
    let at_edge = if forward { to.1 == 0 } else { tree.text(to.0).is_some_and(|s| to.1 == length(s)) };
    if at_edge && from != near && step == TextStep::Letter {
        return Some(near);
    }
    let adjacent = if forward { tree.next_sibling(fixed) } else { tree.previous_sibling(fixed) };
    if let Some(node) = adjacent
        && let Some(text) = tree.text(node)
    {
        return Some((node, if forward { 0 } else { length(text) }));
    }
    Some((parent, index + u32::from(forward)))
}

/// Elements that have no contents.
const VOID: &[&str] = &["area", "br", "col", "embed", "hr", "img", "input", "source", "track", "wbr"];

/// What a window remembers about the editing of its document.
#[derive(Default)]
pub struct State {
    history: History,
    /// Whether styles are made with `style` attributes.
    uses_css: Cell<bool>,
    /// Whether new lines are in a `<p>`, not a `<div>`.
    uses_paragraphs: Cell<bool>,
    /// How the next text will look, as long as the caret stays where it is.
    overrides: RefCell<Vec<Override>>,
    overrides_at: Cell<Option<(Point, Point)>>,
    /// Where text ends that the user typed over a part of a link. More of it
    /// belongs to the link too.
    typed_in_link: Cell<Option<Point>>,
    /// Whether an `input` event for a command is on its way.
    is_telling: Cell<bool>,
}

impl State {
    pub fn trace(&self, world: &World, tracer: &mut Tracer) {
        self.history.trace(world, tracer);
    }

    pub fn reset(&self) {
        self.history.clear();
        self.uses_css.set(false);
        self.uses_paragraphs.set(false);
        self.overrides.borrow_mut().clear();
    }
}

/// Changes a document where the selection is.
pub struct Editor<'a, 'b> {
    cx: &'a mut Cx<'b>,
    document: NodeId,
    state: Rc<State>,
    range: Rc<LiveRange>,
    /// Original anchor and focus, in selection order.
    before: (Point, Point),
    backwards: bool,
    changes: Vec<Change>,
    /// Whether the user does this, and not a script.
    is_typed: bool,
    /// The locked elements that were there when the page heard of this. Those
    /// that a listener locked are not deleted. `None` if there was no event.
    islands: Option<HashSet<NodeId>>,
}

/// Follows a place in the document while that changes.
fn follow(cx: &Cx, (start, end): (Point, Point)) -> Rc<LiveRange> {
    let range = Rc::new(LiveRange::new(start, end));
    cx.world.ranges.borrow_mut().push(Rc::downgrade(&range));
    range
}

/// Where the selection of a document starts and ends, in the order of the tree.
fn selected(cx: &mut Cx, document: NodeId) -> Option<(Point, Point)> {
    let (anchor, focus) = range::ends_of(cx, document)?;
    let tree = cx.world.document.borrow();
    Some(if range::compare(&tree, anchor, focus).is_gt() { (focus, anchor) } else { (anchor, focus) })
}

impl<'a, 'b> Editor<'a, 'b> {
    /// For a document with a window, if something is selected there.
    fn new(cx: &'a mut Cx<'b>, document: NodeId) -> Option<Self> {
        let state = cx.world.window_for(document)?.editing.clone();
        let before = range::ends_of(cx, document)?;
        let backwards = range::compare(&cx.world.document.borrow(), before.0, before.1).is_gt();
        let ordered = if backwards { (before.1, before.0) } else { before };
        let range = follow(cx, ordered);
        let mut editor = Self {
            cx,
            document,
            state,
            range,
            before,
            backwards,
            changes: Vec::new(),
            is_typed: false,
            islands: None,
        };
        // Nothing can be in some elements, though the caret can.
        let outside = |editor: &Self, point: Point| match editor.around(point.0) {
            Some([before, _]) if editor.is(point.0, VOID) => before,
            _ => point,
        };
        let ends = (outside(&editor, ordered.0), outside(&editor, ordered.1));
        if ends != ordered {
            editor.place(ends.0, ends.1);
        }
        Some(editor)
    }

    /// Where the range that is worked on starts and ends.
    fn ends(&self) -> (Point, Point) {
        (self.range.start.get(), self.range.end.get())
    }

    /// Makes the range be from one place to another.
    fn place(&mut self, start: Point, end: Point) {
        let is_reversed = range::compare(&self.tree(), start, end).is_gt();
        let (start, end) = if is_reversed { (end, start) } else { (start, end) };
        self.range.start.set(start);
        self.range.end.set(end);
    }

    /// A range that stays with what is selected now.
    fn follow(&self) -> Rc<LiveRange> {
        follow(self.cx, self.ends())
    }

    /// Whether the caret is where only text can go.
    fn is_plain_text(&self, node: NodeId) -> bool {
        nodes::takes_only_text(&self.tree(), node)
    }

    /// The name of the elements that new lines are in.
    fn separator(&self) -> &'static str {
        if self.state.uses_paragraphs.get() { "p" } else { "div" }
    }

    // How the next text will look.

    fn overrides(&self) -> Vec<Override> {
        let is_there = self.state.overrides_at.get() == Some(self.ends());
        if is_there { self.state.overrides.borrow().clone() } else { Vec::new() }
    }

    fn set_override(&mut self, new: Override) {
        let mut all = self.overrides();
        all.retain(|known| match (known, &new) {
            (Override::State(a, _), Override::State(b, _))
            | (Override::Value(a, _), Override::Value(b, _)) => a != b,
            _ => true,
        });
        all.push(new);
        self.state.overrides.replace(all);
        self.state.overrides_at.set(Some(self.ends()));
    }

    fn unset_state(&mut self, look: Look) {
        let mut all = self.overrides();
        all.retain(|known| !matches!(known, Override::State(known, _) if *known == look));
        self.state.overrides.replace(all);
    }

    fn state_override(&self, look: Look) -> Option<bool> {
        self.overrides().into_iter().find_map(|known| match known {
            Override::State(known, value) if known == look => Some(value),
            _ => None,
        })
    }

    fn value_override(&self, look: Look) -> Option<String> {
        self.overrides().into_iter().find_map(|known| match known {
            Override::Value(known, value) if known == look => value,
            _ => None,
        })
    }

    /// Selects what the range is around, and remembers what was changed.
    /// Returns whether anything was.
    fn end(mut self, kind: &'static str, host: Option<NodeId>) -> bool {
        let (start, end) = self.ends();
        let is_changed = !self.changes.is_empty();
        let list = matches!(kind, "insertOrderedList" | "insertUnorderedList");
        let after = if list && self.backwards { (end, start) } else { (start, end) };
        if let Some(host) = host {
            self.finish(kind, host, after);
        }
        let now = range::ends_of(self.cx, self.document);
        if now != Some(after) && (list || now != Some((end, start))) {
            range::with_selection(self.cx, self.document, |cx| _ = range::select(cx, after.0, after.1));
        }
        is_changed
    }
}
