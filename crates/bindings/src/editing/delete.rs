//! Deleting what is selected, or what is beside the caret:
//! <https://w3c.github.io/editing/docs/execCommand/#deleting-the-selection>

use super::Editor;
use crate::dom::mutation;
use crate::dom::range::{self, Point};
use crate::dom::text;
use icu_properties::{CodePointSetData, props::Emoji};
use spook_css::Longhand;
use spook_dom::NodeId;
use unicode_segmentation::UnicodeSegmentation;

/// How the selection is deleted.
#[derive(Clone, Copy)]
pub struct Deletion {
    /// Whether the lines that it started and ended in become one.
    pub merges: bool,
    /// Whether elements in a line that lost all their contents go too.
    pub strips: bool,
    pub backward: bool,
    /// Whether only the first line of an item joins another one, and lists that
    /// are beside each other stay apart.
    pub by_line: bool,
}

pub const PLAIN: Deletion = Deletion { merges: true, strips: true, backward: false, by_line: false };
/// For what is put there right after.
pub const KEEPING: Deletion = Deletion { strips: false, ..PLAIN };

/// Spaces are left as they are in longer texts, and where there are more of them.
const LONGEST_TEXT: usize = 256 << 10;
const MOST_SPACES: usize = 1000;

const NBSP: char = '\u{a0}';

