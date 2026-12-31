//! The tree of a document as messages, for whoever talks to screen readers.

use crate::names::flat;
use crate::places::{self, Line, Spot};
use crate::reader::{MAX_DEPTH, Showing};
use crate::{Mark, Range, Reader, Role, State, States};
use serde::{Deserialize, Serialize};
use spook_css::{ComputedStyle, Display};
use spook_dom::{Element, Namespace, NodeId};
use spook_layout::Part;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Something in the tree: a node of the document, or a text that a style sheet
/// adds to it. It stays the same as long as that is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Id {
    pub node: u64,
    pub part: u8,
}

impl Id {
    pub fn of(node: NodeId) -> Self {
        Self { node: node.to_bits(), part: 0 }
    }

    fn part(node: NodeId, part: Part) -> Self {
        let part = match part {
            Part::Marker => 1,
            Part::Before => 2,
            Part::After => 3,
        };
        Self { node: node.to_bits(), part }
    }

    /// The node of the document that it is or belongs to.
    pub fn node(self) -> NodeId {
        NodeId::from_bits(self.node)
    }
}

/// One thing that a screen reader can talk about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: Id,
    pub role: Role,
    /// Of a text, this is all of it.
    pub name: String,
    pub description: String,
    pub value: String,
    pub children: Vec<Id>,
    pub states: States,
    pub checked: Option<Mark>,
    pub pressed: Option<Mark>,
    pub range: Option<Range>,
    /// Of a heading or something in a tree.
    pub level: Option<u32>,
    /// Which one it is of how many, both from one on.
    pub place: Option<[u32; 2]>,
    /// `x`, `y`, width and height in the document. See [`Tree::area`].
    pub area: Option<[f32; 4]>,
    /// Of a text or a field that shows, in the order of the text.
    pub lines: Vec<Line>,
    /// What few have.
    pub details: Option<Box<Details>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Details {
    /// The name of its element.
    pub element: String,
    /// The attribute `id`.
    pub name_in_page: String,
    /// What the author calls its role.
    pub role_description: String,
    pub language: String,
    /// Where a link goes, or where a document or picture comes from.
    pub address: String,
    pub placeholder: String,
    pub shortcuts: String,
    /// How changes in it are told: `polite` or `assertive`.
    pub live: String,
    pub is_atomic: bool,
    pub sort: String,
    pub autocomplete: String,
    /// Of a cell: how many columns and rows it goes across.
    pub spans: Option<[u32; 2]>,
    /// Of a cell or table: its column and row or how many there are, if not all
    /// are in the page.
    pub cells: [Option<i32>; 2],
    /// The document that it shows, which has a tree of its own.
    pub document: Option<Id>,
    /// What has the focus in something that keeps it itself.
    pub active: Option<Id>,
    pub controls: Vec<Id>,
    pub labels: Vec<Id>,
    pub descriptions: Vec<Id>,
    pub errors: Vec<Id>,
    pub flows_to: Vec<Id>,
}

/// What became different in a tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub root: Id,
    /// Whether this is all of a tree, and there is nothing left of another.
    pub is_whole: bool,
    /// Those that are new or different, in the order that they are read.
    pub nodes: Vec<Node>,
    pub gone: Vec<Id>,
    /// What has the focus in the document.
    pub focus: Option<Id>,
    /// Where the selection starts and ends. It is the same if there only is a
    /// caret.
    pub selection: Option<[Spot; 2]>,
    /// How far the document is scrolled.
    pub scroll: [f32; 2],
}

/// The tree of a document at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    root: Option<Id>,
    nodes: HashMap<Id, Node>,
    parents: HashMap<Id, Id>,
    focus: Option<Id>,
    pub selection: Option<[Spot; 2]>,
    scroll: [f32; 2],
}

impl Tree {
    pub fn root(&self) -> Option<&Node> {
        self.nodes.get(&self.root?)
    }

