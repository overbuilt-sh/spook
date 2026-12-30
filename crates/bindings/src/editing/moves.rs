//! Changing the tree for the user, so that ranges stay with what they are
//! around, and so that all of it can be undone:
//! <https://w3c.github.io/editing/docs/execCommand/#common-algorithms>

use super::Editor;
use super::undo::Change;
use crate::dom::range::Point;
use crate::dom::{mutation, text};
use spook_css::{DeclarationText, declaration_texts, value_text, write_declarations};
use spook_dom::{Element, NodeData, NodeId};

impl Editor<'_, '_> {
    // The simplest changes.

    pub fn create(&mut self, name: &str) -> NodeId {
        let data = NodeData::Element(Element::new(name, Vec::new()));
        mutation::create_in(self.cx, self.document, data)
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        mutation::create_in(self.cx, self.document, NodeData::Text(text.to_owned()))
    }

    /// Puts a node somewhere else, or somewhere at all.
    pub fn insert(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>) {
        let before = if before == Some(node) { self.next(node) } else { before };
        self.remove(node);
        let fits = {
            let tree = self.tree();
            !tree.is_host_including_ancestor(node, parent)
                && before.is_none_or(|before| tree.parent(before) == Some(parent))
        };
        if fits {
            mutation::insert(self.cx, parent, node, before, true);
            self.changes.push(Change::Inserted { node, parent, before });
        }
    }

    pub fn append(&mut self, node: NodeId, parent: NodeId) {
        self.insert(node, parent, None);
    }

    pub fn remove(&mut self, node: NodeId) {
        let Some(parent) = self.parent(node) else { return };
        let before = self.next(node);
        let locked = {
            let tree = self.tree();
            let is_locked = |node: &NodeId| {
                let value = tree.element(*node).and_then(|element| element.attr("contenteditable"));
                value.is_some_and(|value| value.eq_ignore_ascii_case("false"))
            };
            std::iter::once(node).chain(tree.descendants(node)).filter(is_locked).collect()
        };
        mutation::remove(self.cx, node, true);
        self.changes.push(Change::Removed { node, parent, before, locked });
    }

    /// Replaces a part of a text, from one offset to another.
    pub fn replace_text(&mut self, node: NodeId, from: u32, to: u32, new: &str) {
        let old = text::slice(&self.text(node), from, to.saturating_sub(from));
        if old.is_empty() && new.is_empty() {
            return;
        }
        if mutation::replace_data(self.cx, node, from, text::length(&old), new).is_ok() {
            self.changes.push(Change::Text { node, at: from, old, new: new.to_owned() });
        }
    }

    pub fn set_attribute(&mut self, element: NodeId, name: &str, new: Option<&str>) {
        let old = self.attribute(element, name);
        if old.as_deref() == new {
            return;
        }
        let outer = self.cx.world.is_styling.replace(true);
        match new {
            Some(value) => mutation::set_attr(self.cx, element, name, value),
            None => mutation::remove_attr(self.cx, element, name),
        }
        self.cx.world.is_styling.set(outer);
        let new = new.map(str::to_owned);
        self.changes.push(Change::Attribute { element, name: name.to_owned(), old, new });
    }

    /// Cuts a text in two, and returns the second one.
    pub fn split_text(&mut self, node: NodeId, offset: u32) -> NodeId {
        let all = self.text(node);
        let rest = text::slice(&all, offset, u32::MAX);
        let new = self.create_text(&rest);
        let Some(parent) = self.parent(node) else { return node };
        let after = (parent, self.index(node) + 1);
        let next = self.next(node);
        self.insert(new, parent, next);
        self.move_points(|point @ (container, at)| {
            if container == node && at > offset {
                (new, at - offset)
            } else if point == after {
                (container, at + 1)
            } else {
                point
            }
        });
        self.replace_text(node, offset, text::length(&all), "");
        new
    }

    /// Changes where all ranges start and end.
    fn move_points(&mut self, to: impl Fn(Point) -> Point) {
        let ranges = self.cx.world.ranges.borrow();
        for range in ranges.iter().filter_map(std::rc::Weak::upgrade) {
            range.move_to(&self.cx.world, to(range.start.get()), to(range.end.get()));
        }
    }

