//! What editing asks about nodes:
//! <https://w3c.github.io/editing/docs/execCommand/#common-definitions>

use super::Editor;
use crate::dom::range::{self, LiveRange, Point};
use spook_dom::{Document, Element, NodeData, NodeId};
use std::cell::Ref;
use std::collections::HashSet;

/// Elements that end a `<p>`, or cannot be in one.
pub(crate) const NO_PARAGRAPH_CHILDREN: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "listing",
    "menu",
    "nav",
    "ol",
    "p",
    "plaintext",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "xmp",
];

/// Elements that only have what can be in a line.
const INLINE_CONTENTS: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "cite", "code", "dfn", "em", "h1", "h2", "h3", "h4", "h5", "h6", "i",
    "kbd", "mark", "p", "pre", "q", "rp", "rt", "ruby", "s", "samp", "small", "span", "strong", "sub", "sup",
    "u", "var", "acronym", "listing", "strike", "xmp", "big", "blink", "font", "marquee", "nobr", "tt",
];

/// Elements that show something of their own, as an `<img>` does.
pub(super) const OBJECTS: &[&str] = &[
    "img", "input", "button", "select", "textarea", "video", "audio", "canvas", "iframe", "object", "embed",
    "svg", "math", "meter", "progress",
];

pub const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const TABLE_PARTS: &[&str] = &["caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"];

/// Trees deeper than this are taken for what they look like from the outside.
const DEEPEST: usize = 128;

/// What happens to white space in some text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spaces {
    Collapse,
    KeepLines,
    Keep,
}

fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' ')
}

/// Whether an element can be in another one by their names.
fn name_fits(child: &str, parent: &str) -> bool {
    let own: Option<&[&str]> = match parent {
        "colgroup" => Some(&["col"]),
        "table" => Some(TABLE_PARTS),
        "tbody" | "tfoot" | "thead" => Some(&["td", "th", "tr"]),
        "tr" => Some(&["td", "th"]),
        "dl" => Some(&["dt", "dd"]),
        "dir" | "ol" | "ul" => Some(&["dir", "li", "ol", "ul"]),
        "hgroup" => Some(HEADINGS),
        _ => None,
    };
    if let Some(own) = own {
        return own.contains(&child);
    }
    if TABLE_PARTS.contains(&child) || matches!(child, "body" | "frame" | "frameset" | "head" | "html") {
        return false;
    }
    match child {
        // Those of a list were found above.
        "dd" | "dt" | "li" => false,
        _ if HEADINGS.contains(&parent) && HEADINGS.contains(&child) => false,
        "nobr" if parent == "nobr" => false,
        _ => !(INLINE_CONTENTS.contains(&parent) && NO_PARAGRAPH_CHILDREN.contains(&child)),
    }
}

/// Whether an `<object>` names nothing to show, so that the text in it does and
/// is like that of any other element.
pub(super) fn shows_fallback(tree: &Document, node: NodeId) -> bool {
    let is_bare =
        |e: &Element| e.is_html("object") && e.attr("data").is_none_or(|data| data.trim().is_empty());
    let has_text = |n| tree.text(n).is_some_and(|text| !text.chars().all(is_space));
    tree.element(node).is_some_and(is_bare) && tree.descendants(node).any(has_text)
}