    pub fn get(&self, id: Id) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn parent(&self, id: Id) -> Option<&Node> {
        self.nodes.get(self.parents.get(&id)?)
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn children<'a>(&'a self, node: &'a Node) -> impl DoubleEndedIterator<Item = &'a Node> {
        node.children.iter().filter_map(|id| self.nodes.get(id))
    }

    /// What has the focus for the user: what an element with the focus says is
    /// active in it, or the element.
    pub fn focus(&self) -> Option<&Node> {
        let node = self.nodes.get(&self.focus?)?;
        let active = node.details.as_ref().and_then(|details| self.nodes.get(&details.active?));
        Some(active.unwrap_or(node))
    }

    /// Where something is in the window of the document.
    pub fn area(&self, id: Id) -> Option<[f32; 4]> {
        let area = self.nodes.get(&id)?.area?;
        Some(if self.root == Some(id) { area } else { self.in_window(area) })
    }

    /// Where a part of the document is in its window.
    pub fn in_window(&self, [x, y, width, height]: [f32; 4]) -> [f32; 4] {
        [x - self.scroll[0], y - self.scroll[1], width, height]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Works out the tree of a document and says what became different.
    pub fn read(&mut self, reader: &Reader, focus: Option<NodeId>) -> Update {
        let root = Id::of(reader.source.root);
        let mut builder = Builder { reader, nodes: Vec::new(), has_modal: reader.has_modal() };
        builder.document();
        let known: HashSet<Id> = builder.nodes.iter().map(|node| node.id).collect();
        let focus = focus.map(Id::of).filter(|focus| known.contains(focus));
        let is_whole = self.root != Some(root);
        let gone = self.nodes.keys().filter(|id| !is_whole && !known.contains(id)).copied().collect();
        let selection = {
            let new: HashMap<Id, &Node> = builder.nodes.iter().map(|node| (node.id, node)).collect();
            reader.selection(&|id| new.get(&id).copied())
        };
        let scroll = reader.source.host.scroll();
        let mut nodes = builder.nodes;
        nodes.retain(|node| is_whole || self.nodes.get(&node.id) != Some(node));
        let update = Update { root, is_whole, nodes, gone, focus, selection, scroll };
        self.apply(update.clone());
        update
    }

    /// The same if nothing is different but the selection and how far things are
    /// scrolled. `moves` says what that moves within the document.
    pub fn look_again(&mut self, reader: &Reader, moves: &dyn Fn(NodeId) -> bool) -> Update {
        let host = reader.source.host;
        let mut nodes = Vec::new();
        for (id, node) in &mut self.nodes {
            if node.area.is_none() || Some(*id) == self.root || !moves(id.node()) {
                continue;
            }
            let is_text = node.role == Role::Text;
            let has_lines = is_text || !node.lines.is_empty();
            let text = if is_text { &node.name } else { &node.value };
            let lines = if has_lines { places::lines(text, host.lines(id.node())) } else { Vec::new() };
            let area = if is_text { area_of(&lines) } else { host.area(id.node()) };
            if (area, &lines) != (node.area, &node.lines) {
                (node.area, node.lines) = (area, lines);
                nodes.push(node.clone());
            }
        }
        self.selection = reader.selection(&|id| self.nodes.get(&id));
        self.scroll = host.scroll();
        Update {
            root: Id::of(reader.source.root),
            is_whole: false,
            nodes,
            gone: Vec::new(),
            focus: self.focus,
            selection: self.selection,
            scroll: self.scroll,
        }
    }

    /// Does what an update says. It may come from a process that a page has
    /// taken over, so whatever does not make a tree is left out.
    pub fn apply(&mut self, update: Update) {
        let is_same = |node: &Node| self.nodes.get(&node.id).is_some_and(|old| old.children == node.children);
        let has_same_shape = !update.is_whole
            && self.root == Some(update.root)
            && update.gone.is_empty()
            && update.nodes.iter().all(is_same);
        if update.is_whole {
            self.nodes.clear();
        }
        for id in &update.gone {
            self.nodes.remove(id);
        }
        self.nodes.extend(update.nodes.into_iter().map(|node| (node.id, node)));
        self.root = Some(update.root);
        (self.focus, self.selection, self.scroll) = (update.focus, update.selection, update.scroll);
        if has_same_shape {
            return;
        }
        self.parents.clear();
        let mut seen = HashSet::from([update.root]);
        let mut next = vec![update.root];
        while let Some(id) = next.pop() {
            let Some(mut children) = self.nodes.get_mut(&id).map(|node| std::mem::take(&mut node.children))
            else {
                continue;
            };
            children.retain(|child| self.nodes.contains_key(child) && seen.insert(*child));
            self.parents.extend(children.iter().map(|child| (*child, id)));
            next.extend(&children);
            if let Some(node) = self.nodes.get_mut(&id) {
                node.children = children;
            }
        }
        self.nodes.retain(|id, _| seen.contains(id));
    }

    /// Leaves out documents in this one that something else says are elsewhere.
    pub fn keep_documents(&mut self, mut keep: impl FnMut(Id) -> bool) {
        for details in self.nodes.values_mut().filter_map(|node| node.details.as_mut()) {
            details.document = details.document.filter(|document| keep(*document));
        }
    }

    /// The tree as text, for tests and those who look for mistakes.
    pub fn describe(&self) -> String {
        let mut text = String::new();
        let mut next: Vec<(&Node, usize)> = self.root().map(|root| (root, 0)).into_iter().collect();
        while let Some((node, depth)) = next.pop() {
            text += &format!("{}{}", "  ".repeat(depth), node.role.name());
            if !node.name.is_empty() {
                text += &format!(" {:?}", node.name);
            }
            if !node.value.is_empty() {
                text += &format!(" = {:?}", node.value);
            }
            text.push('\n');
            next.extend(self.children(node).rev().map(|child| (child, depth + 1)));
        }
        text
    }
}

/// A tree whose nodes keep their ids although the document is written anew
/// whenever anything changes, as our own interface is. What is at the same
/// place or has the same `id` attribute stays what it was.
#[derive(Default)]
pub struct Steady {
    tree: Tree,
    /// What the nodes of the last document are called here.
    known: HashMap<Id, Id>,
}

impl Steady {
    /// Takes in all of a document, and says what became different.
    pub fn read(&mut self, reader: &Reader, focus: Option<NodeId>) -> Update {
        let mut new = Tree::default();
        new.read(reader, focus);
        self.known.clear();
        let mut taken = HashSet::new();
        let Some(root) = new.root() else {
            return Update {
                root: Id { node: 0, part: 0 },
                is_whole: true,
                nodes: vec![],
                gone: vec![],
                focus: None,
                selection: None,
                scroll: [0.0; 2],
            };
        };
        let mut next = vec![(root, Id { node: 1, part: 0 })];
        while let Some((node, id)) = next.pop() {
            self.known.insert(node.id, id);
            for (index, child) in new.children(node).enumerate() {
                let name = child.details.as_ref().map_or("", |details| &details.name_in_page);
                let mut hasher = DefaultHasher::new();
                if name.is_empty() {
                    (id, index, child.role).hash(&mut hasher);
                } else {
                    name.hash(&mut hasher);
                }
                let mut own = Id { node: hasher.finish(), part: 0 };
                // Names can be there twice.
                while !taken.insert(own) {
                    own.node = own.node.wrapping_add(1);
                }
                next.push((child, own));
            }
        }
        let called = |id: &Id| self.known.get(id).copied();
        let rename = |ids: &mut Vec<Id>| *ids = ids.iter().filter_map(called).collect();
        let nodes = new.nodes.values().filter_map(|node| {
            let mut node = node.clone();
            node.id = called(&node.id)?;
            rename(&mut node.children);
            if let Some(details) = &mut node.details {
                details.active = details.active.as_ref().and_then(called);
                let lists = [
                    &mut details.controls,
                    &mut details.labels,
                    &mut details.descriptions,
                    &mut details.errors,
                    &mut details.flows_to,
                ];
                lists.into_iter().for_each(rename);
            }
            Some(node)
        });
        let mut nodes: Vec<Node> = nodes.collect();
        let is_whole = self.tree.root.is_none();
        let there: HashSet<Id> = self.known.values().copied().collect();
        let gone = self.tree.nodes.keys().filter(|id| !there.contains(id)).copied().collect();
        nodes.retain(|node| self.tree.nodes.get(&node.id) != Some(node));
        let root = Id { node: 1, part: 0 };
        let focus = new.focus.as_ref().and_then(called);
        let update = Update { root, is_whole, nodes, gone, focus, selection: None, scroll: new.scroll };
        self.tree.apply(update.clone());
        update
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }
}

struct Builder<'r, 'a> {
    reader: &'r Reader<'a>,
    nodes: Vec<Node>,
    has_modal: bool,
}

/// What is around the next element. Lists of children are places in `nodes`.
#[derive(Clone, Copy)]
struct Around<'s> {
    depth: usize,
    style: Option<&'s ComputedStyle>,
    /// Whether only what can have the focus counts, as the rest is for looks.
    is_leaf: bool,
    is_visible: bool,
}

impl Builder<'_, '_> {
    fn document(&mut self) {
        let root = self.reader.source.root;
        let document = self.reader.source.document;
        let around = Around { depth: 0, style: None, is_leaf: false, is_visible: true };
        let mut children = Vec::new();
        for child in document.children(root) {
            self.add(child, around, &mut children);
        }
        let is_title = |node: &NodeId| self.reader.is_html(*node, "title");
        let title =
            document.descendants(root).find(is_title).map(|title| flat(&document.text_content(title)));
        let area = self.reader.source.host.area(root);
        let children = self.ids(&children);
        let address = self.reader.source.host.address();
        let details = Details { element: "html".to_owned(), address, ..Details::default() };
        self.nodes.push(Node {
            name: title.unwrap_or_default(),
            area,
            details: Some(details.into()),
            ..plain(Id::of(root), Role::Document, children)
        });
    }

