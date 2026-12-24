//! Deleting what is selected, or what is beside the caret:
//! <https://w3c.github.io/editing/docs/execCommand/#deleting-the-selection>

use super::Editor;
use crate::dom::range::{self, Point};
use crate::dom::text;
use spook_dom::NodeId;

/// How the selection is deleted.
#[derive(Clone, Copy)]
pub struct Deletion {
    /// Whether the lines that it started and ended in become one.
    pub merges: bool,
    /// Whether elements in a line that lost all their contents go too.
    pub strips: bool,
    pub backward: bool,
}

pub const PLAIN: Deletion = Deletion { merges: true, strips: true, backward: false };
/// For what is put there right after.
pub const KEEPING: Deletion = Deletion { strips: false, ..PLAIN };

/// Spaces are left as they are in longer texts, and where there are more of them.
const LONGEST_TEXT: usize = 256 << 10;
const MOST_SPACES: usize = 1000;

const NBSP: char = '\u{a0}';

/// Spaces that are all seen, though each one next to another or to the end of
/// a line would not be:
/// <https://w3c.github.io/editing/docs/execCommand/#canonical-space-sequence>.
/// The order is that of other browsers.
fn canonical_spaces(count: u32, starts_line: bool, ends_line: bool) -> String {
    if count == 1 && !starts_line && !ends_line {
        return " ".to_owned();
    }
    let kept = |at: u32| at.is_multiple_of(2) || at + 1 == count && ends_line;
    (0..count).map(|at| if kept(at) { NBSP } else { ' ' }).collect()
}

impl Editor<'_, '_> {
    /// The white space at a place in a text, if spaces collapse there.
    fn space_at(&self, (node, offset): Point) -> Option<char> {
        if !self.is_text(node) {
            return None;
        }
        let unit = {
            let tree = self.tree();
            let text = tree.text(node).filter(|text| text.len() <= LONGEST_TEXT)?;
            text::slice(text, offset, 1).chars().next()?
        };
        (matches!(unit, ' ' | NBSP) && self.collapses_spaces(node)).then_some(unit)
    }

    fn is_before(&self, a: Point, b: Point) -> bool {
        range::compare(&self.tree(), a, b).is_lt()
    }