    /// Moves a node, and the ends of ranges beside it and in it along with it:
    /// <https://w3c.github.io/editing/docs/execCommand/#preserving-ranges>
    pub fn carry(&mut self, node: NodeId, parent: NodeId, before: Option<NodeId>) {
        let old = self.around(node).map(|[point, _]| point);
        let index = before.map_or_else(|| self.length(parent), |before| self.index(before));
        let ranges: Vec<_> = {
            let ranges = self.cx.world.ranges.borrow();
            let live = ranges.iter().filter_map(std::rc::Weak::upgrade);
            live.map(|range| (range.start.get(), range.end.get(), range)).collect()
        };
        let is_inside: Vec<[bool; 2]> = {
            let tree = self.tree();
            let is_inside = |(container, _): Point| tree.is_inclusive_descendant(container, node);
            ranges.iter().map(|(start, end, _)| [is_inside(*start), is_inside(*end)]).collect()
        };
        self.insert(node, parent, before);
        let place = |(mut container, mut at): Point, is_inside: bool| {
            if is_inside {
                return (container, at);
            }
            if container == parent && at > index {
                at += 1;
            }
            if let Some((old, from)) = old {
                if container == old && (at == from || at == from + 1) {
                    (container, at) = (parent, (at + index).saturating_sub(from));
                }
                if container == old && at > from + 1 {
                    at -= 1;
                }
            }
            (container, at.min(self.length(container)))
        };
        for ((start, end, range), [starts_inside, ends_inside]) in ranges.iter().zip(is_inside) {
            range.move_to(&self.cx.world, place(*start, starts_inside), place(*end, ends_inside));
        }
    }

    pub fn carry_children(&mut self, from: NodeId, to: NodeId) {
        for child in self.children(from) {
            self.carry(child, to, None);
        }
    }

    // `style` attributes.

    pub fn styles_of(&self, element: NodeId) -> Vec<DeclarationText> {
        let tree = self.tree();
        let text = tree.element(element).and_then(|element| element.style_attribute());
        text.map(declaration_texts).unwrap_or_default()
    }

    pub fn own_style(&self, element: NodeId, property: &str) -> Option<String> {
        crate::cssom::declaration::inline_value(self.cx, element, property)
    }

    /// Sets a property of an element, or removes it. Values that are not valid
    /// change nothing.
    pub fn set_style(&mut self, element: NodeId, property: &str, value: Option<&str>) {
        let mut list = self.styles_of(element);
        let before = list.len();
        match value.map(|value| value_text(property, value)) {
            Some(None) => return,
            Some(Some(value)) => {
                spook_css::remove_declaration(&mut list, property);
                list.push(DeclarationText { name: property.to_owned(), value, important: false });
            }
            None => {
                spook_css::remove_declaration(&mut list, property);
                if list.len() == before {
                    return;
                }
            }
        }
        let text = (!list.is_empty()).then(|| write_declarations(&list));
        self.set_attribute(element, "style", text.as_deref());
    }

    // Changes that are made of others.

    /// <https://w3c.github.io/editing/docs/execCommand/#set-the-tag-name>
    pub fn rename(&mut self, element: NodeId, name: &str) -> NodeId {
        if self.is(element, &[name]) {
            return element;
        }
        let Some(parent) = self.parent(element) else { return element };
        let new = self.create(name);
        let attributes = self.tree().element(element).map(|e| e.attributes.clone()).unwrap_or_default();
        for attribute in attributes {
            mutation::set_attribute(self.cx, new, attribute);
        }
        self.insert(new, parent, Some(element));
        self.carry_children(element, new);
        self.remove(element);
        new
    }

    /// Removes a `<br>` without effect that is right before a node.
    pub fn trim_before(&mut self, node: NodeId) {
        let Some(mut last) = self.previous(node) else { return };
        while let Some(child) = self.last(last) {
            last = child;
        }
        let parent = self.parent(node);
        self.trim(last, parent, false);
    }

    /// Removes a `<br>` without effect at the end of a node.
    pub fn trim_end(&mut self, node: NodeId) {
        let mut last = node;
        while let Some(child) = self.last(last) {
            last = child;
        }
        self.trim(last, Some(node), true);
    }

    fn trim(&mut self, from: NodeId, until: Option<NodeId>, with_wrappers: bool) {
        let mut last = from;
        while !self.is_extraneous_break(last) && Some(last) != until && self.is_invisible(last) {
            let Some(before) = self.before_in_tree(last) else { return };
            last = before;
        }
        if !self.is_editable(last) || !self.is_extraneous_break(last) {
            return;
        }
        if with_wrappers {
            while let Some(parent) =
                self.parent(last).filter(|parent| self.is_editable(*parent) && self.is_invisible(*parent))
            {
                last = parent;
            }
        }
        self.remove(last);
    }

