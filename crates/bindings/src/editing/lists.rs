//! What Backspace and Delete do in lists. Scripted commands follow the
//! `execCommand` draft instead, which keeps the lines of joined items apart.
//!
//! The same plan is made for the target range of `beforeinput` and again for
//! the change, so that listeners hear of what is deleted and nothing else.

use super::delete::{Deletion, PLAIN};
use super::{Editor, VOID};
use crate::dom::range::Point;
use crate::dom::text;
use spook_dom::NodeId;

const LISTS: &[&str] = &["ol", "ul", "dl"];
const ITEMS: &[&str] = &["li", "dt", "dd"];

/// What is deleted, and the range that says so if it is not the usual one.
pub struct ListDeletion {
    edit: Edit,
    pub reported: Option<(Point, Point)>,
}

enum Edit {
    /// What happens outside of lists too.
    Usual,
    /// Something here cannot be changed.
    Nothing,
    /// The only item of a list is empty, so the list goes.
    Leave { list: NodeId, item: NodeId },
    /// Whole items go, and others stay.
    Remove(Vec<NodeId>),
    /// The list stays with one empty item in place of these.
    Empty { list: NodeId, items: Vec<NodeId> },
    /// The items at both ends become one. If there is nothing left of the first
    /// one, it can go instead, and the second one stays where it is.
    Join { start: Point, end: Point, stays: Option<[NodeId; 2]> },
}

impl Editor<'_, '_> {
    /// How a key deletes what is selected, or what is beside the caret, if that
    /// has to do with a list.
    pub fn plan_in_lists(&self, forward: bool) -> Option<ListDeletion> {
        let (start, end) = self.ends();
        if start != end { self.plan_selection(start, end) } else { self.plan_caret(start, forward) }
    }

    pub fn delete_in_lists(&mut self, plan: ListDeletion, forward: bool) {
        match plan.edit {
            Edit::Nothing => {}
            Edit::Usual if forward => self.delete_forward(),
            Edit::Usual => self.delete_backward(),
            Edit::Leave { list, item } => self.leave_empty_list(list, item),
            Edit::Remove(nodes) => self.remove_items(&nodes),
            Edit::Empty { list, items } => self.empty_items(list, &items),
            Edit::Join { start, end, stays } => self.join_items(start, end, stays),
        }
    }

    // Plans.

    fn plan_caret(&self, caret: Point, forward: bool) -> Option<ListDeletion> {
        let item = self.item_with_edge(caret, forward)?;
        let list = self.parent(item).filter(|list| self.is(*list, LISTS))?;
        if self.is_editable(list) && self.only_empty_item(list) == Some(item) {
            let reported = self.around(list).map(|[before, after]| (before, after));
            return Some(ListDeletion { edit: Edit::Leave { list, item }, reported });
        }
        let nothing = Some(ListDeletion { edit: Edit::Nothing, reported: Some((caret, caret)) });
        // The line break in an empty item goes with it.
        let end_of = |item: NodeId, end: Point| {
            if self.is_empty_item(item) { (item, self.length(item)) } else { end }
        };
        if forward {
            let next = self.shown_beyond(item, true)?;
            if !self.is_editable(next) {
                // An editor of its own is not locked.
                return if self.takes_changes(next) { None } else { nothing };
            }
            let (_, end) = self.edge_of(next, true)?;
            let other = self.item_of(end.0).filter(|other| !self.is_ancestor(*other, item))?;
            return match self.plan_join(caret, end, Some(item), other) {
                Some(edit) => Some(ListDeletion { edit, reported: Some((caret, end_of(other, end))) }),
                None => nothing,
            };
        }
        let is_first = self.shown_beside(item, false).is_none();
        let before = self.shown_beyond(item, false);
        let Some((reported, mut start)) = before.and_then(|before| self.edge_of(before, false)) else {
            // Without anything to join, the item is not one any more.
            if is_first {
                return Some(ListDeletion { edit: Edit::Usual, reported: Some((caret, caret)) });
            }
            return if before.is_some_and(|before| self.takes_changes(before)) { None } else { nothing };
        };
        // An empty line right before the list goes, and the list stays.
        if self.is_ancestor(reported.0, item) {
            start = reported;
        }
        match self.plan_join(start, caret, self.item_of(start.0), item) {
            Some(edit) => Some(ListDeletion { edit, reported: Some((reported, end_of(item, caret))) }),
            None => nothing,
        }
    }