    fn add(&mut self, node: NodeId, around: Around, out: &mut Vec<usize>) {
        let reader = self.reader;
        let Some(element) = reader.element(node) else {
            if around.is_visible && !around.is_leaf {
                self.text(node, around, out);
            }
            return;
        };
        let showing = reader.showing(node);
        let is_inert =
            element.attr("inert").is_some() || self.has_modal && reader.source.document.is_inert(node);
        if showing == Showing::No || around.depth > MAX_DEPTH || is_inert {
            return;
        }
        if element.is_html("br") {
            if showing == Showing::Yes && !around.is_leaf {
                out.push(self.nodes.len());
                self.nodes
                    .push(Node { name: "\n".to_owned(), ..plain(Id::of(node), Role::Text, Vec::new()) });
            }
            return;
        }
        let role = reader.role(node);
        let style = reader.source.styles.get(&node).map(|style| &**style);
        let is_visible = showing == Showing::Yes;
        let states = reader.states(node, role);
        let is_focusable = is_visible && states.has(State::Focusable);
        let mut name = String::new();
        let mut is_there = is_visible && (!around.is_leaf || is_focusable);
        if is_there {
            name = reader.name(node);
            // What tells about its changes has to be something that can.
            let is_live = element.attr("aria-live").is_some();
            // An icon that nobody named tells nothing.
            let is_icon = element.namespace == Namespace::Svg && element.attr("role").is_none();
            let is_plain =
                role.is_plain() && name.is_empty() || is_icon && name.is_empty() && &*element.name == "svg";
            is_there = !is_plain || is_focusable || is_live || states.has(State::Editable);
        }
        let is_leaf = if is_there { role.is_leaf() } else { around.is_leaf };
        let inside = Around { depth: around.depth + 1, style, is_leaf, is_visible };
        let mut children = Vec::new();
        if !reader.skips_content(node) {
            self.part(node, Part::Marker, inside, &mut children);
            self.part(node, Part::Before, inside, &mut children);
            for child in reader.children(node) {
                if reader.folds_away(node, child) {
                    continue;
                }
                self.add(child, inside, &mut children);
            }
            self.part(node, Part::After, inside, &mut children);
        }
        if !is_there {
            return out.append(&mut children);
        }
        self.number(&children);
        let place = [reader.number(node, "aria-posinset"), reader.number(node, "aria-setsize")];
        let id = Id::of(node);
        let children = self.ids(&children);
        out.push(self.nodes.len());
        let description = reader.description(node, &name);
        self.nodes.push(Node {
            name,
            description,
            value: reader.value(node, role),
            states,
            checked: reader.checked(node, role),
            pressed: reader.pressed(node, role),
            range: reader.range(node, role),
            level: reader.level(node, role),
            place: place[0].zip(place[1]).map(|(at, of)| [at.max(1) as u32, of.max(0) as u32]),
            area: reader.source.host.area(node),
            lines: self.lines_of_field(node, role),
            details: Some(reader.details(node, role).into()),
            ..plain(id, role, children)
        });
    }

