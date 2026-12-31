//! Commands for lines and lists:
//! <https://w3c.github.io/editing/docs/execCommand/#block-formatting-commands>

use super::Editor;
use crate::dom::range::Point;
use spook_dom::NodeId;

const LISTS: &[&str] = &["ol", "ul"];

/// What `formatBlock` can make.
const FORMATS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "div",
    "dl",
    "dt",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "main",
    "nav",
    "p",
    "pre",
    "section",
];

/// Parts of a page that `formatBlock` replaces.
const SECTIONS: &[&str] = &["article", "aside", "footer", "header", "hgroup", "main", "nav", "section"];

/// What kind of list the selection is in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ListState {
    None,
    All(&'static str),
    /// Parts of it are in one of these.
    Some {
        ordered: bool,
        unordered: bool,
    },
}

/// Whether a property is one of `margin` or the like, or a part of them.
fn is_part_of(property: &str, names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| property.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
}

impl Editor<'_, '_> {
    /// <https://w3c.github.io/editing/docs/execCommand/#indentation-element>
    pub fn is_indentation(&self, node: NodeId) -> bool {
        self.is(node, &["blockquote"])
            || self.is(node, &["div"])
                && self.styles_of(node).iter().any(|style| is_part_of(&style.name, &["margin"]))
    }

    fn is_simple_indentation(&self, node: NodeId) -> bool {
        let has_others = {
            let tree = self.tree();
            let Some(element) = tree.element(node) else { return false };
            element.attributes.iter().any(|attribute| !matches!(attribute.name.as_str(), "style" | "dir"))
        };
        !has_others
            && self.is_indentation(node)
            && self
                .styles_of(node)
                .iter()
                .all(|style| is_part_of(&style.name, &["margin", "border", "padding"]))
    }

    pub fn has_editable_inside(&self, node: NodeId) -> bool {
        let tree = self.tree();
        tree.descendants(node).any(|inner| inner != node && self.is_editable(inner))
    }

    fn is_in_list(&self, node: NodeId) -> bool {
        self.parent(node).is_some_and(|parent| self.is(parent, LISTS))
    }

    /// Takes runs of siblings from the start of a list, as long as `goes_on`.
    fn take_run(&self, nodes: &mut Vec<NodeId>, goes_on: impl Fn(NodeId, NodeId) -> bool) -> Vec<NodeId> {
        let mut count = 1.min(nodes.len());
        while count < nodes.len()
            && self.next(nodes[count - 1]) == Some(nodes[count])
            && goes_on(nodes[count - 1], nodes[count])
        {
            count += 1;
        }
        nodes.drain(..count).collect()
    }

    /// Makes the items that the selection starts and ends in have no lists.
    /// Returns those that had some.
    fn normalize_items(&mut self, boundary: Option<NodeId>) -> Vec<NodeId> {
        let (start, end) = self.ends();
        let ancestors =
            |node| self.inclusive_ancestors(node).into_iter().take_while(move |n| Some(*n) != boundary);
        let mut items: Vec<_> = ancestors(start.0).collect();
        for node in ancestors(end.0) {
            if !items.contains(&node) {
                items.push(node);
            }
        }
        // Only those that are selected with what is in their list stay together.
        let nearest = |node| ancestors(node).find(|outer| self.is(*outer, &["li"]));
        let (first, last) = (nearest(start.0), nearest(end.0));
        let whole = first
            .filter(|first| start.0 != *first && last.is_some_and(|last| self.is_ancestor(*first, last)));
        items.retain(|item| self.normalize_sublists(*item) && whole == Some(*item));
        items
    }

    /// Puts lists back into the items that they were in.
    fn nest_items(&mut self, items: &[NodeId]) {
        for item in items {
            while self.is(*item, &["li"])
                && self.is_in_list(*item)
                && let Some(next) = self.next(*item).filter(|next| self.is(*next, LISTS))
            {
                self.carry(next, *item, None);
            }
        }
    }

    fn extended(&self) -> (Point, Point) {
        self.block_extended(self.ends())
    }

    // Indenting.

