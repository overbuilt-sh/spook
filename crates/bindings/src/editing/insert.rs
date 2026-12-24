//! Commands that put something where the caret is.

use super::Editor;
use super::delete::{KEEPING, PLAIN};
use super::inline::{Look, Override};
use super::nodes::HEADINGS;
use crate::dom::mutation;
use crate::dom::range::Point;
use crate::dom::text;
use spook_dom::{NodeData, NodeId};

impl Editor<'_, '_> {
    /// Puts a node where the range starts, which ends after it then:
    /// <https://dom.spec.whatwg.org/#concept-range-insert>
    pub fn insert_here(&mut self, node: NodeId) {
        let ((mut container, mut offset), _) = self.ends();
        if self.is_text(container) {
            let Some([before, after]) = self.around(container) else { return };
            (container, offset) = if offset == 0 {
                before
            } else {
                if offset < self.length(container) {
                    self.split_text(container, offset);
                }
                after
            };
        }
        let before = self.child(container, offset);
        self.insert(node, container, before);
        self.place((container, offset), (container, offset + 1));
    }

    fn caret_after(&mut self, node: NodeId) {
        if let Some([_, after]) = self.around(node) {
            self.place(after, after);
        }
    }

    /// Moves a caret at the start or the end of a text to its outside.
    fn leave_text(&mut self) {
        let ((node, offset), _) = self.ends();
        if !self.is_text(node) {
            return;
        }
        if let Some([before, after]) = self.around(node) {
            if offset == 0 {
                self.place(before, before);
            } else if offset == self.length(node) {
                self.place(after, after);
            }
        }
    }