    fn ids(&self, children: &[usize]) -> Vec<Id> {
        children.iter().map(|index| self.nodes[*index].id).collect()
    }

    /// Says which one of how many each item in something is.
    fn number(&mut self, children: &[usize]) {
        let is_item = |role: Role| {
            matches!(
                role,
                Role::ListItem
                    | Role::MenuItem
                    | Role::MenuItemCheckbox
                    | Role::MenuItemRadio
                    | Role::Option
                    | Role::Radio
                    | Role::Tab
                    | Role::TreeItem
            )
        };
        let items: Vec<usize> =
            children.iter().copied().filter(|index| is_item(self.nodes[*index].role)).collect();
        for (at, index) in items.iter().enumerate() {
            self.nodes[*index].place.get_or_insert([at as u32 + 1, items.len() as u32]);
        }
    }

    fn part(&mut self, node: NodeId, part: Part, around: Around, out: &mut Vec<usize>) {
        let has_parts = around.style.is_some_and(|s| s.parts.is_some() || s.display == Display::ListItem);
        if !has_parts || !around.is_visible || around.is_leaf {
            return;
        }
        if let Some(text) = self.reader.spoken().get(&(node, part)).filter(|text| !text.trim().is_empty()) {
            let id = Id::part(node, part);
            out.push(self.nodes.len());
            self.nodes.push(Node { name: text.clone(), ..plain(id, Role::Text, Vec::new()) });
        }
    }