    fn before_in_tree(&self, node: NodeId) -> Option<NodeId> {
        let tree = self.tree();
        let Some(previous) = tree.previous_sibling(node) else { return tree.parent(node) };
        std::iter::successors(Some(previous), |node| tree.last_child(*node)).last()
    }

    pub fn trim_both(&mut self, node: NodeId) {
        self.trim_before(node);
        self.trim_end(node);
    }

    fn append_break(&mut self, parent: NodeId) {
        let line_break = self.create("br");
        self.append(line_break, parent);
    }

    /// Whether two lines would become one if these were next to each other.
    fn needs_break(&self, last: Option<NodeId>, first: Option<NodeId>) -> bool {
        last.is_some_and(|last| self.is_inline(last)) && first.is_some_and(|first| self.is_inline(first))
    }

    /// Puts nodes beside each other into one next to them that `joins`, or else
    /// into a new parent:
    /// <https://w3c.github.io/editing/docs/execCommand/#wrap>
    pub fn wrap(
        &mut self,
        nodes: &[NodeId],
        joins: &dyn Fn(&Self, NodeId) -> bool,
        make: &mut dyn FnMut(&mut Self) -> Option<NodeId>,
    ) -> Option<NodeId> {
        if !nodes.iter().any(|node| self.is_visible(*node) || self.is(*node, &["br"])) {
            return None;
        }
        let mut nodes = nodes.to_vec();
        let (mut first, mut last) = (*nodes.first()?, *nodes.last()?);
        let original = self.parent(first)?;
        if self.is_inline(last)
            && !self.is(last, &["br"])
            && let Some(next) = self.next(last).filter(|next| self.is(*next, &["br"]))
        {
            nodes.push(next);
            last = next;
        }
        let mut before = Vec::new();
        while let Some(previous) = self.previous(first).filter(|node| self.is_invisible(*node)) {
            before.push(previous);
            first = previous;
        }
        before.reverse();
        nodes.splice(0..0, before);
        while let Some(next) = self.next(last).filter(|node| self.is_invisible(*node)) {
            nodes.push(next);
            last = next;
        }
        let is_joined = |editor: &Self, node: &NodeId| editor.is_editable(*node) && joins(editor, *node);
        let beside = self.previous(first).filter(|node| is_joined(self, node));
        let beside = beside.or_else(|| self.next(last).filter(|node| is_joined(self, node)));
        let new = match beside {
            Some(beside) => beside,
            None => make(self)?,
        };
        if self.parent(new).is_none() {
            self.insert(new, original, Some(first));
            if let Some([place, _]) = self.around(new) {
                self.move_points(|point| if point == place { (point.0, point.1 + 1) } else { point });
            }
        }
        let visible = |editor: &Self, mut nodes: &mut dyn Iterator<Item = NodeId>| {
            Iterator::find(&mut nodes, |node| editor.is_visible(*node))
        };
        let comes_first = self.tree().compare(new, first).is_lt();
        let is_line = self.is_inline(new);
        let own = self.children(new);
        if comes_first {
            let last = visible(self, &mut own.iter().rev().copied());
            let first = visible(self, &mut nodes.iter().copied());
            let has_break = own.last().is_some_and(|node| self.is(*node, &["br"]));
            if !is_line && !has_break && self.needs_break(last, first) {
                self.append_break(new);
            }
            for node in &nodes {
                self.carry(*node, new, None);
            }
        } else {
            let first = visible(self, &mut own.iter().copied());
            let last_node = visible(self, &mut nodes.iter().rev().copied());
            let has_break = self.is(last, &["br"]);
            if !is_line && !has_break && self.needs_break(last_node, first) {
                let line_break = self.create("br");
                let before = self.first(new);
                self.insert(line_break, new, before);
            }
            for node in nodes.iter().rev() {
                let before = self.first(new);
                self.carry(*node, new, before);
            }
        }
        if self.is_editable(original) && self.first(original).is_none() {
            self.remove(original);
        }
        if let Some(next) = self.next(new).filter(|node| is_joined(self, node)) {
            let (last, first) = (self.last(new), self.first(next));
            let has_break = last.is_some_and(|node| self.is(node, &["br"]));
            if !is_line && !has_break && self.needs_break(last, first) {
                self.append_break(new);
            }
            self.carry_children(next, new);
            self.remove(next);
        }
        self.trim_both(new);
        Some(new)
    }

