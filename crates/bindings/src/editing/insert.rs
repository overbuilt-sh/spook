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

    /// Moves a caret right after an element to the end of the text in it if the
    /// element is only there for how that looks. Text that follows markup from
    /// a script then goes on like it, as in other browsers, but not within
    /// links, mentions and other things that mean something.
    pub fn caret_into_look(&mut self, element: NodeId) {
        if self.around(element).is_none_or(|[_, after]| self.ends() != (after, after)) {
            return;
        }
        let mut node = element;
        while self.is_only_look(node) && self.is_inline(node) && self.is_editable(node) {
            let Some(last) = self.last(node) else { return };
            node = last;
        }
        if node != element && self.is_text(node) {
            let end = (node, self.length(node));
            self.place(end, end);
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
        let kept = self.state.typed_in_link.take();
        let mut stays = kept.is_some_and(|at| (at, at) == (start, end));
        if start != end {
            let link = self.link_around(start.0);
            stays = link.is_some() && link == self.link_around(end.0);
            self.delete_selection(KEEPING);
            // A link that lost all it had to something longer is over.
            if !stays
                && let Some(link) = link.filter(|link| self.is_editable(*link))
                && !self.tree().descendants(link).any(|node| self.is_text(node) && self.length(node) != 0)
            {
                let (at, _) = self.ends();
                self.unwrap(link);
                if at.0 != link {
                    self.place(at, at);
                }
            }
        }
        if self.is_typed && !stays {
            self.leave_link();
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
        let (at, _) = self.ends();
        self.state.typed_in_link.set((self.is_typed && stays).then_some(at));
    }

    fn link_around(&self, node: NodeId) -> Option<NodeId> {
        self.inclusive_ancestors(node).into_iter().find(|outer| self.is(*outer, &["a"]))
    }

    /// Text that is typed at either end of a link is not part of it.
    fn leave_link(&mut self) {
        let ((node, offset), _) = self.ends();
        let Some(link) = self
            .link_around(node)
            .filter(|link| self.is_editable(*link) && self.attribute(*link, "href").is_some())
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
        let inside = self.inclusive_ancestors(node).into_iter().take_while(|outer| *outer != link);
        let inside: Vec<NodeId> = inside.filter(|outer| self.is_element(*outer)).collect();
        let is_underlined = inside.iter().any(|outer| {
            let style = self.attribute(*outer, "style").unwrap_or_default();
            self.is(*outer, &["u"]) || style.contains("underline")
        });
        let is_own =
            |look: &Override| is_underlined || !matches!(look, Override::State(Look::Underline, true));
        // How the link itself looks stays with it.
        let looks = if inside.is_empty() { Vec::new() } else { self.switches_at(node) };
        let looks: Vec<Override> = looks.into_iter().filter(is_own).collect();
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
        // An empty line has a line break that it does not need any more.
        let next = match self.is_text(node) {
            true => self.next(node).filter(|_| offset == self.length(node)),
            false => self.child(node, offset),
        };
        let spare = next.filter(|next| {
            (self.is_collapsed_break(*next) || self.is(*next, &["br"]) && self.ends_inline_host(*next))
                && self.is_editable(*next)
                && self.starts_line(*next)
        });
        if self.is_text(node) {
            // So does one in the text itself.
            let text = self.text(node);
            let (before, after) = text.split_at(text::byte(&text, offset));
            let is_spare = after == "\n"
                && (before.is_empty() || before.ends_with('\n'))
                && self.keeps_lines(node)
                && self.precedes_line_break(node)
                && self.starts_line(node);
            if is_spare {
                self.replace_text(node, offset, offset + 1, "");
            }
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
        if let Some(spare) = spare.filter(|spare| self.parent(*spare).is_some()) {
            self.remove(spare);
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
        let (start, end) = self.ends();
        self.delete_selection(KEEPING);
        if self.is_typed && start == end && !self.is_plain_text(start.0) {
            self.leave_terminal_link();
        }
        let is_kept = start == end && self.is_in_kept_spaces(start);
        let looks = self.record_overrides();
        self.break_line();
        // A line can break again between the spaces that it starts with.
        let (at, _) = self.ends();
        if is_kept
            && let Some(rest) = self.child(at.0, at.1)
            && self.space_at((rest, 0)).is_some()
        {
            self.canonicalize((rest, 0), true);
            self.place(at, at);
        }
        self.restore_overrides(&looks);
    }

    // At the end of a link the next line should not extend its href. Keep
    // explicit emphasis inside the link, but leave the link's own style behind.
    fn leave_terminal_link(&mut self) {
        let ((node, offset), _) = self.ends();
        if offset == 0 || offset != self.length(node) || self.keeps_lines(node) {
            return;
        }
        let Some(link) = self.link_around(node) else { return };
        if !self.is_editable(link) || self.attribute(link, "href").is_none() || !self.is_inline(link) {
            return;
        }
        let Some(parent) = self.parent(link).filter(|p| self.in_same_host(node, *p) && self.takes(*p, "br"))
        else {
            return;
        };
        let mut wrappers = Vec::new();
        let mut current = node;
        while current != link {
            if self.next(current).is_some() || !self.is_inline(current) {
                return;
            }
            if self.is(current, &["b", "strong", "i", "em", "u", "s", "span", "font", "sub", "sup"]) {
                wrappers.push(current);
            }
            let Some(outer) = self.parent(current) else { return };
            current = outer;
        }
        let mut container = parent;
        let mut before = self.next(link);
        self.caret_after(link);
        for wrapper in wrappers.into_iter().rev() {
            let Some(copy) = mutation::clone(self.cx, wrapper, wrapper, false) else { break };
            self.set_attribute(copy, "id", None);
            self.insert(copy, container, before);
            self.place((copy, 0), (copy, 0));
            container = copy;
            before = None;
        }
    }

    fn break_line(&mut self) {
        if !self.can_insert() {
            return;
        }
        let ((node, offset), _) = self.ends();
        if self.breaks_in_text(node) {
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
        // A trailing placeholder outside the emphasis is not a sibling of
        // the next typed text. Bring it to the caret so typing consumes it.
        let next = self.tree().next_outside(line_break);
        if self.is_typed
            && let Some(br) = next
            && self.next(line_break).is_none()
            && !self.is_plain_text(line_break)
            && self.is_collapsed_break(br)
            && self.is_editable(br)
            && !self.tree().is_inert(br)
            && self.in_same_host(line_break, br)
            && self.block_of(line_break) == self.block_of(br)
            && let Some(parent) = self.parent(line_break)
            && self.is_inline(parent)
            && self.link_around(parent).is_none()
        {
            self.carry(br, parent, None);
            self.caret_after(line_break);
            return;
        }
        if self.is_collapsed_break(line_break) || self.ends_inline_host(line_break) {
            let (at, _) = self.ends();
            let another = self.create("br");
            self.insert_here(another);
            self.place(at, at);
        }
    }

    /// Whether a new line is a character in the text there. Where lines are kept
    /// in texts, that is how editors read them.
    pub(super) fn breaks_in_text(&self, node: NodeId) -> bool {
        let is_in_pre = || {
            self.inclusive_ancestors(node).into_iter().any(|outer| self.is(outer, &["pre", "listing", "xmp"]))
        };
        self.keeps_lines(node) && (self.is_plain_text(node) || !is_in_pre())
    }

    /// Whether line breaks in text show as such.
    pub fn keeps_lines(&self, node: NodeId) -> bool {
        let element = if self.is_element(node) { Some(node) } else { self.parent(node) };
        let spaces = element.and_then(|element| self.style(element, "white-space"));
        spaces.is_some_and(|spaces| spaces.starts_with("pre") || spaces == "break-spaces")
    }

    fn insert_newline(&mut self, (node, offset): Point) {
        let is_last = |editor: &Self, node: NodeId, offset: u32| {
            offset == editor.length(node)
                && (editor.precedes_line_break(node) || editor.ends_inline_host(node))
        };
        // The last one of a block does not make another line.
        let is_last = is_last(self, node, offset);
        let (text, caret) = if self.is_text(node) {
            self.replace_text(node, offset, offset, "\n");
            (node, offset + 1)
        } else {
            let text = self.create_text("\n");
            self.insert_here(text);
            (text, 1)
        };
        self.place((text, caret), (text, caret));
        // In a plaintext editor a preserved newline can end the line before
        // a block or an empty inline sibling. Keep the caret's placeholder
        // beside the newline, and reuse an existing trailing break.
        let next = self.next(text);
        let needs_break = if next.is_some() && self.is_plain_text(text) {
            caret == self.length(text) && self.ends_line(text)
        } else {
            is_last && next.is_none()
        };
        if needs_break && let Some(parent) = self.parent(text) {
            let line_break = self.create("br");
            self.insert(line_break, parent, next);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command>
    pub fn insert_paragraph(&mut self) {
        // Splitting an item can move an entire nested list. Check before
        // deleting a selection or splitting the text at the caret.
        let (start, end) = self.ends();
        if let Some(item) = self
            .inclusive_ancestors(start.0)
            .into_iter()
            .take_while(|n| self.is_editable(*n))
            .find(|n| self.is(*n, &["li"]))
        {
            let tree = self.tree();
            let host = super::nodes::outer_host(&tree, item);
            let locked = |n| {
                tree.element(n).is_some() && (tree.is_inert(n) || super::nodes::outer_host(&tree, n) != host)
            };
            if tree.descendants(item).any(locked)
                || start != end && !self.can_delete_across_blocks(start, end)
            {
                return;
            }
        }
        // Two empty lines look like the one that was there.
        let how = if self.is_line_selected() { KEEPING } else { PLAIN };
        self.delete_selection(how);
        let looks = self.record_overrides();
        self.break_paragraph();
        self.restore_overrides(&looks);
    }

    /// Whether all that shows in a paragraph is selected, and nothing else.
    fn is_line_selected(&self) -> bool {
        let (start, end) = self.ends();
        let block = self.block_of(start.0).filter(|block| self.block_of(end.0) == Some(*block));
        let Some(block) = block.filter(|block| start != end && self.is_line_container(*block)) else {
            return false;
        };
        let inside = self.contained(start, end);
        let is_selected = |node: NodeId| {
            inside.contains(&node)
                || self.is_text(node)
                    && (start.0 != node || start.1 == 0)
                    && (end.0 != node || end.1 == self.length(node))
                    && (start.0 == node || end.0 == node)
        };
        let nodes: Vec<NodeId> = self.tree().descendants(block).collect();
        nodes.into_iter().all(|node| {
            node == block || self.first(node).is_some() || !self.is_visible(node) || is_selected(node)
        })
    }

    fn break_paragraph(&mut self) {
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
        while !self.has_own_lines(container)
            && let Some(parent) =
                self.parent(container).filter(|p| self.is_editable(*p) && self.in_same_host(node, *p))
        {
            container = parent;
        }
        let is_own = |editor: &Self, container: NodeId| {
            editor.is_editable(container)
                && editor.in_same_host(container, node)
                && editor.has_own_lines(container)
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
            // A split at the end of styled text keeps its inline wrappers.
            [only] => self.is(*only, &["br"]) || self.is(container, &["li"]) && self.is_collapsed_prop(*only),
            _ => false,
        };
        if self.is(container, &["li", "dt", "dd"]) && is_empty {
            if self.is(container, &["li"]) && self.exit_nested_item(container) {
                return;
            }
            self.split_parent(&[container]);
            if children.is_empty() {
                let line_break = self.create("br");
                self.append(line_break, container);
            }
            return self.fix_item(container);
        }
        self.split_line(container, (node, offset));
    }

    // Promote the final empty item directly. Splitting its enclosing item
    // would also move any siblings after the nested list.
    fn exit_nested_item(&mut self, item: NodeId) -> bool {
        let Some(list) = self.parent(item).filter(|n| self.is(*n, &["ol", "ul"])) else {
            return false;
        };
        let Some(owner) = self.parent(list).filter(|n| self.is(*n, &["li"])) else {
            return false;
        };
        let Some(outer) = self.parent(owner).filter(|n| self.is(*n, &["ol", "ul"])) else {
            return false;
        };
        if !self.is_editable(list) || !self.is_editable(owner) || !self.in_same_host(item, outer) {
            return true;
        }
        if self.next(item).is_some() {
            // Generic splitting may reparent other items or trailing content.
            let tree = self.tree();
            if tree
                .descendants(owner)
                .any(|n| tree.element(n).is_some() && (tree.is_inert(n) || !self.in_same_host(n, owner)))
            {
                return true;
            }
            return false;
        }
        if self.first(item).is_none() {
            let br = self.create("br");
            self.append(br, item);
        }
        self.carry(item, outer, self.next(owner));
        if self.first(list).is_none() {
            self.remove(list);
        }
        let inner = self.first_inside(item);
        self.place((inner, 0), (inner, 0));
        true
    }

    /// Whether an element is a paragraph that Enter makes two of. What its
    /// style puts in the line of others is not, and what it makes a block is.
    fn has_own_lines(&self, node: NodeId) -> bool {
        if self.is_line_container(node) {
            return !self.is_line_container_in_line(node);
        }
        self.is_element(node)
            && !self.is_paragraph_breaker(node)
            && self.takes(node, "br")
            && self
                .style(node, "display")
                .is_some_and(|display| matches!(display.as_str(), "block" | "flow-root" | "list-item"))
    }

    fn is_line_container_in_line(&self, node: NodeId) -> bool {
        self.is_line_container(node)
            && self.style(node, "display").is_some_and(|display| display.starts_with("inline"))
    }

    /// Whether nothing comes after a node in an editing host that is part of a
    /// line. What comes after the host does not make a new line in it show.
    fn ends_inline_host(&self, node: NodeId) -> bool {
        self.host_of(node).is_some_and(|host| {
            self.is_inline(host)
                && self.tree().next_outside(node).is_none_or(|next| !self.is_ancestor(host, next))
        })
    }

    /// Whether an element can have paragraphs.
    fn has_lines(&self, host: NodeId) -> bool {
        let display = self.style(host, "display").unwrap_or_default();
        self.takes(host, self.separator())
            && !(display.starts_with("inline") || display.starts_with("ruby") || display == "table-cell")
    }

    /// Puts the line that the caret is in into a paragraph, also if it is empty.
    fn wrap_line(&mut self) -> Option<NodeId> {
        let mut tag = self.separator();
        let caret = self.ends().0.0;
        let fits = |editor: &Self, node: NodeId| {
            editor.is_allowed_in_name(node, "p") || editor.is_line_container_in_line(node)
        };
        let range = self.block_extended(self.ends());
        let first = self
            .contained(range.0, range.1)
            .into_iter()
            .find(|node| self.is_editable(*node) && self.in_same_host(*node, caret) && fits(self, *node));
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
        while let Some(next) = self.next(last).filter(|next| fits(self, *next)) {
            nodes.push(next);
            last = next;
        }
        // A `<p>` cannot have other blocks in it.
        if nodes.iter().any(|node| self.is_line_container_in_line(*node)) {
            tag = "div";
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
        // Elements that would be empty on one side stay whole on the other.
        let shows = |editor: &Self, start: Point, end: Point| {
            editor.contained(start, end).into_iter().any(|node| editor.is_visible(node))
        };
        let (mut before, mut after) = (start, start);
        while before.1 == 0
            && is_inside(self, before.0)
            && let Some([outside, _]) = self.around(before.0)
        {
            before = outside;
        }
        while after.1 == self.length(after.0)
            && is_inside(self, after.0)
            && let Some([_, outside]) = self.around(after.0)
        {
            after = outside;
        }
        if before != start && shows(self, (container, 0), before) {
            start = before;
        } else if after != start && shows(self, after, end) {
            start = after;
        }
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
        // Where a link starts is not in it.
        let mut inner = self.first_inside(new);
        if !self.shows_nothing_but_break(new) && self.link_around(inner).is_some() {
            inner = new;
        }
        self.place((inner, 0), (inner, 0));
    }

    /// The innermost of the elements in a line that are the first in each other.
    pub fn first_inside(&self, block: NodeId) -> NodeId {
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

    // Only reparent detached clipboard nodes here. History starts when
    // the resulting list is inserted into the destination document.
    fn wrap_pasted_items(&mut self, items: &[NodeId], ordered: bool) -> NodeId {
        let wrapper = self.create(if ordered { "ol" } else { "ul" });
        let mut tree = self.cx.world.document.borrow_mut();
        for &item in items {
            tree.append(wrapper, item);
        }
        wrapper
    }

    // Trim only the selected side of an endpoint. Keep the original paragraph
    // and inline ancestors so the surviving text retains its own formatting.
    fn trim_paste_edge(&mut self, p: NodeId, (mut node, mut at): Point, prefix: bool) -> bool {
        loop {
            if self.is_text(node) {
                let (from, to) = if prefix { (0, at) } else { (at, self.length(node)) };
                if from < to {
                    self.replace_text(node, from, to, "");
                }
            } else {
                for (index, child) in self.children(node).into_iter().enumerate() {
                    if (index < at as usize) == prefix {
                        self.remove(child);
                    }
                }
            }
            let empty = self.length(node) == 0;
            if node == p {
                return empty;
            }
            let parent = self.parent(node).unwrap();
            at = self.index(node);
            if empty {
                self.remove(node);
            } else if !prefix {
                at += 1;
            }
            node = parent;
        }
    }

    // Split once so sanitized blocks retain their contents and the caret
    // stays outside the pasted formatting.
    pub(super) fn paste_paragraph_blocks(&mut self, fragment: NodeId) -> bool {
        let (start, end) = self.ends();
        let Some(p) = self.block_of(start.0).filter(|n| self.is(*n, &["p"])) else { return false };
        let Some(q) = self.block_of(end.0).filter(|n| self.is(*n, &["p"])) else { return false };
        if self.parent(q) != self.parent(p) {
            return false;
        }
        let nodes = self.children(fragment);
        let inline = |n: &NodeId| self.is_allowed_in_name(*n, "p");
        if nodes.iter().all(inline) {
            return false;
        }
        let runs: Vec<_> = nodes.chunk_by(|a, b| inline(a) == inline(b)).collect();
        let mut blocks = Vec::new();
        let mut leading = None;
        let mut trailing = None;
        // Group the detached roots before editing. Ignore indentation between
        // blocks, but retain spaces adjacent to inline markup within a run.
        for run in runs {
            if self.is_allowed_in_name(run[0], "p") {
                if run.iter().all(|n| self.is_text(*n) && self.text(*n).trim_ascii().is_empty()) {
                    continue;
                }
                if blocks.is_empty() {
                    leading = Some(run);
                } else if run.last() == nodes.last() {
                    trailing = Some(run);
                } else {
                    let paragraph = self.create("p");
                    for &node in run {
                        self.cx.world.document.borrow_mut().append(paragraph, node);
                    }
                    blocks.push(paragraph);
                }
            } else {
                blocks.extend_from_slice(run);
            }
        }
        // Wrap consecutive bare items together, including across indentation.
        if blocks.iter().any(|n| self.is(*n, &["li"])) {
            let roots = std::mem::take(&mut blocks);
            let mut remaining = roots.as_slice();
            while let Some((&node, rest)) = remaining.split_first() {
                if self.is(node, &["li"]) {
                    let count = remaining.iter().take_while(|n| self.is(**n, &["li"])).count();
                    let (items, tail) = remaining.split_at(count);
                    let ordered = items.iter().any(|n| self.attribute(*n, "value").is_some());
                    blocks.push(self.wrap_pasted_items(items, ordered));
                    remaining = tail;
                } else {
                    blocks.push(node);
                    remaining = rest;
                }
            }
        }
        let Some(&last) = blocks.last() else { return false };
        let Some(parent) = self.parent(p) else { return true };
        if !self.is_editable(p)
            || !self.in_same_host(start.0, p)
            || !self.in_same_host(p, parent)
            || blocks.iter().any(|node| !self.is_allowed_in(*node, parent))
        {
            return true;
        }
        // Splitting can reparent unselected inline nodes. Reject the paste
        // before replacing any text if an island has been locked.
        let mut middle = Vec::new();
        let mut current = p;
        loop {
            let tree = self.tree();
            let locked = |n| tree.element(n).is_some() && (tree.is_inert(n) || !self.in_same_host(p, n));
            if locked(current) || tree.descendants(current).any(locked) {
                return true;
            }
            if current == q {
                break;
            }
            if current != p {
                middle.push(current);
            }
            let Some(next) = self.next(current) else { return true };
            current = next;
        }
        if p == q && start != end {
            self.delete_selection(PLAIN);
        }
        let empty = match self.children(p).as_slice() {
            [] => true,
            [only] => self.is_collapsed_prop(*only) || self.is_text(*only) && self.length(*only) == 0,
            _ => false,
        };
        let previous = self.previous(p);
        let mut left_edge = None;
        let before = if p != q {
            for child in middle {
                self.remove(child);
            }
            if self.trim_paste_edge(p, start, false) {
                self.remove(p);
            } else {
                left_edge = Some(p);
            }
            if self.trim_paste_edge(q, end, true) {
                let next = self.next(q);
                self.remove(q);
                next
            } else {
                Some(q)
            }
        } else if empty {
            let next = self.next(p);
            self.remove(p);
            next
        } else {
            self.leave_text();
            let (mut at, _) = self.ends();
            if self.is_text(at.0) {
                let Some([_, after]) = self.around(at.0) else { return true };
                self.split_text(at.0, at.1);
                at = after;
            }
            let (_, offset) = self.split_up_to(at, parent);
            let next = self.child(parent, offset);
            if next != Some(p) {
                left_edge = Some(p);
            } else if self.previous(p) != previous {
                left_edge = self.previous(p);
            }
            next
        };
        if let Some(run) = leading {
            let left = if let Some(left) = left_edge {
                left
            } else {
                let left = self.create("p");
                self.insert(left, parent, before);
                left
            };
            for &node in run {
                mutation::remove(self.cx, node, true);
                self.append(node, left);
            }
        }
        for block in blocks {
            mutation::remove(self.cx, block, true);
            self.insert(block, parent, before);
        }
        if let Some(run) = trailing {
            let right = if before == Some(q) {
                q
            } else {
                let right = self.create("p");
                self.insert(right, parent, before);
                right
            };
            let suffix = self.child(right, 0);
            for &node in run {
                mutation::remove(self.cx, node, true);
                self.insert(node, right, suffix);
            }
            self.caret_after(*run.last().unwrap());
        } else if before == Some(q) {
            let inner = self.first_inside(q);
            self.place((inner, 0), (inner, 0));
        } else {
            self.caret_after(last);
        }
        true
    }

    // At a boundary between items, only li elements can be inserted directly.
    fn paste_between_items(&mut self, nodes: &[NodeId]) {
        let ((list, from), (end, to)) = self.ends();
        if end != list || !self.takes_changes(list) {
            return;
        }
        let before = self.child(list, to);
        // The rich paste preflight checked every selected descendant.
        for child in self.children(list).into_iter().take(to as usize).skip(from as usize) {
            self.remove(child);
        }
        for &node in nodes {
            mutation::remove(self.cx, node, true);
            if self.is(node, &["li"]) {
                self.insert(node, list, before);
            } else {
                let holder = self.create("li");
                self.insert(holder, list, before);
                self.append(node, holder);
            }
            self.caret_after(node);
        }
    }

    // Splice a matching list or bare items into the current item. The
    // clipboard fragment has already been sanitized. A handled but unsafe
    // paste must not fall through to generic insertion.
    pub(super) fn paste_list_items(&mut self, fragment: NodeId) -> bool {
        let (start, end) = self.ends();
        let between = self.is(start.0, &["ol", "ul"]);
        let content = |parent| {
            self.children(parent)
                .into_iter()
                .filter(|n| !self.is_text(*n) || !self.text(*n).trim_ascii().is_empty())
                .collect::<Vec<_>>()
        };
        let roots = content(fragment);
        let (list, item) = if between {
            (start.0, None)
        } else {
            let around = self.inclusive_ancestors(start.0);
            let Some(item) = around.into_iter().find(|n| self.is(*n, &["li"])) else { return false };
            let Some(list) = self.parent(item).filter(|n| self.is(*n, &["ol", "ul"])) else {
                return false;
            };
            (list, Some(item))
        };
        let wrapper = match roots.as_slice() {
            [node] if self.is(*node, &["ol", "ul"]) => Some(*node),
            _ => None,
        };
        if between && roots.iter().any(|n| self.is(*n, &["ol", "ul"])) && wrapper.is_none() {
            self.paste_between_items(&roots);
            return true;
        }
        let items = wrapper.map(content).unwrap_or(roots);
        let Some((&first, rest)) = items.split_first() else { return false };
        if !items.iter().all(|n| self.is(*n, &["li"])) {
            return false;
        }
        // A differently styled or numbered list needs its own counter.
        // Bare attributed items also need a wrapper to retain the first value.
        let keep_first = self.has_attributes(first);
        let numbered = wrapper.is_none()
            && self.is(list, &["ul"])
            && items.iter().any(|n| self.attribute(*n, "value").is_some());
        let separate = wrapper.is_some_and(|n| self.name(n) != self.name(list) || self.has_attributes(n));
        let Some(item) = item else {
            if separate || numbered {
                let node = wrapper.unwrap_or_else(|| self.wrap_pasted_items(&items, true));
                self.paste_between_items(&[node]);
            } else {
                self.paste_between_items(&items);
            }
            return true;
        };
        // Never split an enclosing list outside an independent editor.
        if !self.in_same_host(start.0, item) {
            return false;
        }
        if !self.is_editable(item) || !self.in_same_host(item, list) {
            return true;
        }
        {
            let tree = self.tree();
            if tree
                .descendants(item)
                .any(|n| tree.element(n).is_some() && (tree.is_inert(n) || !self.in_same_host(n, item)))
            {
                return true;
            }
        }
        if self.merging_block(start.0) != Some(item) || self.merging_block(end.0) != Some(item) {
            return false;
        }
        if start != end {
            self.delete_selection(PLAIN);
        }
        self.leave_text();
        let (mut at, _) = self.ends();
        if self.is_text(at.0) {
            let Some([_, after]) = self.around(at.0) else { return true };
            self.split_text(at.0, at.1);
            at = after;
        }
        let (_, offset) = self.split_up_to(at, item);
        if let [only] = self.children(item).as_slice()
            && self.is_collapsed_prop(*only)
        {
            self.remove(*only);
        }
        if separate || keep_first || numbered {
            let nested = if let Some(node) = wrapper {
                mutation::remove(self.cx, node, true);
                node
            } else {
                self.wrap_pasted_items(&items, numbered || self.is(list, &["ol"]))
            };
            self.insert(nested, item, self.child(item, offset));
            self.caret_after(nested);
            return true;
        }
        let suffix: Vec<_> = self.children(item).into_iter().skip(offset as usize).collect();
        let mut caret = offset.min(self.length(item));
        for child in self.children(first) {
            mutation::remove(self.cx, child, true);
            self.insert(child, item, suffix.first().copied());
            caret += 1;
        }
        let before = self.next(item);
        let mut last = item;
        for &node in rest {
            mutation::remove(self.cx, node, true);
            self.insert(node, list, before);
            last = node;
        }
        if last != item {
            caret = self.length(last);
            for child in suffix {
                self.carry(child, last, None);
            }
        }
        self.place((last, caret), (last, caret));
        true
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command>
    pub fn insert_fragment(&mut self, fragment: NodeId, links: bool) {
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
        let (mut place, _) = self.ends();
        // Deletion can move the insertion point across a link boundary.
        // Split through the remaining anchor, retaining inline wrappers on
        // each side and leaving styles outside the anchor in place.
        let link = links.then(|| self.link_around(place.0)).flatten();
        let split = link.or_else(|| self.outermost_look(place.0));
        if let Some(outer) = split.and_then(|node| self.parent(node)) {
            if self.is_text(place.0) {
                self.split_text(place.0, place.1);
                if let Some([_, after]) = self.around(place.0) {
                    place = after;
                }
            }
            let place = self.split_up_to(place, outer);
            self.place(place, place);
        }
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

    /// The outermost element around a node, within its line and link, that is
    /// only there for how text looks. Markup that is put in brings its own
    /// look, so other browsers put it beside such elements.
    fn outermost_look(&self, node: NodeId) -> Option<NodeId> {
        let around = self.inclusive_ancestors(node).into_iter();
        let in_line = around.skip_while(|outer| self.is_text(*outer)).take_while(|outer| {
            self.is_element(*outer)
                && self.is_editable(*outer)
                && self.is_inline(*outer)
                && !self.is(*outer, &["a"])
        });
        in_line.filter(|outer| self.is_only_look(*outer)).last()
    }

    fn is_only_look(&self, node: NodeId) -> bool {
        let known: &[&str] = match self.name(node).as_deref() {
            Some("span") => &["style"],
            Some("font") => &["color", "face", "size", "style"],
            Some("b" | "em" | "i" | "s" | "strike" | "strong" | "sub" | "sup" | "u") => &["style"],
            _ => return false,
        };
        let tree = self.tree();
        tree.element(node)
            .is_some_and(|element| element.attributes.iter().all(|a| known.contains(&a.name.as_str())))
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-insertimage-command>
    pub fn insert_image(&mut self, address: &str) -> bool {
        if address.is_empty() {
            return false;
        }
        self.delete_selection(PLAIN);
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