    fn plan_selection(&self, start: Point, end: Point) -> Option<ListDeletion> {
        if start.0 == end.0 {
            return self.plan_selected_nodes(start, end);
        }
        let (first, last) = (self.item_of(start.0)?, self.item_of(end.0)?);
        if self.tree().is_inclusive_descendant(first, last) || self.is_ancestor(first, last) {
            return None;
        }
        let edit = self.plan_join(start, end, Some(first), last)?;
        Some(ListDeletion { edit, reported: None })
    }

    /// Lists and items that are selected as a whole.
    fn plan_selected_nodes(&self, start: Point, end: Point) -> Option<ListDeletion> {
        let node = start.0;
        if self.is_text(node) || !self.takes_changes(node) {
            return None;
        }
        let all = self.children(node);
        let nodes = all.get(start.1 as usize..end.1 as usize)?;
        let shown: Vec<NodeId> = nodes.iter().copied().filter(|node| self.is_visible(*node)).collect();
        let last = *shown.last()?;
        let plan = |edit, reported| Some(ListDeletion { edit, reported: Some(reported) });
        if shown.iter().any(|node| self.has_inert(*node)) {
            return plan(Edit::Nothing, (start, end));
        }
        if let [list] = shown[..]
            && self.is(list, LISTS)
            && self.is_editable(list)
        {
            let Some(item) = self.only_empty_item(list) else {
                let items = self.children(list).into_iter().filter(|item| self.is_visible(*item)).collect();
                return self.plan_empty(list, items);
            };
            let is_nested = self.is(node, LISTS) || self.is(node, ITEMS);
            let edit = if is_nested { Edit::Leave { list, item } } else { Edit::Usual };
            return plan(edit, (start, end));
        }
        if !self.is(node, LISTS) || !self.is_editable(node) {
            return None;
        }
        if let Some(item) = self.only_empty_item(node) {
            let [before, after] = self.around(node)?;
            return plan(Edit::Leave { list: node, item }, (before, after));
        }
        // Those that are locked stay unless the list around them is selected.
        if shown.iter().any(|node| self.has_locked(*node)) {
            return None;
        }
        let is_last = all.iter().rfind(|node| self.is_visible(**node)) == Some(&last);
        let stays = all.iter().any(|node| self.is_visible(*node) && !shown.contains(node));
        if is_last && !(stays && shown.iter().all(|node| self.is_empty_item(*node))) {
            return self.plan_empty(node, shown);
        }
        plan(Edit::Remove(nodes.to_vec()), (start, end))
    }

    fn plan_empty(&self, list: NodeId, items: Vec<NodeId>) -> Option<ListDeletion> {
        let (first, last) = (*items.first()?, *items.last()?);
        let start = self.edge_of(first, true).map(|(_, start)| start);
        let end = self.edge_of(last, false).map(|(_, end)| end);
        let start = start.or_else(|| self.around(first).map(|[before, _]| before))?;
        let end = end.or_else(|| self.around(last).map(|[_, after]| after))?;
        let is_text = self.is_text(start.0) && self.is_text(end.0);
        let edit = if is_text && !items.iter().any(|item| self.has_locked(*item)) {
            Edit::Join { start, end, stays: None }
        } else {
            Edit::Empty { list, items }
        };
        Some(ListDeletion { edit, reported: Some((start, end)) })
    }

    fn plan_join(&self, start: Point, end: Point, first: Option<NodeId>, last: NodeId) -> Option<Edit> {
        if !self.can_delete_across_blocks(start, end) {
            return None;
        }
        // An item that is deeper than one without contents does not move up, and
        // a description does not become a term.
        let stays = first.filter(|first| {
            let is_term = self.is(*first, &["dt"]) && !self.is(last, &["dt"]);
            // One that is around the other cannot go without it.
            !self.is_ancestor(*first, last)
                && (is_term || self.list_depth(last) > self.list_depth(*first))
                && (self.is_empty_item(*first) || self.is_blank((*first, 0), start))
                && !self.is_blank(end, (last, self.length(last)))
        });
        Some(Edit::Join { start, end, stays: stays.map(|first| [first, last]) })
    }

    // Changes.