impl Editor<'_, '_> {
    pub fn tree(&self) -> Ref<'_, Document> {
        self.cx.world.document.borrow()
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.tree().parent(node)
    }

    pub fn children(&self, node: NodeId) -> Vec<NodeId> {
        self.tree().children(node).collect()
    }

    pub fn child(&self, node: NodeId, index: u32) -> Option<NodeId> {
        self.tree().children(node).nth(index as usize)
    }

    /// The child before an offset.
    pub fn child_before(&self, node: NodeId, offset: u32) -> Option<NodeId> {
        self.child(node, offset.checked_sub(1)?)
    }

    pub fn first(&self, node: NodeId) -> Option<NodeId> {
        self.tree().first_child(node)
    }

    pub fn last(&self, node: NodeId) -> Option<NodeId> {
        self.tree().last_child(node)
    }

    pub fn next(&self, node: NodeId) -> Option<NodeId> {
        self.tree().next_sibling(node)
    }

    pub fn previous(&self, node: NodeId) -> Option<NodeId> {
        self.tree().previous_sibling(node)
    }

    pub fn index(&self, node: NodeId) -> u32 {
        self.tree().index_of(node)
    }

    pub fn length(&self, node: NodeId) -> u32 {
        range::length(&self.tree(), node)
    }

    pub fn is_text(&self, node: NodeId) -> bool {
        matches!(self.tree().data(node), Some(NodeData::Text(_)))
    }

    pub fn text(&self, node: NodeId) -> String {
        self.tree().text(node).unwrap_or_default().to_owned()
    }

    pub fn is_element(&self, node: NodeId) -> bool {
        self.tree().element(node).is_some()
    }

    /// The place right before a node, and the one after it.
    pub fn around(&self, node: NodeId) -> Option<[Point; 2]> {
        let (parent, index) = (self.parent(node)?, self.index(node));
        Some([(parent, index), (parent, index + 1)])
    }

    pub fn is(&self, node: NodeId, names: &[&str]) -> bool {
        self.tree().element(node).is_some_and(|element| names.iter().any(|name| element.is_html(name)))
    }

    /// The name of an HTML element.
    pub fn name(&self, node: NodeId) -> Option<String> {
        self.tree().element(node).filter(|e| e.is_html(&e.name)).map(|e| e.name.clone())
    }

    pub fn attribute(&self, node: NodeId, name: &str) -> Option<String> {
        self.tree().element(node)?.attr(name).map(str::to_owned)
    }

    pub fn has_attributes(&self, node: NodeId) -> bool {
        self.tree().element(node).is_some_and(|element| !element.attributes.is_empty())
    }

    pub fn inclusive_ancestors(&self, node: NodeId) -> Vec<NodeId> {
        let tree = self.tree();
        std::iter::once(node).chain(tree.ancestors(node)).collect()
    }

    pub fn is_ancestor(&self, outer: NodeId, inner: NodeId) -> bool {
        outer != inner && self.tree().is_inclusive_descendant(inner, outer)
    }

    // What can be edited.

    pub fn is_host(&self, node: NodeId) -> bool {
        self.tree().is_editing_host(node)
    }

    pub fn is_editable(&self, node: NodeId) -> bool {
        is_editable(&self.tree(), node)
    }

    /// Whether something can be put into a node.
    pub fn takes_changes(&self, node: NodeId) -> bool {
        host_of(&self.tree(), node).is_some() && !self.is(node, &["select"])
    }

    pub fn host_of(&self, node: NodeId) -> Option<NodeId> {
        host_of(&self.tree(), node)
    }

    pub fn in_same_host(&self, a: NodeId, b: NodeId) -> bool {
        let tree = self.tree();
        host_of(&tree, a).is_some_and(|host| host_of(&tree, b) == Some(host))
    }

    // How nodes show.

    pub fn style(&self, node: NodeId, property: &str) -> Option<String> {
        self.cx.view_of(node).computed_value(node, None, property)
    }

    fn is_undisplayed(&self, node: NodeId) -> bool {
        self.is_element(node) && self.style(node, "display").is_some_and(|display| display == "none")
    }

    pub fn is_block(&self, node: NodeId) -> bool {
        let name = match self.tree().data(node) {
            Some(NodeData::Document(_) | NodeData::Fragment | NodeData::ShadowRoot { .. }) => return true,
            Some(NodeData::Element(element)) => element.name.clone(),
            _ => return false,
        };
        match self.style(node, "display") {
            Some(display) => {
                !(display.starts_with("inline")
                    || display.starts_with("ruby")
                    || matches!(display.as_str(), "none" | "contents"))
            }
            None => NO_PARAGRAPH_CHILDREN.contains(&name.as_str()),
        }
    }

    pub fn is_inline(&self, node: NodeId) -> bool {
        !self.is_block(node)
    }

    /// Whether a node shows something in a line that is not text, and is only
    /// there as a whole.
    pub fn is_object(&self, node: NodeId) -> bool {
        let is_known = {
            let tree = self.tree();
            let Some(element) = tree.element(node) else { return false };
            OBJECTS.contains(&element.name.as_str()) && !shows_fallback(&tree, node)
                // What the user cannot change in what they can.
                || element.attr("contenteditable").is_some_and(|value| value.eq_ignore_ascii_case("false"))
                    && tree.parent(node).is_some_and(|parent| host_of(&tree, parent).is_some())
        };
        is_known && self.is_inline(node)
    }

    /// The nearest block around a node, which may be the node.
    pub fn block_of(&self, node: NodeId) -> Option<NodeId> {
        self.inclusive_ancestors(node).into_iter().find(|node| self.is_block(*node))
    }

    fn spaces(&self, text: NodeId) -> Spaces {
        let parent = self.parent(text).filter(|parent| self.is_element(*parent));
        match parent.and_then(|parent| self.style(parent, "white-space")).as_deref() {
            None | Some("normal" | "nowrap") => Spaces::Collapse,
            Some("pre-line") => Spaces::KeepLines,
            _ => Spaces::Keep,
        }
    }

    pub fn collapses_spaces(&self, text: NodeId) -> bool {
        self.spaces(text) != Spaces::Keep
    }

    fn is_whitespace(&self, node: NodeId) -> bool {
        if !self.is_text(node) {
            return false;
        }
        let (is_empty, is_blank, has_lines) = {
            let tree = self.tree();
            let text = tree.text(node).unwrap_or_default();
            (text.is_empty(), text.chars().all(is_space), text.contains('\n'))
        };
        is_empty
            || is_blank
                && self.parent(node).is_some_and(|parent| self.is_element(parent))
                && match self.spaces(node) {
                    Spaces::Collapse => true,
                    Spaces::KeepLines => !has_lines,
                    Spaces::Keep => false,
                }
    }

    fn previous_in_tree(&self, node: NodeId) -> Option<NodeId> {
        let tree = self.tree();
        let Some(previous) = tree.previous_sibling(node) else { return tree.parent(node) };
        std::iter::successors(Some(previous), |node| tree.last_child(*node)).last()
    }

    /// Whether white space is at the start or the end of a line.
    fn is_collapsed_whitespace(&self, node: NodeId) -> bool {
        if !self.is_whitespace(node) {
            return false;
        }
        if self.length(node) == 0 {
            return true;
        }
        let Some(parent) = self.parent(node) else { return true };
        let around = self.inclusive_ancestors(parent);
        if around.iter().any(|node| self.is_undisplayed(*node)) {
            return true;
        }
        let block = around.iter().find(|node| self.is_block(**node)).or(around.last());
        let Some(block) = block.copied() else { return true };
        let is_at_edge = |step: &dyn Fn(NodeId) -> Option<NodeId>| {
            let mut reference = step(node);
            while let Some(node) = reference {
                if self.is_block(node) || self.is(node, &["br"]) || !self.is_ancestor(block, node) {
                    return true;
                }
                if self.is_text(node) && !self.is_whitespace(node) || self.is_object(node) {
                    return false;
                }
                reference = step(node);
            }
            true
        };
        is_at_edge(&|node| self.previous_in_tree(node)) || is_at_edge(&|node| self.tree().next_in_tree(node))
    }

    /// Whether a `<br>` ends the last line of its block, so that there would be
    /// one more if something was after it.
    pub fn is_collapsed_break(&self, node: NodeId) -> bool {
        self.is(node, &["br"]) && self.ends_line(node)
    }

    /// Whether nothing is in the line after a node.
    pub fn ends_line(&self, node: NodeId) -> bool {
        let Some(block) = self.block_of(node) else { return false };
        let mut next = self.tree().next_outside(node);
        while let Some(node) = next.filter(|node| self.is_ancestor(block, *node)) {
            if self.is_block(node) {
                return true;
            }
            if self.is(node, &["br"]) || self.is_object(node) || self.shows_text(node) {
                return false;
            }
            next = self.tree().next_in_tree(node);
        }
        true
    }

    fn shows_text(&self, node: NodeId) -> bool {
        self.is_text(node) && !self.is_whitespace(node)
    }

    /// Whether a `<br>` does nothing.
    pub fn is_extraneous_break(&self, node: NodeId) -> bool {
        if !self.is_collapsed_break(node) {
            return false;
        }
        let mut current = node;
        loop {
            match self.previous(current) {
                None => match self.parent(current) {
                    Some(parent) if self.is_inline(parent) => current = parent,
                    _ => return false,
                },
                Some(previous) => {
                    current = previous;
                    loop {
                        if self.is_block(current) || self.is(current, &["br"]) {
                            return false;
                        }
                        if self.is_object(current) || self.shows_text(current) {
                            return true;
                        }
                        match self.last(current) {
                            Some(last) => current = last,
                            None => break,
                        }
                    }
                }
            }
        }
    }

    pub fn is_visible(&self, node: NodeId) -> bool {
        let elements = self.inclusive_ancestors(node);
        if elements.iter().any(|node| self.is_undisplayed(*node)) {
            return false;
        }
        let mut open = Some(node);
        while let Some(current) = open {
            let is_hidden = current != node && self.is_undisplayed(current);
            if !is_hidden && self.shows_itself(current) {
                return true;
            }
            let tree = self.tree();
            open = if is_hidden { tree.next_outside(current) } else { tree.next_in_tree(current) };
            open = open.filter(|next| tree.is_inclusive_descendant(*next, node));
        }
        false
    }

    fn shows_itself(&self, node: NodeId) -> bool {
        if self.is_text(node) {
            return !self.is_collapsed_whitespace(node);
        }
        if self.is(node, &["br"]) {
            return !self.is_extraneous_break(node);
        }
        self.is_block(node) || self.is_object(node)
    }

    pub fn is_invisible(&self, node: NodeId) -> bool {
        !self.is_visible(node)
    }

    pub fn has_visible_children(&self, node: NodeId) -> bool {
        self.children(node).into_iter().any(|child| self.is_visible(child))
    }

    /// Whether a node only keeps a block from having no height.
    pub fn is_collapsed_prop(&self, node: NodeId) -> bool {
        self.is_prop(node, 0)
    }

    fn is_prop(&self, node: NodeId, depth: usize) -> bool {
        if self.is(node, &["br"]) {
            return self.is_collapsed_break(node) && !self.is_extraneous_break(node);
        }
        if depth > DEEPEST || !self.is_element(node) || self.is_block(node) || self.is_object(node) {
            return false;
        }
        let mut has_any = false;
        for child in self.children(node) {
            let is_prop = self.is_prop(child, depth + 1);
            if !is_prop && self.is_visible(child) {
                return false;
            }
            has_any |= is_prop;
        }
        has_any
    }

    // Where nodes can be.

    pub fn is_paragraph_breaker(&self, node: NodeId) -> bool {
        self.is(node, NO_PARAGRAPH_CHILDREN)
    }

    /// Whether a node is around something that cannot be in a paragraph.
    pub fn has_blocks(&self, node: NodeId) -> bool {
        let tree = self.tree();
        let is_one = |element: &Element| {
            element.is_html(&element.name) && NO_PARAGRAPH_CHILDREN.contains(&element.name.as_str())
        };
        tree.descendants(node).any(|inner| inner != node && tree.element(inner).is_some_and(is_one))
    }

    /// Whether an element with this name can be in a node.
    pub fn takes(&self, parent: NodeId, child: &str) -> bool {
        let tree = self.tree();
        let Some(element) = tree.element(parent) else {
            return matches!(tree.data(parent), Some(NodeData::Fragment | NodeData::ShadowRoot { .. }));
        };
        if !element.is_html(&element.name) {
            return true;
        }
        if matches!(element.name.as_str(), "script" | "style" | "plaintext" | "xmp") {
            return false;
        }
        let any = |is_it: &dyn Fn(&str) -> bool| {
            let mut around = std::iter::once(parent).chain(tree.ancestors(parent));
            around.any(|node| tree.element(node).is_some_and(|e| e.is_html(&e.name) && is_it(&e.name)))
        };
        !(child == "a" && any(&|name| name == "a")
            || NO_PARAGRAPH_CHILDREN.contains(&child) && any(&|name| INLINE_CONTENTS.contains(&name))
            || HEADINGS.contains(&child) && any(&|name| HEADINGS.contains(&name)))
            && name_fits(child, &element.name)
    }

    pub fn is_allowed_in(&self, child: NodeId, parent: NodeId) -> bool {
        match (self.name(child), self.name(parent)) {
            (Some(child), _) => self.takes(parent, &child),
            (None, Some(parent)) => self.is_allowed_in_name(child, &parent),
            (None, None) => !matches!(
                self.tree().data(child),
                None | Some(NodeData::Document(_) | NodeData::Fragment | NodeData::Doctype { .. })
            ),
        }
    }

    /// Whether a node could be in an element with this name.
    pub fn is_allowed_in_name(&self, child: NodeId, parent: &str) -> bool {
        match self.name(child) {
            Some(name) => {
                !matches!(parent, "script" | "style" | "plaintext" | "xmp") && name_fits(&name, parent)
            }
            None if self.is_text(child) => {
                !matches!(parent, "colgroup" | "table" | "tbody" | "tfoot" | "thead" | "tr")
                    || self.text(child).chars().all(is_space)
            }
            None => !matches!(parent, "script" | "style" | "plaintext" | "xmp"),
        }
    }

    pub fn is_line_container(&self, node: NodeId) -> bool {
        self.is(node, &["li", "dt", "dd"]) || self.is_plain_line_container(node)
    }

    /// Those that are not part of a list.
    pub fn is_plain_line_container(&self, node: NodeId) -> bool {
        self.is(node, HEADINGS) || self.is(node, &["address", "div", "listing", "p", "pre", "xmp"])
    }

    /// Whether this is a locked element in what can be edited, such as a mention.
    /// It is deleted as a whole, like an image. Items and cells are not, as
    /// their lists and tables have rules of their own.
    pub fn is_island(&self, node: NodeId) -> bool {
        let tree = self.tree();
        self.islands.as_ref().is_none_or(|known| known.contains(&node))
            && is_locked(&tree, node)
            && !tree.is_inert(node)
            && tree.parent(node).is_some_and(|parent| host_of(&tree, parent).is_some())
            && !self.is(node, &["li", "dt", "dd", "thead", "tbody", "tfoot", "tr", "th", "td", "caption"])
    }

    pub fn is_in_island(&self, node: NodeId) -> bool {
        !self.tree().is_inert(node) && self.inclusive_ancestors(node).into_iter().any(|n| self.is_island(n))
    }

    // What is in a range.

    pub fn contained(&self, start: Point, end: Point) -> Vec<NodeId> {
        range::contained(&self.tree(), &LiveRange::new(start, end)).collect()
    }

    /// Those that are not in another one of them. `is_wanted` says which count.
    pub fn contained_tops(
        &self,
        (start, end): (Point, Point),
        is_wanted: impl Fn(&Self, NodeId) -> bool,
    ) -> Vec<NodeId> {
        let mut found: Vec<NodeId> = Vec::new();
        for node in self.contained(start, end) {
            if found.last().is_none_or(|last| !self.is_ancestor(*last, node)) && is_wanted(self, node) {
                found.push(node);
            }
        }
        found
    }

    /// The nodes that are in the active range as far as one can see:
    /// <https://w3c.github.io/editing/docs/execCommand/#effectively-contained>
    pub fn effectively_contained(&self) -> Vec<NodeId> {
        let (start, end) = self.ends();
        if start == end {
            return Vec::new();
        }
        let tree = self.tree();
        let live = LiveRange::new(start, end);
        let mut found: HashSet<NodeId> = range::contained(&tree, &live).collect();
        let is_text = |node: NodeId| tree.text(node).is_some();
        if is_text(start.0) && start.1 != range::length(&tree, start.0) {
            found.insert(start.0);
        }
        if is_text(end.0) && end.1 != 0 {
            found.insert(end.0);
        }
        // Those around them, from the inside out.
        let starts_inside = |node| tree.is_inclusive_descendant(start.0, node) && start.0 != node;
        let ends_inside = |node| tree.is_inclusive_descendant(end.0, node) && end.0 != node;
        let is_whole = |node: NodeId, found: &HashSet<NodeId>| {
            tree.first_child(node).is_some()
                && tree.children(node).all(|child| found.contains(&child))
                && !(starts_inside(node) && is_text(start.0) && start.1 != 0)
                && !(ends_inside(node) && is_text(end.0) && end.1 != range::length(&tree, end.0))
        };
        for inner in [start.0, end.0] {
            for node in std::iter::once(inner).chain(tree.ancestors(inner)) {
                if !found.contains(&node) && is_whole(node, &found) {
                    found.insert(node);
                }
            }
        }
        // Ends that only one of them reaches are around the other one too.
        for node in tree.ancestors(start.0) {
            if !found.contains(&node) && is_whole(node, &found) {
                found.insert(node);
            }
        }
        let mut found: Vec<NodeId> = found.into_iter().collect();
        found.sort_by(|a, b| tree.compare(*a, *b));
        found
    }

    /// Text, pictures and line breaks that commands can give a style.
    pub fn is_formattable(&self, node: NodeId) -> bool {
        self.is_editable(node)
            && (self.is_text(node) || self.is(node, &["br", "img"]))
            && self.is_visible(node)
    }

    pub fn first_formattable(&self) -> Option<NodeId> {
        self.effectively_contained().into_iter().find(|node| self.is_formattable(*node))
    }
}