    /// Makes all spaces around a place show, or removes those that did not:
    /// <https://w3c.github.io/editing/docs/execCommand/#canonicalize-whitespace>
    pub fn canonicalize(&mut self, at: Point, fixes: bool) {
        let Some(host) = self.host_of(at.0) else { return };
        let inside =
            |editor: &Self, node: Option<NodeId>| node.filter(|node| editor.host_of(*node) == Some(host));
        let mut start = at;
        let mut steps = 0;
        loop {
            steps += 1;
            if steps > MOST_SPACES {
                return;
            }
            if let Some(child) = inside(self, self.child_before(start.0, start.1)) {
                start = (child, self.length(child));
            } else if start.1 == 0 {
                let Some(parent) = inside(self, self.parent(start.0)) else { break };
                if self.follows_line_break(start.0) {
                    break;
                }
                start = (parent, self.index(start.0));
            } else if self.space_at((start.0, start.1 - 1)).is_some() {
                start.1 -= 1;
            } else {
                break;
            }
        }
        let starts_line = start.1 == 0 && self.follows_line_break(start.0);
        let mut end = start;
        let mut count: u32 = 0;
        let mut collapses = starts_line;
        steps = 0;
        loop {
            steps += 1;
            if steps > MOST_SPACES {
                return;
            }
            if let Some(child) = inside(self, self.child(end.0, end.1)) {
                end = (child, 0);
            } else if end.1 == self.length(end.0) {
                let Some(parent) = inside(self, self.parent(end.0)) else { break };
                // Spaces before the place do not show either if nothing follows.
                if self.precedes_line_break(end.0) && !self.is_before(end, at) {
                    break;
                }
                end = (parent, self.index(end.0) + 1);
            } else if let Some(space) = self.space_at(end) {
                if fixes && collapses && space == ' ' {
                    self.replace_text(end.0, end.1, end.1 + 1, "");
                    continue;
                }
                collapses = space == ' ';
                end.1 += 1;
                count += 1;
            } else {
                break;
            }
        }
        while fixes && self.is_before(start, end) {
            if let Some(child) = inside(self, self.child_before(end.0, end.1)) {
                end = (child, self.length(child));
            } else if end.1 == 0 {
                let Some(parent) = inside(self, self.parent(end.0)) else { break };
                end = (parent, self.index(end.0));
            } else if end.1 == self.length(end.0)
                && self.space_at((end.0, end.1 - 1)) == Some(' ')
                && self.precedes_line_break(end.0)
            {
                end.1 -= 1;
                count = count.saturating_sub(1);
                self.replace_text(end.0, end.1, end.1 + 1, "");
            } else {
                break;
            }
        }
        let ends_line = end.1 == self.length(end.0) && self.precedes_line_break(end.0);
        let spaces = canonical_spaces(count, start.1 == 0 && self.follows_line_break(start.0), ends_line);
        let mut spaces = spaces.chars();
        while self.is_before(start, end) {
            if let Some(child) = self.child(start.0, start.1) {
                start = (child, 0);
            } else if !self.is_text(start.0) || start.1 == self.length(start.0) {
                let Some([_, after]) = self.around(start.0) else { break };
                start = after;
            } else {
                let Some(new) = spaces.next() else { break };
                if self.space_at(start) != Some(new) {
                    // In two steps, for ranges to stay behind it.
                    self.replace_text(start.0, start.1, start.1, new.encode_utf8(&mut [0; 4]));
                    self.replace_text(start.0, start.1 + 1, start.1 + 2, "");
                }
                start.1 += 1;
            }
        }
    }

    // Places that look the same.

    fn next_equivalent(&self, (node, offset): Point) -> Option<Point> {
        let length = self.length(node);
        if length == 0 {
            return None;
        }
        if offset == length && self.parent(node).is_some() && self.is_inline(node) {
            return self.around(node).map(|[_, after]| after);
        }
        let child = self.child(node, offset)?;
        (self.length(child) != 0 && self.is_inline(child)).then_some((child, 0))
    }

    fn previous_equivalent(&self, (node, offset): Point) -> Option<Point> {
        if self.length(node) == 0 {
            return None;
        }
        if offset == 0 && self.parent(node).is_some() && self.is_inline(node) {
            return self.around(node).map(|[before, _]| before);
        }
        let child = self.child_before(node, offset)?;
        (self.length(child) != 0 && self.is_inline(child)).then(|| (child, self.length(child)))
    }

    fn collapse(&mut self, backward: bool) {
        let (start, end) = self.ends();
        let at = if backward { end } else { start };
        self.place(at, at);
    }