/// Backspace can remove the last mark of a letter in an editable document.
/// A joined emoji, flag or keycap is a single deletion. Scripted `delete`
/// continues to remove one code point.
pub(super) fn backspace(value: &str, offset: u32, typed: bool) -> u32 {
    let before = &value[..text::byte(value, offset)];
    let Some(last) = before.chars().next_back() else { return 0 };
    if typed && !last.is_ascii() {
        let cluster = before.graphemes(true).next_back().unwrap_or_default();
        let emoji = |c: char| !c.is_ascii() && CodePointSetData::new::<Emoji>().contains(c);
        if last == '\u{20e3}' || cluster.starts_with(emoji) {
            return offset.saturating_sub(text::length(cluster));
        }
    }
    offset.saturating_sub(last.len_utf16() as u32)
}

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
    pub(super) fn space_at(&self, (node, offset): Point) -> Option<char> {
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

    /// Whether the text can be split at a place with all spaces there as they
    /// are, since those next to it always show.
    pub(super) fn is_in_kept_spaces(&self, (node, offset): Point) -> bool {
        self.is_text(node)
            && offset != 0
            && offset < self.length(node)
            && [offset - 1, offset].iter().all(|at| self.space_at((node, *at)) != Some(' '))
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
        self.is_open(child).then_some((child, 0))
    }

    fn previous_equivalent(&self, (node, offset): Point) -> Option<Point> {
        if self.length(node) == 0 {
            return None;
        }
        if offset == 0 && self.parent(node).is_some() && self.is_inline(node) {
            return self.around(node).map(|[before, _]| before);
        }
        let child = self.child_before(node, offset)?;
        self.is_open(child).then(|| (child, self.length(child)))
    }

    /// Whether what a node starts with looks like it is where the node is.
    fn is_open(&self, node: NodeId) -> bool {
        self.length(node) != 0 && self.is_inline(node) && !self.is_object(node)
    }

    fn collapse(&mut self, backward: bool) {
        let (start, end) = self.ends();
        let is_open = |point: Point| self.takes_changes(point.0);
        let at = if (backward || !is_open(start)) && is_open(end) { end } else { start };
        self.place(at, at);
        self.keep_line_of_host();
    }

    /// Gives an editing host in a line that is empty now a line break, if it is
    /// all that is in the line. Nobody could write in it otherwise.
    fn keep_line_of_host(&mut self) {
        let (at, _) = self.ends();
        let Some(host) = self.host_of(at.0).filter(|host| self.is_inline(*host)) else { return };
        if self.has_visible_children(host) || !self.takes(host, "br") || !self.ends_line(host) {
            return;
        }
        let mut outer = host;
        while self.starts_line(outer) {
            match self.parent(outer).filter(|parent| self.is_element(*parent)) {
                Some(parent) if self.is_inline(parent) => outer = parent,
                _ => {
                    let line_break = self.create("br");
                    self.append(line_break, host);
                    break;
                }
            }
        }
    }

    /// Gives the last line of a block a line break of its own if it is empty
    /// now, as the one before it only ends the line before.
    fn keep_last_line(&mut self) {
        let ((node, offset), _) = self.ends();
        let is_after_break = self.child_before(node, offset).is_some_and(|before| self.is(before, &["br"]));
        if is_after_break && offset == self.length(node) && self.is_block(node) && self.takes_changes(node) {
            let line_break = self.create("br");
            self.append(line_break, node);
            self.place((node, offset), (node, offset));
        }
    }

    /// The block that a place is in, if lines can be merged into it.
    pub(super) fn merging_block(&self, node: NodeId) -> Option<NodeId> {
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
        let (start, end) = self.ends();
        if start != end || !self.is_in_kept_spaces(start) {
            self.canonicalize(start, true);
            let (_, end) = self.ends();
            self.canonicalize(end, true);
        }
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
            self.keep_last_line();
            return self.restore_overrides(&looks);
        }
        if self.is_text(start.0) && self.is_editable(start.0) {
            let length = self.length(start.0);
            self.replace_text(start.0, start.1, length, "");
        }
        let doomed = self.contained_tops(self.ends(), |editor, node| {
            editor.is_island(node)
                || editor.is_editable(node)
                    && !editor.is(node, &["thead", "tbody", "tfoot", "tr", "th", "td"])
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
            self.merge(first, last, how.by_line);
        } else {
            self.collapse(how.backward);
            self.keep_last_line();
        }
        self.restore_overrides(&looks);
    }

    /// Makes the last line of one block and the first of another one be one.
    fn merge(&mut self, first: NodeId, last: NodeId, by_line: bool) {
        if let [only] = self.children(first).as_slice()
            && self.is_collapsed_prop(*only)
        {
            self.remove(*only);
        }
        let is_break = |editor: &Self, node: Option<NodeId>| node.filter(|node| editor.is(*node, &["br"]));
        let looks: Vec<(NodeId, String)>;
        let is_default = self.has_default_spaces(first) || self.has_default_spaces(last);
        let values = if self.is_ancestor(first, last) {
            let mut reference = last;
            while let Some(parent) = self.parent(reference).filter(|parent| *parent != first) {
                reference = parent;
            }
            // An empty line before a block is not one to go on in.
            if self.starts_line(reference) {
                let inner = self.first_inside(last);
                return self.place((inner, 0), (inner, 0));
            }
            let at = (first, self.index(reference));
            self.place(at, at);
            let Some(child) = self.first(last) else { return self.remove_empty_block(first, last) };
            if !self.is_inline(child) {
                return;
            }
            let children = self.take_line(child, last);
            let Some(child) = children.first().copied() else { return self.remove_empty_block(first, last) };
            looks = self.record_spaces(&children);
            let values = self.record_values(&children);
            // Splitting both wrappers restores a break after the list.
            // When the entire remaining item joins the preceding text,
            // the following inline run belongs on that same line too.
            if self.is(reference, &["ul", "ol"])
                && self.is(last, &["li"])
                && self.first(reference) == Some(last)
                && self.last(reference) == Some(last)
                && children == self.children(last)
                && self.is_editable(reference)
                && self.is_editable(last)
            {
                if let Some(tail) = self.next(reference)
                    && self.is_text(tail)
                    && self.is_editable(tail)
                    && !self.tree().is_inert(tail)
                {
                    if let Some(text) = self.last(last).filter(|n| self.is_text(*n)) {
                        self.canonicalize((text, self.length(text)), true);
                    }
                    self.canonicalize((tail, 0), true);
                }
                for node in children {
                    self.carry(node, first, Some(reference));
                }
                self.remove(reference);
            } else {
                while let Some(parent) = self.parent(child).filter(|parent| *parent != first) {
                    self.split_parent(&children);
                    if self.parent(child) == Some(parent) {
                        break;
                    }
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
            let moved = next.map(|next| self.take_line(next, last)).unwrap_or_default();
            looks = self.record_spaces(&moved);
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
            // A list in an item stays as deep as it is.
            let is_whole = self.is(last, &["li", "dt", "dd"])
                && !(by_line
                    && (self.has_second_line(last)
                        || self.parent(first) != self.parent(last)
                            && self.children(last).into_iter().any(|child| self.is_block(child))));
            let children = match self.first(last).filter(|child| self.is_inline(*child)) {
                // Other browsers only move its first line, but items as a whole.
                Some(child) if !is_whole => self.take_line(child, last),
                _ => self.children(last),
            };
            looks = self.record_spaces(&children);
            let values = self.record_values(&children);
            for child in children {
                self.carry(child, first, None);
            }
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
        if !by_line {
            self.merge_lists(first);
        }
        self.restore_values(&values);
        if !is_default {
            self.restore_spaces(&looks, first);
        }
        if self.first(first).is_none() {
            let line_break = self.create("br");
            self.append(line_break, first);
        }
        self.trim_end(first);
    }

    /// Whether nothing is in the line before a node.
    pub fn starts_line(&self, node: NodeId) -> bool {
        let mut before = self.previous(node);
        while let Some(current) = before {
            before = if self.is_block(current) || self.is(current, &["br"]) {
                return true;
            } else if self.is_text(current) && self.keeps_lines(current) && self.length(current) != 0 {
                return self.text(current).ends_with('\n');
            } else if self.is_object(current) || self.is_text(current) && self.is_visible(current) {
                return false;
            } else {
                // Elements end with what is last in them.
                self.last(current).or_else(|| {
                    let mut outer = current;
                    while self.previous(outer).is_none()
                        && let Some(parent) = self.parent(outer).filter(|p| Some(*p) != self.parent(node))
                    {
                        outer = parent;
                    }
                    self.previous(outer)
                })
            };
        }
        true
    }

    /// The nodes of the line that starts with a child of a block. What comes
    /// after its end is left behind, and the line break is removed.
    fn take_line(&mut self, first: NodeId, block: NodeId) -> Vec<NodeId> {
        let from = self.index(first) as usize;
        let mut to = from;
        let mut next = Some(first);
        while let Some(node) = next.filter(|node| self.is_inline(*node)) {
            if let Some(end) = self.line_end_in(node) {
                to = self.cut_line(end, block) as usize;
                break;
            }
            to += 1;
            next = self.next(node);
        }
        self.children(block).into_iter().take(to).skip(from).collect()
    }

    /// The first `<br>` in a node, or the first line break in its text that
    /// shows as one.
    pub(super) fn line_end_in(&self, node: NodeId) -> Option<Point> {
        let all: Vec<NodeId> = {
            let tree = self.tree();
            std::iter::once(node).chain(tree.descendants(node)).collect()
        };
        all.into_iter().filter(|node| self.is_editable(*node)).find_map(|node| {
            if self.is(node, &["br"]) {
                return Some((node, 0));
            }
            let before = {
                let tree = self.tree();
                let text = tree.text(node)?;
                text::length(&text[..text.find('\n')?])
            };
            self.keeps_lines(node).then_some((node, before))
        })
    }

    /// Removes a line break, and cuts the elements around it in two up to a
    /// block. Returns which child of the block is the first after it.
    fn cut_line(&mut self, (node, offset): Point, block: NodeId) -> u32 {
        let Some([before, after]) = self.around(node) else { return 0 };
        let at = if !self.is_text(node) {
            self.remove(node);
            before
        } else if offset == 0 {
            self.replace_text(node, 0, 1, "");
            if self.length(node) == 0 {
                self.remove(node);
            }
            before
        } else {
            if offset + 1 == self.length(node) {
                self.replace_text(node, offset, offset + 1, "");
            } else {
                let rest = self.split_text(node, offset);
                self.replace_text(rest, 0, 1, "");
            }
            after
        };
        self.split_up_to(at, block).1
    }

    /// Cuts the elements around a place in two up to an ancestor, and returns
    /// where in that the place is then. Those that are empty go.
    pub fn split_up_to(&mut self, mut at: Point, outer: NodeId) -> Point {
        while at.0 != outer {
            let (element, index) = at;
            let Some([before, after]) = self.around(element) else { break };
            at = if self.length(element) == 0 {
                self.remove(element);
                before
            } else if index == 0 {
                before
            } else if index == self.length(element) {
                after
            } else {
                let Some(copy) = mutation::clone(self.cx, element, element, false) else { break };
                self.set_attribute(element, "id", None);
                self.insert(copy, before.0, Some(element));
                for child in self.children(element).into_iter().take(index as usize) {
                    self.carry(child, copy, None);
                }
                after
            };
        }
        at
    }

    /// Whether what happens to white space in a block is only so because it
    /// is a `<pre>`. Other browsers do not keep that when lines move.
    fn has_default_spaces(&self, block: NodeId) -> bool {
        let spaces = self.style(block, "white-space");
        let around = self.inclusive_ancestors(block).into_iter();
        let source = around.take_while(|node| self.style(*node, "white-space") == spaces).last();
        source.is_some_and(|source| {
            self.is(source, &["pre", "listing", "xmp", "plaintext"])
                && self.own_style(source, "white-space").is_none()
                && !self.page_sets_spaces(source)
        })
    }

    fn page_sets_spaces(&self, element: NodeId) -> bool {
        self.cx.view_of(element).is_set_by_page(element, Longhand::WhiteSpaceCollapse)
    }

    fn spaces_of(&self, node: NodeId) -> Option<String> {
        let element = if self.is_element(node) { node } else { self.parent(node)? };
        self.style(element, "white-space")
    }

    /// What happens to white space in some nodes, for `restore_spaces`.
    fn record_spaces(&self, nodes: &[NodeId]) -> Vec<(NodeId, String)> {
        nodes.iter().filter_map(|node| Some((*node, self.spaces_of(*node)?))).collect()
    }

    /// Makes white space in nodes that moved into a block do what it did before.
    /// Those with a style from a rule of the page get their own as well, as in
    /// other browsers, for that may not apply once the text is somewhere else.
    fn restore_spaces(&mut self, spaces: &[(NodeId, String)], block: NodeId) {
        let (start, end) = self.ends();
        let around = self.spaces_of(block);
        for (node, old) in spaces {
            let has_text = self.is_text(*node) || self.first(*node).is_some();
            if !has_text || self.is_object(*node) {
                continue;
            }
            let is_same = self.spaces_of(*node).as_ref() == Some(old);
            let is_from_page = around.as_ref() != Some(old)
                && self.is_element(*node)
                && self.own_style(*node, "white-space").is_none()
                && self.page_sets_spaces(*node);
            if is_same && !is_from_page {
                continue;
            }
            let mut styled = *node;
            if self.is_text(*node) {
                let Some(parent) = self.parent(*node) else { continue };
                styled = self.create("span");
                self.insert(styled, parent, Some(*node));
                self.carry(*node, styled, None);
            }
            self.set_style(styled, "white-space", Some(old));
        }
        // What is typed next belongs to the line before.
        self.place(start, end);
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
            backspace(text, offset, self.is_typed)
        };
        (node, to)
    }

    // A final preserved newline and its caret placeholder represent one
    // break. Handle them together before generic deletion trims invisible
    // siblings or moves a text endpoint out to its parent.
    fn delete_plain_newline(&mut self, (node, offset): Point, forward: bool) -> bool {
        let (text, at) = if self.is_text(node) {
            (node, offset)
        } else {
            let Some(before) = self.child_before(node, offset).filter(|n| self.is_text(*n)) else {
                return false;
            };
            (before, self.length(before))
        };
        let Some(br) = self.next(text).filter(|n| self.is(*n, &["br"])) else { return false };
        if !self.is_plain_text(text)
            || !self.keeps_lines(text)
            || !self.is_collapsed_break(br)
            || !self.in_same_host(node, text)
            || !self.is_editable(text)
        {
            return false;
        }
        let value = self.text(text);
        let Some(rest) = value.strip_suffix('\n') else { return false };
        let from = text::length(rest);
        // A beforeinput listener can lock the placeholder independently
        // of the text. Do not fall through to generic deletion in that case.
        if (at == from + 1 || forward && at == from)
            && (!self.is_editable(br) || self.tree().is_inert(br) || !self.in_same_host(text, br))
        {
            return true;
        }
        if forward && at == from + 1 {
            // Do not consume the placeholder or empty inline nodes at the
            // end of the host. A following block can still be joined.
            let Some(host) = self.host_of(text) else { return false };
            let tree = self.tree();
            let mut next = tree.next_outside(br);
            while let Some(n) = next.filter(|n| tree.is_inclusive_descendant(*n, host)) {
                if self.is_visible(n) {
                    return false;
                }
                next = tree.next_outside(n);
            }
            return true;
        }
        if at != from + u32::from(!forward) {
            return false;
        }
        self.replace_text(text, from, from + 1, "");
        if !rest.ends_with('\n') && !(rest.is_empty() && self.starts_line(text)) {
            self.remove(br);
        }
        self.place((text, from), (text, from));
        true
    }

    // Joining blocks also moves unselected content from the final block.
    // Check it before trimming either endpoint or removing selected nodes.
    pub(super) fn can_delete_across_blocks(&self, start: Point, end: Point) -> bool {
        let tree = self.tree();
        let Some(host) = super::nodes::outer_host(&tree, start.0) else { return false };
        if tree.is_inert(start.0)
            || tree.is_inert(end.0)
            || super::nodes::outer_host(&tree, end.0) != Some(host)
        {
            return false;
        }
        if let (Some(first), Some(last)) = (self.merging_block(start.0), self.merging_block(end.0))
            && first != last
        {
            // Mentions and the like go or move with the line that they are in.
            let locked = |n| {
                tree.element(n).is_some()
                    && (tree.is_inert(n) || super::nodes::outer_host(&tree, n) != Some(host))
                    && !self.is_in_island(n)
            };
            if self.contained(start, end).into_iter().any(locked) {
                return false;
            }
            if self.is_ancestor(last, first) {
                let mut outer = first;
                while let Some(parent) = self.parent(outer).filter(|p| *p != last) {
                    outer = parent;
                }
                let mut next = self.next(outer);
                while let Some(node) = next.filter(|n| self.is_inline(*n)) {
                    if locked(node) || tree.descendants(node).any(locked) {
                        return false;
                    }
                    next = self.next(node);
                }
            } else if tree.descendants(last).any(locked) {
                return false;
            }
        }
        true
    }

    // A caret at a block edge also deletes a range. Validate it before
    // replacing the live selection so a rejected join leaves the caret alone.
    fn delete_across_blocks(&mut self, start: Point, end: Point, how: Deletion) {
        if self.can_delete_across_blocks(start, end) {
            if self.ends() != (start, end) {
                self.place(start, end);
            }
            self.delete_selection(how);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-delete-command>
    /// The range around a locked element that a caret is right beside, which
    /// is what the next deletion takes.
    pub fn island_beside(&self, (mut node, mut offset): Point, forward: bool) -> Option<(Point, Point)> {
        loop {
            if offset == if forward { self.length(node) } else { 0 } {
                if self.is_host(node) || !self.is_inline(node) {
                    return None;
                }
                let [before, after] = self.around(node)?;
                (node, offset) = if forward { after } else { before };
                continue;
            }
            let child = if forward { self.child(node, offset) } else { self.child_before(node, offset) }?;
            if self.is_object(child) {
                return self.around(child).filter(|_| self.is_island(child)).map(|[from, to]| (from, to));
            }
            if !self.is_inline(child) || self.is(child, &["br", "img"]) {
                return None;
            }
            (node, offset) = (child, if forward { 0 } else { self.length(child) });
        }
    }

    /// Where a locked element that a node is in starts or ends, if it is in a
    /// line of a host. Steps to another line can end up inside of it.
    pub fn edge_of_island(&self, node: NodeId, host: NodeId, starts: bool) -> Option<Point> {
        let around = self.inclusive_ancestors(node).into_iter().take_while(|outer| *outer != host);
        let island = around.filter(|outer| self.is_object(*outer) && self.is_island(*outer)).last()?;
        self.around(island).map(|[before, after]| if starts { before } else { after })
    }

    pub fn delete_backward(&mut self) {
        let (start, end) = self.ends();
        if start != end {
            return self.delete_across_blocks(start, end, PLAIN);
        }
        if self.delete_plain_newline(start, false) {
            return;
        }
        self.canonicalize(start, true);
        let ((mut node, mut offset), _) = self.ends();
        let hidden = |editor: &Self, node: Option<NodeId>| {
            node.filter(|node| editor.is_editable(*node) && editor.is_invisible(*node))
        };
        loop {
            let before = self.child_before(node, offset);
            // Walking out of an inline editor would put the caret in a
            // neighboring label, or delete text in a different editor.
            if offset == 0 && self.is_host(node) && self.is_inline(node) {
                return;
            }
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
            } else if self.is_object(child) && self.is_island(child) {
                break;
            } else {
                start = (child, self.length(child));
            }
        }
        self.delete_across_blocks(start, (node, offset), Deletion { backward: true, ..PLAIN });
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
            return self.delete_across_blocks(start, end, PLAIN);
        }
        if self.delete_plain_newline(start, true) {
            return;
        }
        self.canonicalize(start, true);
        let ((mut node, mut offset), _) = self.ends();
        let hidden = |editor: &Self, node: Option<NodeId>| {
            node.filter(|node| editor.is_editable(*node) && editor.is_invisible(*node))
        };
        loop {
            let after = self.child(node, offset);
            let is_end = offset == self.length(node);
            if is_end && self.is_host(node) && self.is_inline(node) {
                return;
            }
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
            } else if self.is_object(child) && self.is_island(child) {
                break;
            } else {
                end = (child, 0);
            }
        }
        self.delete_across_blocks((node, offset), end, PLAIN);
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