    // Resolve the nearest items before block extension promotes the range
    // to an enclosing list item. Also accept ranges around whole children.
    fn selected_items(&self) -> Option<(NodeId, Vec<NodeId>)> {
        let (start, end) = self.ends();
        let item = |(node, offset): Point, first| {
            if self.is(node, LISTS) && start != end {
                return if first { self.child(node, offset) } else { self.child_before(node, offset) };
            }
            self.inclusive_ancestors(node)
                .into_iter()
                .take_while(|n| self.is_editable(*n))
                .find(|n| self.is(*n, &["li"]))
        };
        let first = item(start, true)?;
        let last = item(end, false)?;
        let list = self.parent(first)?;
        if !self.is(list, LISTS) || self.parent(last) != Some(list) {
            return None;
        }
        let mut items = Vec::new();
        let mut node = first;
        loop {
            if self.is(node, &["li"]) {
                items.push(node);
            } else if !self.is_text(node) || !self.text(node).trim_ascii().is_empty() {
                return None;
            }
            if node == last {
                break;
            }
            node = self.next(node)?;
        }
        (!items.is_empty()).then_some((list, items))
    }

    fn change_item_depth(&mut self, indent: bool) -> bool {
        let Some((list, items)) = self.selected_items() else { return false };
        let first = items[0];
        let last = *items.last().unwrap();
        let name = if self.is(list, &["ol"]) { "ol" } else { "ul" };
        let blank = |n| self.is_text(n) && self.text(n).trim_ascii().is_empty();
        let mut previous = self.previous(first);
        while let Some(node) = previous.filter(|n| blank(*n)) {
            previous = self.previous(node);
        }
        let parent = if indent { previous } else { self.parent(list) };
        let Some(owner) = parent.filter(|n| self.is(*n, &["li"])) else {
            return indent;
        };
        if !self.in_same_host(first, owner) || !self.is_editable(owner) || self.tree().is_inert(owner) {
            return true;
        }
        let ((start, _), (end, _)) = self.ends();
        let whole = start == list && end == list;
        if indent {
            // HTML lists contain items. The sublist belongs to the preceding
            // item, and can continue an existing list of the same kind.
            let mut tail = self.last(owner);
            while let Some(node) = tail.filter(|n| blank(*n)) {
                tail = self.previous(node);
            }
            let target = if let Some(node) = tail.filter(|n| self.is(*n, &[name])) {
                if !self.in_same_host(first, node) || self.tree().is_inert(node) {
                    return true;
                }
                node
            } else {
                let node = self.create(name);
                self.append(node, owner);
                node
            };
            for item in items {
                self.carry(item, target, None);
            }
        } else {
            let Some(outer) = self.parent(owner).filter(|n| self.is(*n, LISTS)) else { return false };
            // What comes after the list in its item has to stay after it, so
            // that item is split.
            if std::iter::successors(self.next(list), |n| self.next(*n)).any(|n| !blank(n)) {
                return false;
            }
            if !self.in_same_host(first, outer) || !self.is_editable(list) {
                return true;
            }
            // Following siblings must still read after the promoted items.
            let suffix: Vec<_> =
                self.children(list).into_iter().skip(self.index(last) as usize + 1).collect();
            if suffix.iter().any(|n| !blank(*n)) {
                let sublist = self.create(name);
                self.append(sublist, last);
                for node in suffix {
                    self.carry(node, sublist, None);
                }
            }
            let before = self.next(owner);
            for item in items {
                self.carry(item, outer, before);
            }
            if self
                .children(list)
                .into_iter()
                .all(|n| self.is_text(n) && self.text(n).trim_ascii().is_empty())
            {
                self.remove(list);
            }
        }
        if whole {
            self.place((first, 0), (last, self.length(last)));
        }
        true
    }