    fn leave_empty_list(&mut self, list: NodeId, item: NodeId) {
        for node in self.children(list) {
            if node != item {
                self.remove(node);
            }
        }
        self.place((item, 0), (item, 0));
        let Some(outer) = self.parent(list) else { return };
        let is_all = self.children(outer).into_iter().all(|node| node == list || self.is_invisible(node));
        if !self.is(outer, ITEMS) || !is_all {
            return self.leave_list(item);
        }
        self.remove(list);
        let line_break = self.create("br");
        self.append(line_break, outer);
        let at = (outer, self.index(line_break));
        self.place(at, at);
    }

    /// Not more than the nodes themselves: the space in others stays as it is.
    fn remove_items(&mut self, nodes: &[NodeId]) {
        let Some([at, _]) = nodes.first().and_then(|node| self.around(*node)) else { return };
        for node in nodes {
            self.remove(*node);
        }
        let next = self.child(at.0, at.1).and_then(|next| self.shown_from(next));
        let edge = match next {
            Some(next) => self.edge_of(next, true),
            None => {
                let mut before = self.children(at.0).into_iter().take(at.1 as usize);
                before.rfind(|node| self.counts(*node)).and_then(|before| self.edge_of(before, false))
            }
        };
        let at = edge.map_or(at, |(_, at)| at);
        self.place(at, at);
    }

    fn empty_items(&mut self, list: NodeId, items: &[NodeId]) {
        let kept = items.iter().copied().find(|item| self.is(*item, ITEMS) && self.is_editable(*item));
        let kept = kept.unwrap_or_else(|| {
            let item = self.create(if self.is(list, &["dl"]) { "dd" } else { "li" });
            self.insert(item, list, items.first().copied());
            item
        });
        for node in self.children(kept) {
            self.remove(node);
        }
        for item in items {
            if *item != kept {
                self.remove(*item);
            }
        }
        let line_break = self.create("br");
        self.append(line_break, kept);
        self.place((kept, 0), (kept, 0));
    }

    fn join_items(&mut self, start: Point, end: Point, stays: Option<[NodeId; 2]>) {
        // The selection only moves if something is deleted.
        if !self.can_delete_across_blocks(start, end) {
            return;
        }
        self.place(start, end);
        let Some([first, last]) = stays else {
            return self.delete_selection(Deletion { by_line: true, ..PLAIN });
        };
        self.delete_selection(Deletion { merges: false, ..PLAIN });
        let mut empty = first;
        while let Some(outer) = self.parent(empty) {
            self.remove(empty);
            let is_part = self.is(outer, LISTS) || self.is(outer, ITEMS);
            if !is_part || !self.is_editable(outer) || self.has_visible_children(outer) {
                break;
            }
            empty = outer;
        }
        let at = self.edge_of(last, true).map_or((last, 0), |(_, at)| at);
        self.place(at, at);
    }

    /// Whether an item has more than one line before the first block in it. A
    /// line break that only ends the first one makes no other.
    pub(super) fn has_second_line(&self, item: NodeId) -> bool {
        let mut line = self.children(item).into_iter().take_while(|node| self.is_inline(*node));
        let end = line.find_map(|node| self.line_end_in(node));
        end.is_some_and(|(node, _)| !self.is_collapsed_break(node))
    }

    // Where things are.

    /// The nearest item around a node, in the same cell and host.
    fn item_of(&self, node: NodeId) -> Option<NodeId> {
        let around = self.inclusive_ancestors(node).into_iter();
        let mut around = around.take_while(|node| self.is_editable(*node) && !self.is(*node, &["td", "th"]));
        around.find(|node| self.is_item(*node))
    }

    fn is_item(&self, node: NodeId) -> bool {
        self.is(node, ITEMS) && self.is_block(node)
    }

    fn list_depth(&self, item: NodeId) -> usize {
        self.inclusive_ancestors(item).into_iter().filter(|node| self.is(*node, LISTS)).count()
    }

    /// The item that a caret is at the start or the end of, as far as one can
    /// see. Quotes and tables in it have edges of their own.
    fn item_with_edge(&self, caret: Point, forward: bool) -> Option<NodeId> {
        let mut item = caret.0;
        while !self.is_item(item) {
            let is_plain = self.is_plain_line_container(item) && !self.is_indentation(item);
            if !self.is_editable(item) || !(self.is_inline(item) || is_plain) {
                return None;
            }
            item = self.parent(item)?;
        }
        if !self.is_editable(item) {
            return None;
        }
        let is_edge = if self.is_empty_item(item) {
            true
        } else if forward {
            self.is_blank(caret, (item, self.length(item)))
        } else {
            self.is_blank((item, 0), caret)
        };
        is_edge.then_some(item)
    }