    /// Whether a line starts before a node, or after it.
    fn is_beside_line_break(&self, node: NodeId, forward: bool) -> bool {
        let mut node = node;
        let mut offset = if forward { self.length(node) } else { 0 };
        while !self.is_block_boundary((node, offset)) {
            let beside = if forward { self.child(node, offset) } else { self.child_before(node, offset) };
            if beside.is_some_and(|child| self.is_visible(child)) {
                return false;
            }
            match beside {
                Some(child) => {
                    node = child;
                    offset = if forward { 0 } else { self.length(child) };
                }
                None => match self.around(node) {
                    Some([before, after]) => (node, offset) = if forward { after } else { before },
                    None => return true,
                },
            }
        }
        true
    }

    pub fn follows_line_break(&self, node: NodeId) -> bool {
        self.is_beside_line_break(node, false)
    }

    pub fn precedes_line_break(&self, node: NodeId) -> bool {
        self.is_beside_line_break(node, true)
    }

    /// Takes nodes beside each other out of their parent, which goes on before
    /// and after them if it has something else:
    /// <https://w3c.github.io/editing/docs/execCommand/#split-the-parent>
    pub fn split_parent(&mut self, nodes: &[NodeId]) {
        let (Some(first), Some(last)) = (nodes.first().copied(), nodes.last().copied()) else { return };
        let Some(original) = self.parent(first).filter(|parent| self.is_editable(*parent)) else { return };
        let Some(outer) = self.parent(original) else { return };
        let has_first = self.first(original) == Some(first);
        let has_last = self.last(original) == Some(last);
        if has_first {
            self.trim_before(original);
        }
        let follows = has_first && self.follows_line_break(original);
        let precedes = has_last && self.precedes_line_break(original);
        if !has_first && has_last {
            for node in nodes.iter().rev() {
                let before = self.next(original);
                self.carry(*node, outer, before);
            }
            self.break_after(last, precedes);
            self.trim_end(original);
            return;
        }
        if !has_first {
            let Some(copy) = mutation::clone(self.cx, original, original, false) else { return };
            self.set_attribute(original, "id", None);
            self.insert(copy, outer, Some(original));
            while let Some(child) = self.first(original).filter(|child| *child != first) {
                self.carry(child, copy, None);
            }
        }
        for node in nodes {
            self.carry(*node, outer, Some(original));
        }
        if follows && !self.follows_line_break(first) {
            let line_break = self.create("br");
            self.insert(line_break, outer, Some(first));
        }
        if self.is_inline(last)
            && !self.is(last, &["br"])
            && !self.is_inline(original)
            && let Some(line_break) = self.first(original).filter(|child| self.is(*child, &["br"]))
        {
            self.remove(line_break);
        }
        if self.first(original).is_none() {
            self.remove(original);
            self.break_after(last, precedes);
        } else {
            self.trim_before(original);
        }
        if self.next(last).is_none()
            && let Some(parent) = self.parent(last)
        {
            self.trim_end(parent);
        }
    }

    fn break_after(&mut self, node: NodeId, had_one: bool) {
        if had_one
            && !self.precedes_line_break(node)
            && let Some(parent) = self.parent(node)
        {
            let (line_break, before) = (self.create("br"), self.next(node));
            self.insert(line_break, parent, before);
        }
    }

    /// Removes a node but not what is in it.
    pub fn unwrap(&mut self, node: NodeId) {
        let children = self.children(node);
        if children.is_empty() {
            self.remove(node);
        } else {
            self.split_parent(&children);
        }
    }

    // Blocks.

    fn is_block_start(&self, (node, offset): Point) -> bool {
        if offset == 0 {
            return self.parent(node).is_none();
        }
        let before = self.child_before(node, offset);
        before.is_some_and(|n| (self.is_block(n) || self.is(n, &["br"])) && self.is_visible(n))
    }

    fn is_block_end(&self, (node, offset): Point) -> bool {
        self.parent(node).is_none() && offset == self.length(node)
            || self.child(node, offset).is_some_and(|n| self.is_block(n) && self.is_visible(n))
    }

    fn is_block_boundary(&self, point: Point) -> bool {
        self.is_block_start(point) || self.is_block_end(point)
    }

    /// Makes a range be around whole blocks and lines:
    /// <https://w3c.github.io/editing/docs/execCommand/#block-extend>
    pub fn block_extended(&self, ends: (Point, Point)) -> (Point, Point) {
        self.block_extended_in(ends, None)
    }