    fn text(&mut self, node: NodeId, around: Around, out: &mut Vec<usize>) {
        let document = self.reader.source.document;
        let Some(parent) = document.text(node).and_then(|_| document.flat_parent(node)) else { return };
        let is_shown = |around: &Element| {
            let shows = ["text", "tspan", "textPath", "a", "title", "desc"];
            around.namespace != Namespace::Svg || shows.contains(&&*around.name)
        };
        if !document.element(parent).is_none_or(is_shown) {
            return;
        }
        let text = self.reader.written(node, parent);
        let keeps = around.style.is_some_and(|style| !style.white_space.collapses_spaces());
        let text = if keeps { text } else { single_spaces(&text) };
        let is_blank = text.trim_ascii().is_empty();
        // Between words that is a space, and elsewhere only in the source.
        if text.is_empty() || is_blank && !(self.is_in_line(node, true) && self.is_in_line(node, false)) {
            return;
        }
        let shown = self.reader.source.host.lines(node);
        let mut text = &*text;
        // Spaces at the ends of a block are only in the source.
        if let (Some(first), Some(last)) = (shown.first(), shown.last()) {
            if !first.text.starts_with(char::is_whitespace) && !self.is_in_line(node, true) {
                text = text.trim_ascii_start();
            }
            if !last.text.ends_with(char::is_whitespace) && !self.is_in_line(node, false) {
                text = text.trim_ascii_end();
            }
        }
        let lines = places::lines(text, shown);
        let area = area_of(&lines);
        let id = Id::of(node);
        out.push(self.nodes.len());
        self.nodes.push(Node { name: text.to_owned(), area, lines, ..plain(id, Role::Text, Vec::new()) });
    }

    fn lines_of_field(&self, node: NodeId, role: Role) -> Vec<Line> {
        if !self.reader.element(node).is_some_and(Element::is_text_control) {
            return Vec::new();
        }
        places::lines(&self.reader.value(node, role), self.reader.source.host.lines(node))
    }