    /// Whether nothing shows between two places.
    fn is_blank(&self, from: Point, to: Point) -> bool {
        let is_space = |node: NodeId, start: u32, end: u32| {
            if !self.is_text(node) {
                return true;
            }
            let part = text::slice(&self.text(node), start, end.saturating_sub(start));
            part.is_empty() || self.collapses_spaces(node) && part.chars().all(|c| c.is_ascii_whitespace())
        };
        if from.0 == to.0 && self.is_text(from.0) {
            return is_space(from.0, from.1, to.1);
        }
        is_space(from.0, from.1, self.length(from.0))
            && is_space(to.0, 0, to.1)
            && !self.contained(from, to).into_iter().any(|node| self.is_visible(node))
    }

    fn is_empty_item(&self, item: NodeId) -> bool {
        self.is(item, ITEMS)
            && self.is_editable(item)
            && self.children(item).into_iter().all(|n| self.is_invisible(n) || self.is_collapsed_prop(n))
    }

    /// The item of a list that has nothing else, if that is empty.
    fn only_empty_item(&self, list: NodeId) -> Option<NodeId> {
        let shown: Vec<NodeId> = self.children(list).into_iter().filter(|node| self.counts(*node)).collect();
        let [item] = shown[..] else { return None };
        self.is_empty_item(item).then_some(item)
    }

    /// Whether a node takes part in where lines are.
    fn counts(&self, node: NodeId) -> bool {
        self.is_visible(node) || self.is(node, &["br"])
    }

    fn shown_from(&self, node: NodeId) -> Option<NodeId> {
        std::iter::successors(Some(node), |node| self.next(*node)).find(|node| self.counts(*node))
    }

    fn shown_beside(&self, node: NodeId, forward: bool) -> Option<NodeId> {
        let beside = |node: NodeId| if forward { self.next(node) } else { self.previous(node) };
        std::iter::successors(beside(node), |node| beside(*node)).find(|node| self.counts(*node))
    }

    /// What comes after an item or before it, in its list or outside of that.
    fn shown_beyond(&self, item: NodeId, forward: bool) -> Option<NodeId> {
        let mut node = item;
        loop {
            if let Some(beside) = self.shown_beside(node, forward) {
                return Some(beside);
            }
            node = self.parent(node).filter(|outer| self.is_editable(*outer))?;
            let goes_on = self.is(node, LISTS)
                || self.is(node, ITEMS)
                || self.is_inline(node)
                || self.is_plain_line_container(node) && !self.is_indentation(node);
            if !goes_on {
                return None;
            }
        }
    }

    /// Where the contents of a node start or end. The first place is for events,
    /// and is before a line break that has no line after it. The second one is
    /// for the change, where such a line break still ends an empty line.
    fn edge_of(&self, node: NodeId, forward: bool) -> Option<(Point, Point)> {
        let mut node = node;
        loop {
            if self.is_text(node) {
                let at = (node, if forward { 0 } else { self.length(node) });
                return Some((at, at));
            }
            if self.is(node, &["br"]) {
                let [before, after] = self.around(node)?;
                let is_before = forward || self.is_extraneous_break(node);
                return Some((before, if is_before { before } else { after }));
            }
            if !self.is_editable(node) || self.is_object(node) || self.is(node, VOID) {
                let [before, after] = self.around(node).filter(|_| self.is_inline(node))?;
                let at = if forward { before } else { after };
                return Some((at, at));
            }
            if self.is(node, &["table"]) {
                return None;
            }
            let children = self.children(node);
            let mut shown = children.into_iter().filter(|child| self.counts(*child));
            let Some(child) = (if forward { shown.next() } else { shown.next_back() }) else {
                let at = (node, if forward { 0 } else { self.length(node) });
                return Some((at, at));
            };
            node = child;
        }
    }

    // What cannot be changed.

    fn has_locked(&self, node: NodeId) -> bool {
        let is_locked = |node: NodeId| self.is_element(node) && self.host_of(node).is_none();
        is_locked(node) || self.tree().descendants(node).any(is_locked)
    }

    fn has_inert(&self, node: NodeId) -> bool {
        let tree = self.tree();
        tree.is_inert(node) || tree.descendants(node).any(|node| tree.is_inert(node))
    }
}