    pub(super) fn block_extended_in(
        &self,
        (start, end): (Point, Point),
        boundary: Option<NodeId>,
    ) -> (Point, Point) {
        let item = |node: NodeId| {
            let around = self.inclusive_ancestors(node);
            around
                .into_iter()
                .take_while(|node| Some(*node) != boundary)
                .filter(|node| self.is(*node, &["li"]))
                .last()
                .and_then(|item| self.around(item))
        };
        let up = |point: Point, forward: bool| {
            if Some(point.0) == boundary {
                return None;
            }
            let [before, after] = self.around(point.0)?;
            Some(if forward { after } else { before })
        };
        let mut start = item(start.0).map_or(start, |[before, _]| before);
        if !self.is_block_start(start) {
            loop {
                if start.1 > 0 {
                    start.1 -= 1;
                } else {
                    let Some(outer) = up(start, false) else { break };
                    start = outer;
                }
                if self.is_block_boundary(start) {
                    break;
                }
            }
        }
        while start.1 == 0
            && let Some(outer) = up(start, false)
        {
            start = outer;
        }
        let mut end = item(end.0).map_or(end, |[_, after]| after);
        if !self.is_block_end(end) {
            loop {
                if end.1 < self.length(end.0) {
                    end.1 += 1;
                } else {
                    let Some(outer) = up(end, true) else { break };
                    end = outer;
                }
                if self.is_block_boundary(end) {
                    break;
                }
            }
        }
        while end.1 == self.length(end.0)
            && let Some(outer) = up(end, true)
        {
            end = outer;
        }
        (start, end)
    }

    /// Puts a node into a parent that can have it:
    /// <https://w3c.github.io/editing/docs/execCommand/#fix-disallowed-ancestors>
    pub fn fix_ancestors(&mut self, node: NodeId) {
        let Some(host) = self.host_of(node).filter(|host| *host != node) else { return };
        let around = self.inclusive_ancestors(node);
        let mut inside = around.iter().skip(1).take_while(|outer| **outer != host).chain([&host]);
        if inside.any(|outer| self.is_allowed_in(node, *outer)) {
            return self.lift(node);
        }
        if self.is(node, &["dd", "dt"]) {
            let joins = |editor: &Self, node| editor.is(node, &["dl"]) && !editor.has_attributes(node);
            self.wrap(&[node], &joins, &mut |editor| Some(editor.create("dl")));
            return;
        }
        if !self.takes(host, "p") || !self.is_paragraph_breaker(node) {
            return;
        }
        let name = self.separator();
        let node = self.rename(node, name);
        self.lift(node);
        for child in self.children(node) {
            if self.is_paragraph_breaker(child) {
                let values = self.record_values(&[child]);
                self.split_parent(&[child]);
                self.restore_values(&values);
            }
        }
    }

    /// Splits what is around a node until it can be there.
    fn lift(&mut self, node: NodeId) {
        let values = self.record_values(&[node]);
        while let Some(parent) = self.parent(node).filter(|parent| !self.is_allowed_in(node, *parent)) {
            let Some(outer) = self.parent(parent).filter(|_| self.is_editable(parent)) else { break };
            self.split_parent(&[node]);
            if self.parent(node) != Some(outer) {
                break;
            }
        }
        self.restore_values(&values);
    }

    /// Takes the lists out of an item, to be beside it:
    /// <https://w3c.github.io/editing/docs/execCommand/#normalize-sublists>.
    /// Returns whether it had any.
    pub fn normalize_sublists(&mut self, item: NodeId) -> bool {
        if !self.is(item, &["li"]) || !self.is_editable(item) {
            return false;
        }
        let Some(parent) = self.parent(item).filter(|parent| self.is_editable(*parent)) else {
            return false;
        };
        let mut had_any = false;
        let mut new: Option<NodeId> = None;
        while self.children(item).into_iter().any(|child| self.is(child, &["ol", "ul"])) {
            let Some(child) = self.last(item) else { break };
            had_any = true;
            let is_blank = self.is_text(child) && self.text(child).trim_ascii().is_empty();
            if self.is(child, &["ol", "ul"]) || new.is_none() && is_blank {
                new = None;
                let before = self.next(item);
                self.carry(child, parent, before);
            } else {
                let into = match new {
                    Some(into) => into,
                    None => {
                        let (into, before) = (self.create("li"), self.next(item));
                        self.insert(into, parent, before);
                        into
                    }
                };
                new = Some(into);
                let before = self.first(into);
                self.carry(child, into, before);
            }
        }
        had_any
    }
}