    /// The block that a place is in, if lines can be merged into it.
    fn merging_block(&self, node: NodeId) -> Option<NodeId> {
        let mut block = node;
        while let Some(parent) =
            self.parent(block).filter(|p| self.is_inline(block) && self.in_same_host(block, *p))
        {
            block = parent;
        }
        let is_one = (self.is_block(block) || self.is_host(block))
            && (self.takes(block, "span") || self.is_text(block))
            && !self.is(block, &["td", "th"]);
        is_one.then_some(block)
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#delete-the-selection>
    pub fn delete_selection(&mut self, how: Deletion) {
        let (start, _) = self.ends();
        self.canonicalize(start, true);
        let (_, end) = self.ends();
        self.canonicalize(end, true);
        let (mut start, mut end) = self.ends();
        while let Some(next) = self.next_equivalent(start) {
            start = next;
        }
        while let Some(previous) = self.previous_equivalent(end) {
            end = previous;
        }
        if !self.is_before(start, end) {
            return self.collapse(how.backward);
        }
        if self.is_text(start.0)
            && start.1 == 0
            && let Some([before, _]) = self.around(start.0)
        {
            start = before;
        }
        if self.is_text(end.0)
            && end.1 == self.length(end.0)
            && let Some([_, after]) = self.around(end.0)
        {
            end = after;
        }
        self.place(start, end);
        let (start_block, end_block) = (self.merging_block(start.0), self.merging_block(end.0));
        let looks = self.record_looks();
        if start.0 == end.0 && self.is_text(start.0) && self.is_editable(start.0) {
            self.replace_text(start.0, start.1, end.1, "");
            self.canonicalize(start, false);
            self.collapse(how.backward);
            return self.restore_overrides(&looks);
        }
        if self.is_text(start.0) && self.is_editable(start.0) {
            let length = self.length(start.0);
            self.replace_text(start.0, start.1, length, "");
        }
        let doomed = self.contained_tops(self.ends(), |editor, node| {
            editor.is_editable(node) && !editor.is(node, &["thead", "tbody", "tfoot", "tr", "th", "td"])
        });
        for node in doomed {
            let Some(mut parent) = self.parent(node) else { continue };
            self.remove(node);
            let strips = how.strips || !self.tree().is_inclusive_descendant(start.0, parent);
            if strips {
                while self.is_editable(parent)
                    && self.is_inline(parent)
                    && self.length(parent) == 0
                    && let Some(outer) = self.parent(parent)
                {
                    self.remove(parent);
                    parent = outer;
                }
            }
            let block = self.block_of(parent);
            if block.is_some_and(|block| !self.has_visible_children(block)) && self.takes_changes(parent) {
                let line_break = self.create("br");
                self.append(line_break, parent);
            }
        }
        if self.is_text(end.0) && self.is_editable(end.0) {
            self.replace_text(end.0, 0, end.1, "");
        }
        let (now, _) = self.ends();
        self.canonicalize(now, false);
        let (_, now) = self.ends();
        self.canonicalize(now, false);
        if let (true, Some(first), Some(last)) = (how.merges, start_block, end_block)
            && first != last
            && self.in_same_host(first, last)
        {
            self.merge(first, last);
        } else {
            self.collapse(how.backward);
        }
        self.restore_overrides(&looks);
    }

    /// Makes the last line of one block and the first of another one be one.
    fn merge(&mut self, first: NodeId, last: NodeId) {
        if let [only] = self.children(first).as_slice()
            && self.is_collapsed_prop(*only)
        {
            self.remove(*only);
        }
        let is_break = |editor: &Self, node: Option<NodeId>| node.filter(|node| editor.is(*node, &["br"]));
        let values = if self.is_ancestor(first, last) {
            let mut reference = last;
            while let Some(parent) = self.parent(reference).filter(|parent| *parent != first) {
                reference = parent;
            }
            let at = (first, self.index(reference));
            self.place(at, at);
            let Some(child) = self.first(last) else { return self.remove_empty_block(first, last) };
            if !self.is_inline(child) {
                return;
            }
            let mut children = vec![child];
            let mut end = child;
            while !self.is(end, &["br"])
                && let Some(next) = self.next(end).filter(|next| self.is_inline(*next))
            {
                children.push(next);
                end = next;
            }
            let values = self.record_values(&children);
            while let Some(parent) = self.parent(child).filter(|parent| *parent != first) {
                self.split_parent(&children);
                if self.parent(child) == Some(parent) {
                    break;
                }
            }
            if let Some(line_break) = is_break(self, self.previous(child)).filter(|b| self.is_editable(*b)) {
                self.remove(line_break);
            }
            values
        } else if self.is_ancestor(last, first) {
            let at = (first, self.length(first));
            self.place(at, at);
            let mut reference = first;
            while let Some(parent) = self.parent(reference).filter(|parent| *parent != last) {
                reference = parent;
            }
            let next = self.next(reference);
            if next.is_some_and(|next| self.is_inline(next))
                && let Some(line_break) = is_break(self, self.last(first))
            {
                self.remove(line_break);
            }
            let mut moved = Vec::new();
            let mut next = next;
            while let Some(node) = next.filter(|node| self.is_inline(*node)) {
                moved.push(node);
                next = self.next(node).filter(|_| !self.is(node, &["br"]));
            }
            let values = self.record_values(&moved);
            for node in moved {
                self.carry(node, first, None);
            }
            values
        } else {
            let at = (first, self.length(first));
            self.place(at, at);
            if self.first(last).is_some_and(|child| self.is_inline(child))
                && let Some(line_break) = is_break(self, self.last(first))
            {
                self.remove(line_break);
            }
            let children = self.children(last);
            let values = self.record_values(&children);
            self.carry_children(last, first);
            let mut empty = last;
            while self.first(empty).is_none()
                && self.is_editable(empty)
                && let Some(parent) = self.parent(empty)
            {
                self.remove(empty);
                empty = parent;
            }
            values
        };
        self.merge_lists(first);
        self.restore_values(&values);
        if self.first(first).is_none() {
            let line_break = self.create("br");
            self.append(line_break, first);
        }
        self.trim_end(first);
    }

    fn remove_empty_block(&mut self, outer: NodeId, block: NodeId) {
        let mut block = block;
        while let Some(parent) = self
            .parent(block)
            .filter(|parent| *parent != outer && self.is_editable(block) && self.children(*parent).len() == 1)
        {
            self.remove(block);
            block = parent;
        }
        let beside = [self.previous(block), self.next(block)];
        if self.is_editable(block)
            && !self.is_inline(block)
            && beside.iter().all(|node| node.is_some_and(|node| self.is_inline(node)))
            && let Some(parent) = self.parent(block)
        {
            let (line_break, before) = (self.create("br"), self.next(block));
            self.insert(line_break, parent, before);
        }
        if self.is_editable(block) {
            self.remove(block);
        }
    }

    /// Joins lists that have nothing between them any more.
    fn merge_lists(&mut self, node: NodeId) {
        for list in self.inclusive_ancestors(node) {
            for name in ["ol", "ul"] {
                while self.is(list, &[name])
                    && self.is_editable(list)
                    && let Some(next) = self.next(list).filter(|next| self.is(*next, &[name]))
                    && self.in_same_host(list, next)
                {
                    self.carry_children(next, list);
                    self.remove(next);
                }
            }
        }
    }

    /// Where the letters or marks before or after a place are.
    fn unit_beside(&self, (node, offset): Point, forward: bool) -> Point {
        let tree = self.tree();
        let text = tree.text(node).unwrap_or_default();
        let to = if forward {
            crate::html::input::step(text, offset, true, false)
        } else {
            // Only the last mark goes.
            let before = &text[..text::byte(text, offset)];
            offset - before.chars().next_back().map_or(1, |c| c.len_utf16() as u32)
        };
        (node, to)
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-delete-command>
    pub fn delete_backward(&mut self) {
        let (start, end) = self.ends();
        if start != end {
            return self.delete_selection(PLAIN);
        }
        self.canonicalize(start, true);
        let ((mut node, mut offset), _) = self.ends();
        let hidden = |editor: &Self, node: Option<NodeId>| {
            node.filter(|node| editor.is_editable(*node) && editor.is_invisible(*node))
        };
        loop {
            let before = self.child_before(node, offset);
            if offset == 0
                && let Some(previous) = hidden(self, self.previous(node))
            {
                self.remove(previous);
            } else if let Some(child) = hidden(self, before) {
                self.remove(child);
                offset -= 1;
            } else if offset == 0 && self.is_inline(node) || self.is_invisible(node) {
                let Some([outer, _]) = self.around(node) else { break };
                (node, offset) = outer;
            } else if let Some(link) = before.filter(|n| self.is(*n, &["a"]) && self.is_editable(*n)) {
                return self.unwrap(link);
            } else if let Some(child) = before.filter(|n| {
                self.is_inline(*n)
                    && !self.is(*n, &["br", "img"])
                    && !(self.is_object(*n) && self.takes_changes(node))
            }) {
                (node, offset) = (child, self.length(child));
            } else {
                break;
            }
        }
        if self.is_text(node) && offset != 0 {
            let from = self.unit_beside((node, offset), false);
            self.place(from, (node, offset));
            return self.delete_selection(PLAIN);
        }
        let before = self.child_before(node, offset);
        if before.is_some_and(|n| self.is(n, &["br", "hr", "img"]) || self.is_object(n)) {
            self.place((node, offset - 1), (node, offset));
            return self.delete_selection(PLAIN);
        }
        if self.is_inline(node) {
            return;
        }
        if offset == 0 && self.is(node, &["li", "dt", "dd"]) && self.previous(node).is_none() {
            return self.leave_list(node);
        }
        let mut start = (node, offset);
        loop {
            if start.1 == 0 {
                let Some([outer, _]) =
                    self.around(start.0).filter(|[(parent, _), _]| self.takes_changes(*parent))
                else {
                    break;
                };
                start = outer;
            } else if let Some(child) = hidden(self, self.child_before(start.0, start.1)) {
                self.remove(child);
                start.1 -= 1;
            } else {
                break;
            }
        }
        if offset == 0 {
            let host = self.host_of(node);
            let around = self.inclusive_ancestors(node).into_iter();
            let mut around = around.take_while(|outer| Some(*outer) != host);
            if around.any(|outer| self.is_editable(outer) && self.is_indentation(outer)) {
                let range = self.block_extended(((node, 0), (node, 0)));
                for leaf in self.contained_tops(range, |e, n| e.is_editable(n) && !e.has_editable_inside(n)) {
                    self.outdent(leaf);
                }
                return;
            }
        }
        let after = self.child(start.0, start.1);
        if after.is_some_and(|node| self.is(node, &["table"])) {
            return;
        }
        let Some(before) = self.child_before(start.0, start.1) else { return };
        if self.is(before, &["table"]) {
            return self.place((start.0, start.1 - 1), start);
        }
        let is_line_end = self.is(before, &["br"])
            && self.previous(before).is_none_or(|n| self.is(n, &["br"]) || !self.is_inline(n));
        if offset == 0 && (self.is(before, &["hr"]) || is_line_end) {
            self.place((start.0, start.1 - 1), start);
            self.delete_selection(PLAIN);
            return self.place((node, offset), (node, offset));
        }
        const ITEMS: &[&str] = &["li", "dt", "dd"];
        if let Some(item) = after.filter(|item| self.is(*item, ITEMS)) {
            if self.first(item).is_some_and(|child| self.is_inline(child)) {
                let last = self.last(before).filter(|child| self.is_inline(*child));
                let count = last.map_or(0, |last| if self.is(last, &["br"]) { 1 } else { 2 });
                for _ in 0..count {
                    let line_break = self.create("br");
                    self.append(line_break, before);
                }
            }
            if self.is(before, ITEMS) {
                // What was selected is still where it was afterwards.
                let caret = self.follow();
                self.place((before, self.length(before)), (item, 0));
                self.delete_selection(PLAIN);
                return self.place(caret.start.get(), caret.end.get());
            }
        }
        while let Some(child) = self.child_before(start.0, start.1) {
            if self.is_editable(child) && self.is_invisible(child) {
                self.remove(child);
                start.1 -= 1;
            } else {
                start = (child, self.length(child));
            }
        }
        self.place(start, (node, offset));
        self.delete_selection(Deletion { backward: true, ..PLAIN });
    }

    /// Makes an item be after its list, or beside it.
    pub fn leave_list(&mut self, item: NodeId) {
        for outer in self.inclusive_ancestors(item).into_iter().skip(1) {
            self.normalize_sublists(outer);
        }
        let values = self.record_values(&[item]);
        self.split_parent(&[item]);
        self.restore_values(&values);
        self.fix_item(item);
    }

    /// An item without its list becomes a paragraph.
    pub fn fix_item(&mut self, item: NodeId) {
        let mut item = item;
        if self.is(item, &["dd", "dt"]) {
            let host = self.host_of(item);
            let around = self.inclusive_ancestors(item).into_iter().skip(1);
            let mut around = around.take_while(|outer| self.host_of(*outer) == host);
            if !around.any(|outer| self.is_allowed_in(item, outer)) {
                let name = self.separator();
                item = self.rename(item, name);
            }
        }
        self.fix_ancestors(item);
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-forwarddelete-command>
    pub fn delete_forward(&mut self) {
        let (start, end) = self.ends();
        if start != end {
            return self.delete_selection(PLAIN);
        }
        self.canonicalize(start, true);
        let ((mut node, mut offset), _) = self.ends();
        let hidden = |editor: &Self, node: Option<NodeId>| {
            node.filter(|node| editor.is_editable(*node) && editor.is_invisible(*node))
        };
        loop {
            let after = self.child(node, offset);
            let is_end = offset == self.length(node);
            if is_end && let Some(next) = hidden(self, self.next(node)) {
                self.remove(next);
            } else if let Some(child) = hidden(self, after) {
                self.remove(child);
            } else if is_end && self.is_inline(node) || self.is_invisible(node) {
                let Some([_, outer]) = self.around(node) else { break };
                (node, offset) = outer;
            } else if let Some(child) = after.filter(|n| {
                self.is_inline(*n)
                    && !self.is(*n, &["br", "img"])
                    && !self.is_collapsed_prop(*n)
                    && !(self.is_object(*n) && self.takes_changes(node))
            }) {
                (node, offset) = (child, 0);
            } else {
                break;
            }
        }
        if self.is_text(node) && offset != self.length(node) {
            let to = self.unit_beside((node, offset), true);
            self.place((node, offset), to);
            return self.delete_selection(PLAIN);
        }
        if self.is_inline(node) {
            return;
        }
        let after = self.child(node, offset);
        if after.is_some_and(|n| {
            (self.is(n, &["br", "hr", "img"]) || self.is_object(n)) && !self.is_collapsed_prop(n)
        }) {
            self.place((node, offset), (node, offset + 1));
            return self.delete_selection(PLAIN);
        }
        let mut end = (node, offset);
        if after.is_some_and(|node| self.is_collapsed_prop(node)) {
            end.1 += 1;
        }
        loop {
            if end.1 == self.length(end.0) {
                let Some([_, outer]) =
                    self.around(end.0).filter(|[(parent, _), _]| self.takes_changes(*parent))
                else {
                    break;
                };
                end = outer;
            } else if let Some(child) = hidden(self, self.child(end.0, end.1)) {
                self.remove(child);
            } else {
                break;
            }
        }
        if self.child_before(end.0, end.1).is_some_and(|node| self.is(node, &["table"])) {
            return;
        }
        let Some(next) = self.child(end.0, end.1) else { return };
        if self.is(next, &["table"]) {
            return self.place(end, (end.0, end.1 + 1));
        }
        if offset == self.length(node) && self.is(next, &["hr", "br"]) {
            self.place(end, (end.0, end.1 + 1));
            self.delete_selection(PLAIN);
            return self.place((node, offset), (node, offset));
        }
        while let Some(child) = self.child(end.0, end.1) {
            if self.is_editable(child) && self.is_invisible(child) {
                self.remove(child);
            } else {
                end = (child, 0);
            }
        }
        self.place((node, offset), end);
        self.delete_selection(PLAIN);
    }
}

#[cfg(test)]
mod tests {
    use super::canonical_spaces;

    #[test]
    fn spaces_do_not_collapse() {
        let show =
            |count, start, end| canonical_spaces(count, start, end).replace('\u{a0}', "_").replace(' ', "-");
        assert_eq!([show(0, true, true), show(1, false, false), show(1, true, false)], ["", "-", "_"]);
        assert_eq!([show(2, false, false), show(2, true, true), show(3, false, false)], ["_-", "__", "_-_"]);
        assert_eq!([show(4, false, true), show(6, false, false)], ["_-__", "_-_-_-"]);
    }
}