/// <https://w3c.github.io/editing/docs/execCommand/#editable>
pub fn is_locked(document: &Document, node: NodeId) -> bool {
    let value = document.element(node).and_then(|element| element.attr("contenteditable"));
    value.is_some_and(|value| value.eq_ignore_ascii_case("false"))
}

fn is_editable(document: &Document, node: NodeId) -> bool {
    !document.is_editing_host(node) && host_of(document, node).is_some()
}

/// Whether only text can go where a node is. An element that is in what can be
/// edited already does not decide that, whatever it says itself:
/// <https://html.spec.whatwg.org/multipage/interaction.html#editing-host>
pub fn takes_only_text(document: &Document, node: NodeId) -> bool {
    let Some(host) = outer_host(document, node) else { return false };
    !document.parent(host).is_some_and(|parent| document.is_design(parent))
        && document
            .element(host)
            .and_then(|element| element.attr("contenteditable"))
            .is_some_and(|value| value.eq_ignore_ascii_case("plaintext-only"))
}

/// Nested editable elements share a keyboard focus until a non-editable
/// boundary separates them.
pub fn outer_host(document: &Document, node: NodeId) -> Option<NodeId> {
    let mut host = host_of(document, node)?;
    while let Some(outer) = document.parent(host).and_then(|parent| host_of(document, parent)) {
        host = outer;
    }
    Some(host)
}

/// The element whose contents a node can be changed with, or the node itself.
pub fn host_of(document: &Document, node: NodeId) -> Option<NodeId> {
    let mut inner: Option<NodeId> = None;
    for current in std::iter::once(node).chain(document.ancestors(node)) {
        if document.is_editing_host(current) {
            // What there is to choose from is no text.
            let is_choice = document
                .element(current)
                .is_some_and(|e| ["select", "optgroup", "option"].iter().any(|name| e.is_html(name)));
            return (!is_choice).then_some(current);
        }
        if let Some(element) = document.element(current) {
            let is_fixed =
                element.attr("contenteditable").is_some_and(|value| value.eq_ignore_ascii_case("false"));
            let is_known = element.is_html(&element.name) || matches!(element.name.as_str(), "svg" | "math");
            let is_control = inner.is_some() && element.is_html("select");
            if is_fixed || is_control || !is_known || inner.is_some() && !element.is_html(&element.name) {
                return None;
            }
        } else if inner.is_some() || matches!(document.data(current), Some(NodeData::Document(_))) {
            return None;
        }
        inner = Some(current);
    }
    None
}