    fn can_insert(&self) -> bool {
        self.takes_changes(self.ends().0.0)
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command>
    pub fn insert_text(&mut self, value: &str) {
        let (start, end) = self.ends();
        if start == end {
            if self.is_typed {
                self.leave_link();
            }
        } else {
            self.delete_selection(KEEPING);
        }
        // What has neither lines nor spaces can go in at once.
        let mut rest = value;
        while let Some(first) = rest.chars().next() {
            if !self.can_insert() {
                return;
            }
            let is_single = |c: char| matches!(c, '\n' | ' ' | '\u{a0}');
            let end =
                if is_single(first) { first.len_utf8() } else { rest.find(is_single).unwrap_or(rest.len()) };
            let (part, after) = rest.split_at(end);
            rest = after;
            if part == "\n" { self.insert_paragraph() } else { self.insert_part(part) }
        }
    }

    /// Text that is typed at either end of a link is not part of it.
    fn leave_link(&mut self) {
        let ((node, offset), _) = self.ends();
        let link = self.inclusive_ancestors(node).into_iter().find(|outer| self.is(*outer, &["a"]));
        let Some(link) =
            link.filter(|link| self.is_editable(*link) && self.attribute(*link, "href").is_some())
        else {
            return;
        };
        let (mut current, mut starts, mut ends) = (node, offset == 0, offset == self.length(node));
        while current != link {
            starts &= self.previous(current).is_none();
            ends &= self.next(current).is_none();
            let Some(parent) = self.parent(current) else { return };
            current = parent;
        }
        let Some([before, after]) = self.around(link).filter(|_| starts != ends) else { return };
        // The line below it is only that of the link.
        let mut inside = self.inclusive_ancestors(node).into_iter().take_while(|outer| *outer != link);
        let is_underlined = inside.any(|outer| {
            let style = self.attribute(outer, "style").unwrap_or_default();
            self.is(outer, &["u"]) || style.contains("underline")
        });
        let is_own =
            |look: &Override| is_underlined || !matches!(look, Override::State(Look::Underline, true));
        let looks: Vec<Override> = self.switches_at(node).into_iter().filter(is_own).collect();
        let place = if starts { before } else { after };
        self.place(place, place);
        for look in looks {
            let is_same = matches!(look, Override::State(kind, state) if self.look_state(kind) == state);
            if !is_same {
                self.set_override(look);
            }
        }
    }

    fn insert_part(&mut self, part: &str) {
        let ((mut node, mut offset), _) = self.ends();
        if let Some(before) =
            self.child_before(node, offset).filter(|n| self.is_text(*n) && self.is_editable(*n))
        {
            (node, offset) = (before, self.length(before));
        } else if let Some(after) =
            self.child(node, offset).filter(|n| self.is_text(*n) && self.is_editable(*n))
        {
            (node, offset) = (after, 0);
        }
        let overrides = self.record_overrides();
        self.place((node, offset), (node, offset));
        self.canonicalize((node, offset), true);
        ((node, offset), _) = self.ends();
        if self.is_text(node) {
            self.replace_text(node, offset, offset, part);
            self.place((node, offset), (node, offset + text::length(part)));
        } else {
            if let [only] = self.children(node).as_slice()
                && self.is_collapsed_break(*only)
            {
                self.remove(*only);
            }
            let new = self.create_text(part);
            self.insert_here(new);
            self.place((new, 0), (new, text::length(part)));
        }
        self.restore_overrides(&overrides);
        let (start, _) = self.ends();
        self.canonicalize(start, false);
        let (_, end) = self.ends();
        self.canonicalize(end, false);
        let (_, end) = self.ends();
        self.place(end, end);
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-insertlinebreak-command>
    pub fn insert_line_break(&mut self) {
        self.delete_selection(KEEPING);
        if !self.can_insert() {
            return;
        }
        let ((node, offset), _) = self.ends();
        // Where lines are kept in texts, that is how editors read them.
        let is_in_pre = || {
            self.inclusive_ancestors(node).into_iter().any(|outer| self.is(outer, &["pre", "listing", "xmp"]))
        };
        if self.keeps_lines(node) && (self.is_plain_text(node) || !is_in_pre()) {
            return self.insert_newline((node, offset));
        }
        let parent = if self.is_element(node) { Some(node) } else { self.parent(node) };
        if !parent.is_some_and(|parent| self.takes(parent, "br")) {
            return;
        }
        self.leave_text();
        let line_break = self.create("br");
        self.insert_here(line_break);
        self.caret_after(line_break);
        if self.is_collapsed_break(line_break) {
            let (at, _) = self.ends();
            let another = self.create("br");
            self.insert_here(another);
            self.place(at, at);
        }
    }

    fn keeps_lines(&self, node: NodeId) -> bool {
        let element = if self.is_element(node) { Some(node) } else { self.parent(node) };
        let spaces = element.and_then(|element| self.style(element, "white-space"));
        spaces.is_some_and(|spaces| spaces.starts_with("pre") || spaces == "break-spaces")
    }

    fn insert_newline(&mut self, (node, offset): Point) {
        let is_last = |editor: &Self, node: NodeId, offset: u32| {
            offset == editor.length(node) && editor.precedes_line_break(node)
        };
        // The last one of a block does not make another line.
        let is_last = is_last(self, node, offset);
        let text = if self.is_text(node) {
            self.replace_text(node, offset, offset, "\n");
            self.place((node, offset + 1), (node, offset + 1));
            node
        } else {
            let text = self.create_text("\n");
            self.insert_here(text);
            self.place((text, 1), (text, 1));
            text
        };
        if is_last
            && self.next(text).is_none()
            && let Some(parent) = self.parent(text)
        {
            let line_break = self.create("br");
            self.append(line_break, parent);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command>
    pub fn insert_paragraph(&mut self) {
        self.delete_selection(PLAIN);
        if !self.can_insert() {
            return;
        }
        let ((mut node, mut offset), _) = self.ends();
        if self.is_text(node) && offset != 0 && offset != self.length(node) {
            self.split_text(node, offset);
        }
        if self.is_text(node)
            && offset == self.length(node)
            && let Some([_, after]) = self.around(node)
        {
            (node, offset) = after;
        }
        if matches!(self.tree().data(node), Some(NodeData::Text(_) | NodeData::Comment(_)))
            && let Some([before, _]) = self.around(node)
        {
            (node, offset) = before;
        }
        self.place((node, offset), (node, offset));
        let mut container = node;
        while !self.is_line_container(container)
            && let Some(parent) =
                self.parent(container).filter(|p| self.is_editable(*p) && self.in_same_host(node, *p))
        {
            container = parent;
        }
        let is_own = |editor: &Self, container: NodeId| {
            editor.is_editable(container)
                && editor.in_same_host(container, node)
                && editor.is_line_container(container)
        };
        if is_own(self, container) && self.is(container, &["p", "div"]) {
            let around = self.inclusive_ancestors(container).into_iter();
            let mut around = around.take_while(|outer| self.is_editable(*outer));
            container = around.find(|outer| self.is(*outer, &["dd", "dt", "li"])).unwrap_or(container);
        }
        if !is_own(self, container) {
            // Some editors only have one line of blocks.
            if self.host_of(node).is_some_and(|host| !self.has_lines(host)) {
                return self.insert_line_break();
            }
            match self.wrap_line() {
                Some(new) => container = new,
                None => return,
            }
        }
        if self.is(container, &["address", "listing", "pre"]) {
            let line_break = self.create("br");
            self.insert_here(line_break);
            self.place((node, offset + 1), (node, offset + 1));
            let is_last =
                self.tree().next_outside(line_break).is_none_or(|n| !self.is_ancestor(container, n));
            if is_last {
                let another = self.create("br");
                self.insert_here(another);
                self.place((node, offset + 1), (node, offset + 1));
            }
            return;
        }
        let children = self.children(container);
        let is_empty = match children.as_slice() {
            [] => true,
            [only] => self.is(*only, &["br"]),
            _ => false,
        };
        if self.is(container, &["li", "dt", "dd"]) && is_empty {
            self.split_parent(&[container]);
            if children.is_empty() {
                let line_break = self.create("br");
                self.append(line_break, container);
            }
            return self.fix_item(container);
        }
        self.split_line(container, (node, offset));
    }

    /// Whether an element can have paragraphs.
    fn has_lines(&self, host: NodeId) -> bool {
        let display = self.style(host, "display").unwrap_or_default();
        self.takes(host, self.separator())
            && !(display.starts_with("inline") || display.starts_with("ruby") || display == "table-cell")
    }

    /// Puts the line that the caret is in into a paragraph, also if it is empty.
    fn wrap_line(&mut self) -> Option<NodeId> {
        let tag = self.separator();
        let caret = self.ends().0.0;
        let range = self.block_extended(self.ends());
        let first = self.contained(range.0, range.1).into_iter().find(|node| {
            self.is_editable(*node) && self.in_same_host(*node, caret) && self.is_allowed_in_name(*node, "p")
        });
        let Some(first) = first else {
            if !self.takes(caret, tag) {
                return None;
            }
            let (container, line_break) = (self.create(tag), self.create("br"));
            self.insert_here(container);
            self.append(line_break, container);
            self.place((container, 0), (container, 0));
            return Some(container);
        };
        let mut nodes = vec![first];
        let mut last = first;
        while let Some(next) = self.next(last).filter(|next| self.is_allowed_in_name(*next, "p")) {
            nodes.push(next);
            last = next;
        }
        let wrapped = self.wrap(&nodes, &|_, _| false, &mut |editor| Some(editor.create(tag)));
        // Nothing of it shows, but it is a line all the same.
        wrapped.or_else(|| {
            let parent = self.parent(first)?;
            let container = self.create(tag);
            self.insert(container, parent, Some(first));
            for node in nodes {
                self.carry(node, container, None);
            }
            Some(container)
        })
    }

    /// Moves what is after a place in a block to a new block after it.
    fn split_line(&mut self, container: NodeId, from: Point) {
        let is_inside = |editor: &Self, node| node != container && !editor.is_paragraph_breaker(node);
        let (mut start, _) = self.ends();
        if !self.tree().is_inclusive_descendant(start.0, container) {
            start = from;
        }
        // It may be right before a line that shows nothing.
        if !self.tree().is_inclusive_descendant(start.0, container) {
            start = (container, 0);
        }
        // How the text looks goes on in an empty line, but a link does not.
        let link = |editor: &Self, node: NodeId| {
            let around = editor.inclusive_ancestors(node).into_iter().take_while(|outer| *outer != container);
            around.into_iter().any(|outer| editor.is(outer, &["a"]))
        };
        while start.1 == 0 && is_inside(self, start.0) && (self.is_text(start.0) || link(self, start.0)) {
            let Some([before, _]) = self.around(start.0) else { break };
            start = before;
        }
        while start.1 == self.length(start.0)
            && is_inside(self, start.0)
            && (self.is_text(start.0) || link(self, start.0))
        {
            let Some([_, after]) = self.around(start.0) else { break };
            start = after;
        }
        let end = (container, self.length(container));
        let is_end = match self.contained(start, end).as_slice() {
            [] => true,
            [only] => self.is(*only, &["br"]),
            _ => false,
        };
        let old = self.name(container).unwrap_or_default();
        let name = match old.as_str() {
            heading if is_end && HEADINGS.contains(&heading) => self.separator().to_owned(),
            "dt" if is_end => "dd".to_owned(),
            "dd" if is_end => "dt".to_owned(),
            _ => old,
        };
        let Some(parent) = self.parent(container) else { return };
        let new = self.create(&name);
        let attributes = self.tree().element(container).map(|e| e.attributes.clone()).unwrap_or_default();
        for attribute in attributes {
            if attribute.name != "id" {
                mutation::set_attribute(self.cx, new, attribute);
            }
        }
        // The rest of each element around the place, from the inside out.
        let mut moved: Vec<NodeId> = self.children(start.0).into_iter().skip(start.1 as usize).collect();
        let mut current = start.0;
        while current != container {
            let Some(copy) = mutation::clone(self.cx, current, current, false) else { return };
            self.set_attribute(copy, "id", None);
            for node in moved {
                self.append(node, copy);
            }
            moved = vec![copy];
            let mut next = self.next(current);
            while let Some(node) = next {
                moved.push(node);
                next = self.next(node);
            }
            let Some(outer) = self.parent(current) else { return };
            current = outer;
        }
        for node in moved {
            self.append(node, new);
        }
        let before = self.next(container);
        self.insert(new, parent, before);
        let innermost = |editor: &Self, mut node: NodeId| {
            while let Some(last) = editor.last(node).filter(|last| editor.is_paragraph_breaker(*last)) {
                node = last;
            }
            node
        };
        let (container, new) = (innermost(self, container), innermost(self, new));
        for block in [container, new] {
            if !self.has_visible_children(block) {
                let inner = self.first_inside(block);
                let line_break = self.create("br");
                self.append(line_break, inner);
            }
        }
        let inner = if self.shows_nothing_but_break(new) { self.first_inside(new) } else { new };
        self.place((inner, 0), (inner, 0));
    }

    /// The innermost of the elements in a line that are the first in each other.
    fn first_inside(&self, block: NodeId) -> NodeId {
        let mut inner = block;
        while let Some(child) = self
            .first(inner)
            .filter(|child| self.is_element(*child) && self.is_inline(*child) && self.takes(*child, "br"))
            && !self.is(child, super::VOID)
            && !self.is_object(child)
        {
            inner = child;
        }
        inner
    }

    fn shows_nothing_but_break(&self, block: NodeId) -> bool {
        self.children(block).iter().all(|child| self.is_invisible(*child) || self.is_collapsed_prop(*child))
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-inserthorizontalrule-command>
    pub fn insert_rule(&mut self) {
        let (mut start, mut end) = self.ends();
        while start.1 == 0
            && let Some([before, _]) = self.around(start.0)
        {
            start = before;
        }
        while end.1 == self.length(end.0)
            && let Some([_, after]) = self.around(end.0)
        {
            end = after;
        }
        // Not more than what may be changed.
        if let Some(host) = self.host_of(self.ends().0.0) {
            if !self.tree().is_inclusive_descendant(start.0, host) {
                start = (host, 0);
            }
            if !self.tree().is_inclusive_descendant(end.0, host) {
                end = (host, self.length(host));
            }
        }
        self.place(start, end);
        self.delete_selection(super::delete::Deletion { merges: false, ..PLAIN });
        if !self.can_insert() {
            return;
        }
        self.leave_text();
        let rule = self.create("hr");
        self.insert_here(rule);
        self.fix_ancestors(rule);
        self.caret_after(rule);
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command>
    pub fn insert_fragment(&mut self, fragment: NodeId) {
        self.delete_selection(PLAIN);
        let children = self.children(fragment);
        let Some(last) = children.last().copied().filter(|_| self.can_insert()) else { return };
        let descendants: Vec<NodeId> =
            self.tree().descendants(fragment).filter(|node| *node != fragment).collect();
        let ((node, offset), _) = self.ends();
        if self.is_block(node) {
            for child in self.children(node).into_iter().skip(offset as usize) {
                if self.is_editable(child) && self.is_collapsed_prop(child) {
                    self.remove(child);
                }
            }
        }
        self.leave_text();
        for child in children.into_iter().rev() {
            // They are changes of this document only.
            mutation::remove(self.cx, child, true);
            self.insert_here(child);
            let (start, _) = self.ends();
            self.place(start, start);
        }
        let block = self.ends().0.0;
        if self.is_block(block) && !self.has_visible_children(block) {
            let line_break = self.create("br");
            self.append(line_break, block);
        }
        self.caret_after(last);
        for node in descendants {
            if self.parent(node).is_some() {
                self.fix_ancestors(node);
            }
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-insertimage-command>
    pub fn insert_image(&mut self, address: &str) -> bool {
        if address.is_empty() {
            return false;
        }
        self.delete_selection(KEEPING);
        if !self.can_insert() {
            return true;
        }
        let ((node, offset), _) = self.ends();
        if let [only] = self.children(node).as_slice()
            && offset == 0
            && self.is_block(node)
            && self.is(*only, &["br"])
        {
            self.remove(*only);
        }
        let image = self.create("img");
        self.set_attribute(image, "src", Some(address));
        self.insert_here(image);
        self.caret_after(image);
        true
    }
}