    fn indent_nodes(&mut self, nodes: &[NodeId]) {
        let Some(first) = nodes.first().copied() else { return };
        let list = self.parent(first).and_then(|parent| LISTS.iter().find(|name| self.is(parent, &[name])));
        if let Some(name) = list {
            self.wrap(nodes, &|editor, node| editor.is(node, &[name]), &mut |editor| {
                Some(editor.create(name))
            });
            return;
        }
        let new =
            self.wrap(nodes, &Self::is_simple_indentation, &mut |editor| Some(editor.create("blockquote")));
        if let Some(new) = new {
            self.fix_ancestors(new);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-indent-command>
    pub fn indent(&mut self) {
        if self.change_item_depth(true) {
            return;
        }
        let host = super::nodes::outer_host(&self.tree(), self.ends().0.0);
        let nested = self.normalize_items(host);
        let mut nodes = self.contained_tops(self.list_range(), |editor, node| {
            editor.is_editable(node)
                && (editor.is_allowed_in_name(node, "div") || editor.is_allowed_in_name(node, "ol"))
        });
        let first = nodes.iter().copied().find(|node| self.is_visible(*node));
        if let Some(first) = first.filter(|node| self.is(*node, &["li"]) && self.is_in_list(*node)) {
            let mut sibling = self.previous(first);
            while let Some(node) = sibling.filter(|node| self.is_invisible(*node)) {
                sibling = self.previous(node);
            }
            if let Some(sibling) = sibling {
                self.normalize_sublists(sibling);
            }
        }
        while !nodes.is_empty() {
            let run = self.take_run(&mut nodes, |_, _| true);
            self.indent_nodes(&run);
        }
        self.nest_items(&nested);
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#outdent>
    pub fn outdent(&mut self, node: NodeId) {
        if !self.is_editable(node) {
            return;
        }
        if self.is_simple_indentation(node) {
            return self.unwrap(node);
        }
        if self.is_indentation(node) {
            self.set_attribute(node, "dir", None);
            for style in self.styles_of(node) {
                if is_part_of(&style.name, &["margin", "border", "padding"]) {
                    self.set_style(node, &style.name, None);
                }
            }
            self.rename(node, "div");
            return;
        }
        // The nearest one that can go, or the nearest one at all.
        let climb = |ends: &dyn Fn(&Self, NodeId) -> bool| {
            let mut path = Vec::new();
            let mut current = self.parent(node);
            while let Some(outer) = current.filter(|outer| {
                self.is_element(*outer)
                    && self.is_editable(*outer)
                    && !ends(self, *outer)
                    && !self.is(*outer, LISTS)
            }) {
                path.push(outer);
                current = self.parent(outer);
            }
            let found = current.filter(|outer| self.is_editable(*outer) && ends(self, *outer));
            found.map(|found| (found, path))
        };
        let found = climb(&Self::is_simple_indentation).or_else(|| climb(&Self::is_indentation));
        let Some((original, mut path)) = found else {
            if self.is(node, LISTS) {
                self.dissolve_list(node);
            }
            return;
        };
        path.push(original);
        while let Some(current) = path.pop() {
            let target = path.last().copied().unwrap_or(node);
            if self.is_inline(target)
                && !self.is(target, &["br"])
                && let Some(line_break) = self.next(target).filter(|next| self.is(*next, &["br"]))
            {
                self.remove(line_break);
            }
            let children = self.children(current);
            let at = children.iter().position(|child| *child == target).unwrap_or(children.len());
            self.indent_nodes(&children[..at]);
            self.indent_nodes(children.get(at + 1..).unwrap_or_default());
        }
        self.outdent(original);
    }

    /// Makes the items of a list be where it was.
    fn dissolve_list(&mut self, list: NodeId) {
        for name in ["reversed", "start", "type"] {
            self.set_attribute(list, name, None);
        }
        let children = self.children(list);
        if self.has_attributes(list) && !self.is_in_list(list) {
            self.rename(list, "div");
        } else {
            let values = self.record_values(&children);
            self.unwrap(list);
            self.restore_values(&values);
        }
        for child in children {
            self.fix_ancestors(child);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-outdent-command>
    pub fn outdent_selection(&mut self) {
        if self.change_item_depth(false) {
            return;
        }
        let host = super::nodes::outer_host(&self.tree(), self.ends().0.0);
        let nested = self.normalize_items(host);
        let mut nodes = self.contained_tops(self.list_range(), |editor, node| {
            editor.is_editable(node)
                && (!editor.has_editable_inside(node)
                    || editor.is(node, LISTS)
                    || editor.is(node, &["li"]) && editor.is_in_list(node))
        });
        while let Some(first) = nodes.first().copied() {
            if self.is(first, LISTS) || !self.is_in_list(first) {
                nodes.remove(0);
                self.outdent(first);
                continue;
            }
            let run = self.take_run(&mut nodes, |_, next| !self.is(next, LISTS));
            self.leave_parent(&run);
        }
        self.nest_items(&nested);
    }

    /// Moves nodes out of their parent, and makes them fit there.
    fn leave_parent(&mut self, nodes: &[NodeId]) {
        let values = self.record_values(nodes);
        self.split_parent(nodes);
        for node in nodes {
            self.fix_ancestors(*node);
        }
        self.restore_values(&values);
    }

    // Lists.

    /// The lines of the selection that can be items.
    fn list_range(&self) -> (Point, Point) {
        let (start, end) = self.ends();
        let host = super::nodes::outer_host(&self.tree(), start.0);
        self.block_extended_in((start, end), host)
    }

    // A partial text selection can move a whole paragraph, including
    // protected descendants outside the original selection.
    pub(super) fn can_toggle_list(&self) -> bool {
        let (start, end) = self.ends();
        let tree = self.tree();
        let Some(host) = super::nodes::outer_host(&tree, start.0) else { return false };
        let editable = |node| !tree.is_inert(node) && super::nodes::outer_host(&tree, node) == Some(host);
        if self.is_plain_text(host) || !editable(start.0) || !editable(end.0) {
            return false;
        }
        let (from, to) = self.list_range();
        self.contained(from, to).into_iter().all(|node| tree.element(node).is_none() || editable(node))
    }

    fn list_nodes(&self) -> Vec<NodeId> {
        self.contained_tops(self.list_range(), |editor, node| {
            editor.is_editable(node)
                && !editor.is_indentation(node)
                && (editor.is(node, LISTS)
                    || editor.is_in_list(node)
                    || editor.is_allowed_in_name(node, "li"))
        })
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#selection's-list-state>
    pub fn list_state(&self) -> ListState {
        if !self.can_toggle_list() {
            return ListState::None;
        }
        if let Some((list, _)) = self.selected_items() {
            return ListState::All(if self.is(list, &["ol"]) { "ol" } else { "ul" });
        }
        self.state_of(&self.with_lists(self.list_nodes()))
    }

    /// Whether the selection starts right in an item that has lists, and does not
    /// go beyond it.
    fn is_in_item_with_lists(&self, boundary: Option<NodeId>) -> bool {
        let (start, end) = self.ends();
        let around = self.inclusive_ancestors(start.0).into_iter();
        let item = around
            .take_while(|outer| Some(*outer) != boundary && !self.is(*outer, LISTS))
            .find(|outer| self.is(*outer, &["li"]));
        item.is_some_and(|item| {
            self.is_in_list(item)
                && self.tree().is_inclusive_descendant(end.0, item)
                && self.children(item).into_iter().any(|child| self.is(child, LISTS))
        })
    }

    /// The items instead of their lines, if those have lists beside them.
    fn with_lists(&self, nodes: Vec<NodeId>) -> Vec<NodeId> {
        let mut found: Vec<NodeId> = Vec::new();
        for node in nodes {
            let item = self.parent(node).filter(|item| {
                self.is(*item, &["li"])
                    && self.is_in_list(*item)
                    && self.is_editable(*item)
                    && self.is_inline(node)
                    && self.children(*item).into_iter().any(|child| self.is(child, LISTS))
            });
            let node = item.unwrap_or(node);
            if !found.contains(&node) {
                found.push(node);
            }
        }
        found
    }

    fn state_of(&self, nodes: &[NodeId]) -> ListState {
        if nodes.is_empty() {
            return ListState::None;
        }
        let is_part = |node: NodeId, name: &str| {
            let is = |node: Option<NodeId>| node.is_some_and(|node| self.is(node, &[name]));
            let parent = self.parent(node);
            let item = parent.filter(|parent| self.is(*parent, &["li"]));
            is(Some(node)) || is(parent) || is(item.and_then(|item| self.parent(item)))
        };
        let is_around = |node: NodeId, name: &str| {
            let tree = self.tree();
            tree.descendants(node).any(|inner| self.is(inner, &[name]))
        };
        for (name, other) in [("ol", "ul"), ("ul", "ol")] {
            if nodes.iter().all(|node| is_part(*node, name))
                && !nodes.iter().any(|node| is_around(*node, other))
            {
                return ListState::All(name);
            }
        }
        let any = |name: &str| nodes.iter().any(|node| is_part(*node, name) || is_around(*node, name));
        match (any("ol"), any("ul")) {
            (false, false) => ListState::None,
            (ordered, unordered) => ListState::Some { ordered, unordered },
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#toggle-lists>
    pub fn toggle_list(&mut self, name: &'static str) {
        // A partial selection in sibling items changes their immediate
        // marker, not the lists inside them or the items enclosing them.
        if let Some((list, items)) = self.selected_items()
            && !self.is(list, &[name])
        {
            if !self.is_editable(list) {
                return;
            }
            let first = items[0];
            let last = items[items.len() - 1];
            let (start, end) = self.ends();
            let children = self.children(list);
            let left = self.index(first) as usize;
            let right = self.index(last) as usize + 1;
            let run = &children[left..right];
            if run.len() == children.len() {
                let new = self.rename(list, name);
                for attr in ["type", "start", "reversed"] {
                    self.set_attribute(new, attr, None);
                }
            } else {
                let Some(parent) = self.parent(list) else { return };
                // Keep an untouched edge in its original wrapper. Only a
                // middle run needs a second copy of the source marker.
                let before = if left == 0 {
                    Some(list)
                } else if right == children.len() {
                    self.next(list)
                } else {
                    let tail = &children[right..];
                    {
                        let tree = self.tree();
                        let locked = |n| tree.is_inert(n) || !self.in_same_host(n, list);
                        if tail.iter().any(|&n| locked(n) || tree.descendants(n).any(locked)) {
                            return;
                        }
                    }
                    let Some(copy) = crate::dom::mutation::clone(self.cx, list, list, false) else {
                        return;
                    };
                    self.set_attribute(copy, "id", None);
                    self.insert(copy, parent, self.next(list));
                    for &child in tail {
                        self.carry(child, copy, None);
                    }
                    Some(copy)
                };
                let new = self.create(name);
                self.insert(new, parent, before);
                for &child in run {
                    self.carry(child, new, None);
                }
            }
            let from = if start.0 == list { (first, 0) } else { start };
            let to = if end.0 == list { (last, self.length(last)) } else { end };
            self.place(from, to);
            return;
        }
        let is_on = self.state_of(&self.list_nodes()) == ListState::All(name);
        let other = if name == "ol" { "ul" } else { "ol" };
        // An item that becomes one of another kind keeps the lists in it.
        let boundary = super::nodes::outer_host(&self.tree(), self.ends().0.0);
        let stays = !is_on && self.is_in_item_with_lists(boundary);
        let nested = if stays { Vec::new() } else { self.normalize_items(boundary) };
        let (start, end) = self.list_range();
        if !is_on {
            let lists = self.contained(start, end).into_iter();
            let lists: Vec<NodeId> =
                lists.filter(|node| self.is(*node, &[other]) && self.is_editable(*node)).collect();
            for list in lists {
                let beside = [self.previous(list), self.next(list)];
                if beside.into_iter().flatten().any(|node| self.is(node, &[name]) && self.is_editable(node)) {
                    let children = self.children(list);
                    let values = self.record_values(&children);
                    self.split_parent(&children);
                    self.wrap(&children, &|editor, node| editor.is(node, &[name]), &mut |_| None);
                    self.restore_values(&values);
                } else {
                    self.rename(list, name);
                }
            }
        }
        let mut nodes = self.list_nodes();
        if is_on {
            while let Some(first) = nodes.first().copied() {
                if self.is(first, &[name]) {
                    nodes.remove(0);
                    self.outdent(first);
                    continue;
                }
                let run = self.take_run(&mut nodes, |_, next| !self.is(next, &[name]));
                self.leave_parent(&run);
            }
            return self.nest_items(&nested);
        }
        nodes.retain(|node| !self.is(*node, LISTS) || self.is_in_list(*node));
        if stays {
            nodes = self.with_lists(nodes);
        }
        while !nodes.is_empty() {
            let items = self.take_items(&mut nodes);
            self.make_list(&items, name, other);
        }
        self.nest_items(&nested);
    }

    /// Makes items of the next lines beside each other.
    fn take_items(&mut self, nodes: &mut Vec<NodeId>) -> Vec<NodeId> {
        let mut items: Vec<NodeId> = Vec::new();
        while let Some(first) = nodes.first().copied() {
            if items.last().is_some_and(|last| self.next(*last) != Some(first)) {
                break;
            }
            if self.is(first, &["p", "div"]) {
                nodes.remove(0);
                items.push(self.rename(first, "li"));
            } else if self.is(first, &["li", "ol", "ul"]) {
                items.push(nodes.remove(0));
            } else {
                let run = self.take_run(nodes, |last, next| {
                    self.is_inline(next) && self.is_inline(last) && !self.is(last, &["br"])
                });
                let item = self.wrap(&run, &|_, _| false, &mut |editor| Some(editor.create("li")));
                items.extend(item);
            }
        }
        items
    }

    fn make_list(&mut self, items: &[NodeId], name: &'static str, other: &str) {
        let Some(parent) = items.first().and_then(|first| self.parent(*first)) else { return };
        if self.is(parent, &[name]) || items.iter().all(|item| self.is(*item, LISTS)) {
            return;
        }
        let joins = |editor: &Self, node: NodeId| editor.is(node, &[name]);
        if self.is(parent, &[other]) {
            let values = self.record_values(items);
            self.split_parent(items);
            self.wrap(items, &joins, &mut |editor| Some(editor.create(name)));
            return self.restore_values(&values);
        }
        let new = self.wrap(items, &joins, &mut |editor| {
            let before = editor.previous(parent).filter(|list| {
                editor.is_editable(parent)
                    && editor.is_simple_indentation(parent)
                    && editor.is(*list, &[name])
                    && editor.is_editable(*list)
            });
            let Some(list) = before else { return Some(editor.create(name)) };
            if let Some(last) = editor.last(list) {
                editor.normalize_sublists(last);
            }
            let last =
                editor.last(list).filter(|last| editor.is(*last, &[name]) && editor.is_editable(*last));
            last.or_else(|| {
                let new = editor.create(name);
                editor.append(new, list);
                Some(new)
            })
        });
        if let Some(new) = new {
            self.fix_ancestors(new);
        }
    }

    // Aligning.

    /// <https://w3c.github.io/editing/docs/execCommand/#alignment-value>
    fn alignment(&self, node: NodeId) -> String {
        let block = self.inclusive_ancestors(node).into_iter().find(|node| {
            self.is_element(*node)
                && self
                    .style(*node, "display")
                    .is_none_or(|d| !matches!(d.as_str(), "inline" | "none" | "contents"))
        });
        let Some(block) = block else { return "left".to_owned() };
        let align = self.style(block, "text-align").unwrap_or_default();
        let align = align.strip_prefix("-webkit-").unwrap_or(&align).to_owned();
        let is_reversed = self.style(block, "direction").is_some_and(|direction| direction == "rtl");
        match (align.as_str(), is_reversed) {
            ("start", true) | ("end", false) => "right",
            ("center" | "justify" | "right", _) => return align,
            _ => "left",
        }
        .to_owned()
    }

    fn leaves(&self) -> Vec<NodeId> {
        let (start, end) = self.extended();
        let nodes = self.contained(start, end).into_iter();
        nodes
            .filter(|node| self.is_editable(*node) && self.first(*node).is_none() && self.is_visible(*node))
            .collect()
    }

    /// Whether all lines are aligned like this, and whether only some are.
    pub fn is_aligned(&self, value: &str) -> (bool, bool) {
        let leaves = self.leaves();
        let count = leaves.iter().filter(|leaf| self.alignment(**leaf) == value).count();
        (count != 0 && count == leaves.len(), count != 0 && count != leaves.len())
    }

    pub fn alignment_value(&self) -> String {
        self.leaves().first().map_or_else(|| "left".to_owned(), |leaf| self.alignment(*leaf))
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#justify-the-selection>
    pub fn justify(&mut self, value: &'static str) {
        let (start, end) = self.extended();
        for node in self.contained(start, end) {
            if !self.is_element(node) || !self.is_editable(node) {
                continue;
            }
            let has_align = self.name(node).is_some() && self.attribute(node, "align").is_some();
            let has_style = self.styles_of(node).iter().any(|style| style.name == "text-align");
            if !(has_align || has_style || self.is(node, &["center"])) {
                continue;
            }
            self.set_attribute(node, "align", None);
            self.set_style(node, "text-align", None);
            if self.is(node, &["div", "span", "center"]) && !self.has_attributes(node) {
                self.unwrap(node);
            } else if self.is(node, &["center"]) {
                self.rename(node, "div");
            }
        }
        let mut nodes = self.contained_tops(self.extended(), |editor, node| {
            editor.is_editable(node)
                && editor.is_allowed_in_name(node, "div")
                && editor.alignment(node) != value
        });
        let joins = |editor: &Self, node: NodeId| {
            let names: Vec<String> = {
                let tree = editor.tree();
                let Some(element) = tree.element(node).filter(|element| element.is_html("div")) else {
                    return false;
                };
                element.attributes.iter().map(|attribute| attribute.name.clone()).collect()
            };
            let fits = |name: &String| match name.as_str() {
                "align" => {
                    editor.attribute(node, "align").is_some_and(|align| align.eq_ignore_ascii_case(value))
                }
                "style" => {
                    matches!(editor.styles_of(node).as_slice(), [style] if style.name == "text-align" && style.value == value)
                }
                _ => false,
            };
            !names.is_empty() && names.iter().all(fits)
        };
        while !nodes.is_empty() {
            let run = self.take_run(&mut nodes, |_, _| true);
            self.wrap(&run, &joins, &mut |editor| {
                let new = editor.create("div");
                editor.set_style(new, "text-align", Some(value));
                Some(new)
            });
        }
    }

    // What kind of block lines are in.

    fn is_format(&self, node: NodeId) -> bool {
        self.is(node, FORMATS) && self.is_editable(node) && !self.has_blocks(node)
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command>
    pub fn format_block(&mut self, value: &str) -> bool {
        let value = value.strip_prefix('<').and_then(|v| v.strip_suffix('>')).unwrap_or(value);
        let value = value.to_ascii_lowercase();
        let Some(name) = FORMATS.iter().copied().find(|name| *name == value) else { return false };
        let mut nodes = self.contained_tops(self.extended(), |editor, node| {
            editor.is_editable(node)
                && (editor.is_plain_line_container(node)
                    || editor.is(node, SECTIONS)
                    || editor.is_allowed_in_name(node, "p")
                    || editor.is(node, &["dd", "dt"]))
                && !editor.has_blocks(node)
        });
        let values = self.record_values(&nodes);
        for node in &nodes {
            loop {
                let around = self.inclusive_ancestors(*node).into_iter().skip(1);
                let mut around = around.take_while(|outer| self.in_same_host(*outer, *node));
                let parent = self.parent(*node);
                if !around.any(|outer| self.is_format(outer)) {
                    break;
                }
                self.split_parent(&[*node]);
                if self.parent(*node) == parent {
                    break;
                }
            }
        }
        self.restore_values(&values);
        let joins = |editor: &Self, node: NodeId| {
            !matches!(name, "div" | "p") && editor.is(node, &[name]) && !editor.has_attributes(node)
        };
        while let Some(first) = nodes.first().copied() {
            let is_replaced = |editor: &Self, node: NodeId| {
                editor.is(node, SECTIONS)
                    || editor.is_line_container(node) && !editor.is(node, &["listing", "xmp"])
            };
            let run = if is_replaced(self, first) {
                nodes.remove(0);
                let children = self.children(first);
                let values = self.record_values(&children);
                self.unwrap(first);
                self.restore_values(&values);
                children
            } else {
                self.take_run(&mut nodes, |last, next| !is_replaced(self, next) && !self.is(last, &["br"]))
            };
            let new = self.wrap(&run, &joins, &mut |editor| Some(editor.create(name)));
            if let Some(new) = new {
                self.fix_ancestors(new);
            }
        }
        true
    }

    fn format_of(&self, leaf: NodeId) -> String {
        let mut node = leaf;
        while !self.is(node, FORMATS)
            && let Some(parent) =
                self.parent(node).filter(|p| self.is_editable(*p) && self.in_same_host(node, *p))
        {
            node = parent;
        }
        if self.is_format(node) { self.name(node).unwrap_or_default() } else { String::new() }
    }

    pub fn block_format(&self) -> String {
        self.leaves().first().map(|leaf| self.format_of(*leaf)).unwrap_or_default()
    }

    pub fn is_block_format_mixed(&self) -> bool {
        let leaves = self.leaves();
        let first = leaves.first().map(|leaf| self.format_of(*leaf));
        leaves.iter().any(|leaf| Some(self.format_of(*leaf)) != first)
    }
}