    /// Whether what is before or after a text is on the same line.
    fn is_in_line(&self, node: NodeId, before: bool) -> bool {
        let document = self.reader.source.document;
        let next = if before { document.previous_sibling(node) } else { document.next_sibling(node) };
        next.is_some_and(|next| match self.reader.element(next) {
            Some(_) => !self.reader.stands_apart(next),
            None => document.text(next).is_some(),
        })
    }
}

fn area_of(lines: &[Line]) -> Option<[f32; 4]> {
    lines.iter().map(|line| line.area).reduce(around_both)
}

/// The area that two are in.
fn around_both(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
    [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
}

fn plain(id: Id, role: Role, children: Vec<Id>) -> Node {
    Node {
        id,
        role,
        name: String::new(),
        description: String::new(),
        value: String::new(),
        children,
        states: States::default(),
        checked: None,
        pressed: None,
        range: None,
        level: None,
        place: None,
        area: None,
        lines: Vec::new(),
        details: None,
    }
}

/// The text without line breaks, and with one space wherever there are more.
fn single_spaces(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if !c.is_ascii_whitespace() {
            result.push(c);
        } else if !result.ends_with(' ') {
            result.push(' ');
        }
    }
    result
}

impl Reader<'_> {
    /// Where the selection starts and ends in a tree with these nodes.
    fn selection<'a>(&self, nodes: &dyn Fn(Id) -> Option<&'a Node>) -> Option<[Spot; 2]> {
        let [from, to] = self.source.host.selection()?;
        Some([self.spot(nodes, from)?, self.spot(nodes, to)?])
    }

    /// Where a place in the document is in the tree.
    fn spot<'a>(
        &self,
        nodes: &dyn Fn(Id) -> Option<&'a Node>,
        (node, offset): (NodeId, u32),
    ) -> Option<Spot> {
        let document = self.source.document;
        let known = |node: NodeId| nodes(Id::of(node));
        if let Some(own) = known(node) {
            if let Some(source) = document.text(node) {
                return Some(Spot { id: own.id, at: places::place_in(&own.name, source, offset) });
            }
            if self.element(node).is_some_and(Element::is_text_control) {
                // Of a password there only are dots.
                let is_secret = own.states.has(State::Protected);
                let source = if is_secret { own.value.clone() } else { self.source.host.value(node) };
                let at = places::place_in(&own.value, &source, offset);
                return Some(Spot { id: own.id, at });
            }
        }
        // What comes next there, or else the end of what is before it.
        let is_text = document.text(node).is_some();
        let (around, index) =
            if is_text { (document.parent(node)?, document.index_of(node)) } else { (node, offset) };
        let next = document.children(around).nth(index as usize);
        let inside = |node: NodeId| std::iter::once(node).chain(document.descendants(node));
        if let Some(found) = next.and_then(|next| inside(next).find_map(known)) {
            return Some(Spot { id: found.id, at: 0 });
        }
        let last =
            document.descendants(around).filter_map(known).filter(|node| node.role == Role::Text).last();
        if let Some(last) = last {
            return Some(Spot { id: last.id, at: last.name.chars().count() as u32 });
        }
        let own = std::iter::once(around).chain(document.flat_ancestors(around)).find_map(known)?;
        Some(Spot { id: own.id, at: 0 })
    }

    fn has_modal(&self) -> bool {
        let document = self.source.document;
        let is_modal = |node: &NodeId| {
            document.element(*node).and_then(|e| e.extra.as_ref()).is_some_and(|extra| extra.modal)
        };
        document.top_layer().iter().any(is_modal)
    }

    pub(crate) fn number(&self, node: NodeId, attribute: &str) -> Option<i32> {
        self.words(node, attribute)?.parse().ok()
    }

    fn details(&self, node: NodeId, role: Role) -> Details {
        let Some(element) = self.element(node) else { return Details::default() };
        let words = |name: &str| self.words(node, name).unwrap_or_default();
        let linked = |name: &str| self.linked(node, name).into_iter().map(Id::of).collect::<Vec<_>>();
        let or = |one: &str, two: &str| self.words(node, one).unwrap_or_else(|| words(two));
        let is_cell = matches!(role, Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader);
        let span = |one: &str, two: &str| or(one, two).parse::<u32>().unwrap_or(1).clamp(1, 1000);
        let own_labels = self.labels(node).iter().copied().map(Id::of).collect();
        let labels = Some(linked("aria-labelledby")).filter(|labels| !labels.is_empty());
        let live = match role {
            Role::Alert => "assertive",
            Role::Log | Role::Status => "polite",
            _ => "",
        };
        let is_count = matches!(role, Role::Table | Role::Grid | Role::TreeGrid);
        let cells =
            if is_count { ["aria-colcount", "aria-rowcount"] } else { ["aria-colindex", "aria-rowindex"] };
        Details {
            element: element.name.clone(),
            name_in_page: element.attr("id").unwrap_or("").to_owned(),
            role_description: words("aria-roledescription"),
            language: or("lang", "xml:lang"),
            address: element.link().or_else(|| element.attr("src")).unwrap_or("").to_owned(),
            placeholder: or("placeholder", "aria-placeholder"),
            shortcuts: self.words(node, "aria-keyshortcuts").unwrap_or_else(|| element.access_key_label()),
            live: self.words(node, "aria-live").unwrap_or_else(|| live.to_owned()),
            is_atomic: match self.words(node, "aria-atomic") {
                Some(word) => word.eq_ignore_ascii_case("true"),
                None => matches!(role, Role::Alert | Role::Status),
            },
            sort: words("aria-sort"),
            autocomplete: words("aria-autocomplete"),
            spans: is_cell.then(|| [span("colspan", "aria-colspan"), span("rowspan", "aria-rowspan")]),
            cells: cells.map(|name| self.number(node, name)),
            document: self.source.host.document_in(node).map(Id::of),
            active: self.linked(node, "aria-activedescendant").first().copied().map(Id::of),
            controls: linked("aria-controls"),
            labels: labels.unwrap_or(own_labels),
            descriptions: linked("aria-describedby"),
            errors: linked("aria-errormessage"),
            flows_to: linked("aria-flowto"),
        }
    }
}
