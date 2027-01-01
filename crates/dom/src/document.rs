use crate::alive::{Alive, DOCUMENTS};
use crate::changes::{Journals, Seen};
use crate::flat::Slots;
use crate::names::Names;
use crate::registry::{Registries, Registry};
use crate::{Animated, Attribute, DocumentKind, Element, Mode, Namespace, NodeData, NodeId};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Debug)]
struct Node {
    data: NodeData,
    parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    previous: Option<NodeId>,
    next: Option<NodeId>,
    /// The document node this belongs to.
    owner: NodeId,
    seen: Seen,
}

/// What the user is doing with which element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    /// The innermost element under the mouse.
    pub hovered: Option<NodeId>,
    /// The element under the primary pointer press.
    pub active: Option<NodeId>,
    /// Space activates just the focused control, independently of the pointer.
    pub keyboard_active: Option<NodeId>,
    pub focused: Option<NodeId>,
    /// Whether to show where the focus is, as when it was moved with the keyboard.
    pub focus_visible: bool,
    /// How often addresses began to point at other elements. See
    /// [`Document::target`].
    pub target_changes: u32,
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    node: Option<Node>,
}

/// The part of a custom element definition the parser can use while it
/// owns the tree. Script objects stay in the window's registry.
#[derive(Clone, Debug)]
pub(crate) struct Definition {
    pub(crate) local: String,
    pub(crate) disable_shadow: bool,
}

/// Creation names never follow edits to the `is` attribute. Keep handles
/// across detachment and adoption, and forget them when the arena frees them.
#[derive(Debug, Default)]
struct Candidates(HashMap<Box<str>, BTreeSet<NodeId>>);

impl Candidates {
    fn add(&mut self, id: NodeId, data: &NodeData) {
        let NodeData::Element(element) = data else { return };
        let Some(name) = element.custom_name() else { return };
        match self.0.get_mut(name) {
            Some(nodes) => _ = nodes.insert(id),
            None => _ = self.0.insert(name.into(), BTreeSet::from([id])),
        }
    }

    fn remove(&mut self, id: NodeId, data: &NodeData) {
        let NodeData::Element(element) = data else { return };
        let Some(name) = element.custom_name() else { return };
        if let Some(nodes) = self.0.get_mut(name) {
            nodes.remove(&id);
            if nodes.is_empty() {
                self.0.remove(name);
            }
        }
    }
}

/// A tree of nodes, and any that are not in it at the moment. Other documents
/// that share scripts with this one live in here too, each below a document
/// node of its own.
#[derive(Debug)]
pub struct Document {
    slots: Vec<Slot>,
    /// The places that no node is in, the next one to use last.
    free: Vec<u32>,
    root: NodeId,
    /// The document that new nodes belong to.
    current: NodeId,
    pub(crate) version: u64,
    shape: u64,
    /// The elements that were animated last, and how many there were before.
    animated: VecDeque<NodeId>,
    animated_before: u64,
    /// The elements that animate others, wherever they are.
    animations: Vec<NodeId>,
    /// The `<base>` elements, wherever they are.
    pub(crate) bases: Vec<NodeId>,
    /// The `<title>` elements, wherever they are.
    pub(crate) titles: Vec<NodeId>,
    /// The elements that can have a style sheet, wherever they are.
    pub(crate) sheets: Vec<NodeId>,
    interaction: Interaction,
    /// What the addresses of documents point at. It stays that while it is not
    /// in the document, or in another one.
    targets: HashMap<NodeId, NodeId>,
    top_layer: Vec<NodeId>,
    /// Popovers and what opened them.
    anchors: Vec<(NodeId, NodeId)>,
    pub(crate) shadow_roots: Vec<NodeId>,
    /// What scripts put in slots.
    pub(crate) manual_slots: Vec<(NodeId, Vec<NodeId>)>,
    /// What was in slots in a version.
    pub(crate) slots_cache: Mutex<Option<(u64, Arc<Slots>)>>,
    pub(crate) journals: Journals,
    /// The elements that were made since someone wanted to know.
    created: Option<Vec<NodeId>>,
    definitions: HashMap<NodeId, Arc<HashMap<String, Definition>>>,
    pub(crate) registries: Registries,
    candidates: Option<Candidates>,
    /// Each document has at most one inert document for template contents.
    /// An inert document maps to itself, even if its creator has gone away.
    template_documents: HashMap<NodeId, NodeId>,
    /// The languages of documents that have one of their own.
    pub(crate) languages: HashMap<NodeId, String>,
    /// The documents where a `<meta>` for the color scheme was seen outside of the head.
    pub(crate) scattered_schemes: HashSet<NodeId>,
    pub(crate) names: Mutex<Names>,
    /// Avoid group maintenance on pages that have never had a radio input.
    pub(crate) has_radios: bool,
    pub(crate) has_options: bool,
    /// Avoid looking for the `<select>` around nodes on pages that never had any.
    pub(crate) has_selects: bool,
    /// Avoid looking for what shows a choice on pages that never had any.
    pub(crate) has_selectedcontent: bool,
    /// Selects whose `<selectedcontent>` may be out of date.
    pub(crate) changed_selects: Vec<NodeId>,
    /// The chosen option of each single select. An explicit empty choice
    /// lasts until the next change to the list. No entry means no candidate.
    pub(crate) single_selections: HashMap<NodeId, Option<NodeId>>,
    /// The host supplies the HTML constraint rules. Selectors can ask about
    /// them without calling script, dispatching events or borrowing a VM.
    pub validity: fn(&Document, NodeId) -> Option<bool>,
    pub in_range: fn(&Document, NodeId) -> Option<bool>,
    _alive: Alive,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let mut document = Self {
            slots: Vec::new(),
            free: Vec::new(),
            root: NodeId { index: 0, generation: 0 },
            current: NodeId { index: 0, generation: 0 },
            version: 0,
            shape: 0,
            animated: VecDeque::new(),
            animated_before: 0,
            animations: Vec::new(),
            bases: Vec::new(),
            titles: Vec::new(),
            sheets: Vec::new(),
            interaction: Interaction::default(),
            targets: HashMap::new(),
            top_layer: Vec::new(),
            anchors: Vec::new(),
            shadow_roots: Vec::new(),
            manual_slots: Vec::new(),
            slots_cache: Mutex::default(),
            journals: Journals::default(),
            created: None,
            definitions: HashMap::new(),
            registries: Registries::default(),
            candidates: None,
            template_documents: HashMap::new(),
            languages: HashMap::new(),
            scattered_schemes: HashSet::new(),
            names: Mutex::default(),
            has_radios: false,
            has_options: false,
            has_selects: false,
            has_selectedcontent: false,
            changed_selects: Vec::new(),
            single_selections: HashMap::new(),
            validity: |_, _| None,
            in_range: |_, _| None,
            _alive: Alive::new(&DOCUMENTS),
        };
        document.root = document.create(NodeData::Document(DocumentKind::default()));
        document
    }

    /// Another one with the same nodes, which nothing has styles of yet.
    #[must_use]
    pub fn copy(&self) -> Self {
        let slot = |slot: &Slot| {
            let node = slot.node.as_ref().map(|node| Node {
                data: node.data.clone(),
                seen: Seen::default(),
                parent: node.parent,
                first_child: node.first_child,
                last_child: node.last_child,
                previous: node.previous,
                next: node.next,
                owner: node.owner,
            });
            Slot { generation: slot.generation, node }
        };
        Self {
            slots: self.slots.iter().map(slot).collect(),
            free: self.free.clone(),
            animated: self.animated.clone(),
            animations: self.animations.clone(),
            top_layer: self.top_layer.clone(),
            targets: self.targets.clone(),
            anchors: self.anchors.clone(),
            shadow_roots: self.shadow_roots.clone(),
            manual_slots: self.manual_slots.clone(),
            slots_cache: Mutex::default(),
            journals: Journals::default(),
            bases: self.bases.clone(),
            titles: self.titles.clone(),
            sheets: self.sheets.clone(),
            names: Mutex::new(self.names.lock().unwrap_or_else(PoisonError::into_inner).clone()),
            single_selections: self.single_selections.clone(),
            changed_selects: Vec::new(),
            definitions: self.definitions.clone(),
            registries: Registries::default(),
            candidates: None,
            template_documents: self.template_documents.clone(),
            languages: self.languages.clone(),
            scattered_schemes: self.scattered_schemes.clone(),
            created: None,
            _alive: Alive::new(&DOCUMENTS),
            ..*self
        }
    }

    /// Changes whenever anything in here does.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Changes whenever a node comes to a tree, leaves it or moves in it, and
    /// whenever an element may be found by something else. What texts say and
    /// what [`Self::content_mut`] is for do not matter.
    pub fn shape(&self) -> u64 {
        self.shape
    }

    /// Whether elements are found by an attribute, or belong together because of
    /// it. This only knows the usual ones that they are not.
    pub fn is_for_finding(attribute: &str) -> bool {
        !matches!(attribute, "style" | "value" | "checked" | "disabled")
            && !attribute.starts_with("data-")
            && !attribute.starts_with("aria-")
    }

    /// Whether there may be elements that animate others.
    pub fn has_animations(&self) -> bool {
        !self.animations.is_empty()
    }

    /// The elements that animate others, wherever they are.
    pub fn animations(&self) -> impl Iterator<Item = NodeId> {
        self.animations.iter().copied().filter(|node| self.element(*node).is_some())
    }

    /// Changes whenever an animation does something. That does not change the
    /// document, so that not everything that depends on it is made again.
    pub fn animation_version(&self) -> u64 {
        self.animated_before + self.animated.len() as u64
    }

    /// The elements that were animated after a version. `None` if there were
    /// too many.
    pub fn animated_since(&self, version: u64) -> Option<Vec<NodeId>> {
        let first = version.checked_sub(self.animated_before)? as usize;
        let mut nodes: Vec<NodeId> = self.animated.range(first.min(self.animated.len())..).copied().collect();
        nodes.sort_unstable();
        nodes.dedup();
        Some(nodes)
    }

    /// Changes what animations make of an element.
    pub fn set_animated(&mut self, id: NodeId, animated: Option<Animated>) {
        const MAX_KNOWN: usize = 10_000;
        if self.element(id).is_none_or(|element| element.animated() == animated.as_ref()) {
            return;
        }
        let version = self.version;
        let Some(element) = self.content_mut(id) else { return };
        let class = element.shown_attr("class").map(str::to_owned);
        element.extra_mut().animated = animated;
        // Which rules match other elements can depend on classes.
        let is_deep = element.shown_attr("class") != class.as_deref();
        self.version = version + u64::from(is_deep);
        self.shape += u64::from(is_deep);
        if self.animated.len() >= MAX_KNOWN {
            self.animated.pop_front();
            self.animated_before += 1;
        }
        self.animated.push_back(id);
    }

    pub fn interaction(&self) -> Interaction {
        self.interaction
    }

    /// The element that `:target` stands for in a document:
    /// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#target-element>
    pub fn target(&self, document: NodeId) -> Option<NodeId> {
        self.targets.get(&document).copied().filter(|id| self.is_target(*id))
    }

    pub fn is_target(&self, id: NodeId) -> bool {
        self.contains(id) && self.targets.get(&self.owner(id)) == Some(&id)
    }

    /// Those of all documents.
    pub fn targets(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.targets.values().copied().filter(|id| self.is_target(*id))
    }

    pub fn set_target(&mut self, document: NodeId, target: Option<NodeId>) {
        if self.targets.get(&document).copied() == target {
            return;
        }
        let mut targets = std::mem::take(&mut self.targets);
        targets.retain(|document, _| self.contains(*document));
        match target {
            Some(target) => _ = targets.insert(document, target),
            None => _ = targets.remove(&document),
        }
        self.targets = targets;
        self.interaction.target_changes = self.interaction.target_changes.wrapping_add(1);
    }

    pub fn set_interaction(&mut self, interaction: Interaction) {
        self.interaction = interaction;
    }

    /// What shows on top of everything else in its document, the last above
    /// the others: <https://drafts.csswg.org/css-position-4/#top-layer>
    pub fn top_layer(&self) -> &[NodeId] {
        &self.top_layer
    }

    /// The last fullscreen element can have a dialog or popover above it.
    pub fn fullscreen_element(&self, document: NodeId) -> Option<NodeId> {
        self.top_layer.iter().rev().copied().find(|&id| {
            self.owner(id) == document
                && self.element(id).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.fullscreen)
        })
    }

    /// `is_frame` says that a frame was asked for, and not what is in it.
    pub fn enter_fullscreen(&mut self, id: NodeId, is_frame: bool) {
        let extra = self.element(id).and_then(|e| e.extra.as_ref());
        let is_frame = is_frame || extra.is_some_and(|e| e.fullscreen_frame);
        self.add_to_top_layer(id);
        if let Some(element) = self.element_mut(id) {
            let extra = element.extra_mut();
            (extra.fullscreen, extra.fullscreen_frame) = (true, is_frame);
        }
    }

    /// The element that another one is placed next to if its style does not name
    /// one: <https://drafts.csswg.org/css-anchor-position/#implicit-anchor-element>
    pub fn implicit_anchor(&self, id: NodeId) -> Option<NodeId> {
        self.anchors.iter().find(|(own, _)| *own == id).map(|(_, anchor)| *anchor)
    }

    pub fn set_implicit_anchor(&mut self, id: NodeId, anchor: Option<NodeId>) {
        self.anchors.retain(|(own, _)| *own != id);
        self.anchors.extend(anchor.map(|anchor| (id, anchor)));
    }

    pub fn add_to_top_layer(&mut self, id: NodeId) {
        self.remove_from_top_layer(id);
        self.top_layer.push(id);
    }

    pub fn remove_from_top_layer(&mut self, id: NodeId) {
        if let Some(extra) = self.element_mut(id).and_then(|e| e.extra.as_mut()) {
            (extra.fullscreen, extra.fullscreen_frame) = (false, false);
        }
        self.version += 1;
        self.note_top_layer(id);
        self.top_layer.retain(|n| *n != id);
    }

    /// Whether the user cannot use a node, because of an attribute or a dialog:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees>
    pub fn is_inert(&self, id: NodeId) -> bool {
        let owner = self.owner(id);
        let is_modal =
            |n: &&NodeId| self.element(**n).and_then(|e| e.extra.as_ref()).is_some_and(|e| e.modal);
        let modal = self.top_layer.iter().rev().filter(|n| self.owner(**n) == owner).find(is_modal);
        let mut next = Some(id);
        while let Some(node) = next {
            if self.element(node).is_some_and(|e| e.namespace == Namespace::Html && e.attr("inert").is_some())
            {
                return true;
            }
            if modal == Some(&node) {
                return false;
            }
            next = self.flat_parent(node);
        }
        modal.is_some()
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Says which document new nodes belong to. Returns which one it was.
    pub fn set_current(&mut self, document: NodeId) -> NodeId {
        std::mem::replace(&mut self.current, document)
    }

    /// Number of live nodes, including the document node.
    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    /// The nodes that were created after `mark` was 0 or returned from here, in
    /// that order, and what to pass next time. This leaves out those that took
    /// the place of nodes that are gone.
    pub fn created_since(&self, mark: usize) -> (Vec<NodeId>, usize) {
        let slots = self.slots.iter().enumerate().skip(mark).filter(|(_, slot)| slot.node.is_some());
        let id = |index: usize, generation| NodeId { index: index as u32, generation };
        (slots.map(|(index, slot)| id(index, slot.generation)).collect(), self.slots.len())
    }

    /// Has new nodes take the first places that are free, one after the other.
    /// Trees leave theirs in any order, and tables that are as long as the last
    /// place in use would soon all be as long as this one. For after many nodes
    /// went.
    pub fn sort_places(&mut self) {
        // This is fast for what is in order already, or nearly.
        self.free.sort_by(|a, b| b.cmp(a));
    }

    pub fn is_empty(&self) -> bool {
        self.first_child(self.root).is_none()
    }

    pub fn create(&mut self, data: NodeData) -> NodeId {
        self.create_in(self.current, data)
    }

    /// Create in the intended document from the start. A template needs to
    /// know this before creating its associated fragment.
    pub fn create_in(&mut self, owner: NodeId, mut data: NodeData) -> NodeId {
        // A template has its content from the start:
        // https://html.spec.whatwg.org/multipage/scripting.html#the-template-element
        if let NodeData::Element(element) = &mut data
            && element.is_html("template")
            && element.extra.as_ref().is_none_or(|extra| extra.content.is_none())
        {
            let inert = self.template_owner(owner);
            element.extra_mut().content = Some(self.add(inert, NodeData::Fragment));
        }
        let is_animation = matches!(&data, NodeData::Element(element) if element.is_animation());
        let is_base = matches!(&data, NodeData::Element(element) if element.is_html("base"));
        let is_title = matches!(&data, NodeData::Element(element) if element.is_html("title"));
        self.has_radios |= matches!(&data, NodeData::Element(e) if crate::forms::radio::is_radio(e));
        self.has_options |= matches!(&data, NodeData::Element(e) if e.is_html("option"));
        self.has_selects |= matches!(&data, NodeData::Element(e) if e.is_html("select"));
        self.has_selectedcontent |= matches!(&data, NodeData::Element(e) if e.is_html("selectedcontent"));
        let has_sheet = matches!(&data, NodeData::Element(e) if matches!(e.name.as_str(), "style" | "link"));
        let is_shadow_root = matches!(data, NodeData::ShadowRoot { .. });
        let id = self.add(owner, data);
        if is_animation {
            self.animations.push(id);
        }
        if is_base {
            self.bases.push(id);
        }
        if is_title {
            self.titles.push(id);
        }
        if has_sheet {
            self.sheets.push(id);
        }
        if is_shadow_root {
            self.shadow_roots.push(id);
        }
        if let Some(candidates) = &mut self.candidates
            && let Some(node) = &self.slots[id.index()].node
        {
            candidates.add(id, &node.data);
        }
        id
    }

    /// Starts or ends a list of all elements that are made.
    pub fn note_created(&mut self, notes: bool) {
        self.created = notes.then(|| self.created.take().unwrap_or_default());
    }

    /// Those that were made since then, or are gone by now.
    pub fn created(&self) -> &[NodeId] {
        self.created.as_deref().unwrap_or_default()
    }

    fn add(&mut self, owner: NodeId, data: NodeData) -> NodeId {
        let is_element = matches!(data, NodeData::Element(_));
        let id = self.add_slot(owner, data);
        if let Some(created) = self.created.as_mut().filter(|_| is_element) {
            created.push(id);
        }
        id
    }

    fn add_slot(&mut self, owner: NodeId, data: NodeData) -> NodeId {
        self.version += 1;
        let node = Node {
            data,
            parent: None,
            first_child: None,
            last_child: None,
            previous: None,
            next: None,
            owner,
            seen: Seen::default(),
        };
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            let id = NodeId { index, generation: slot.generation };
            self.note_names(id);
            return id;
        }
        let index = u32::try_from(self.slots.len()).expect("more than u32::MAX nodes");
        self.slots.push(Slot { generation: 0, node: Some(node) });
        let id = NodeId { index, generation: 0 };
        self.note_names(id);
        id
    }

    pub fn create_element(&mut self, name: &str, attributes: Vec<Attribute>) -> NodeId {
        self.create(NodeData::Element(Element::new(name, attributes)))
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.create(NodeData::Text(text.to_owned()))
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        let slot = self.slots.get(id.index as usize)?;
        (slot.generation == id.generation).then_some(slot.node.as_ref())?
    }

    pub(crate) fn seen(&self, id: NodeId) -> Option<&Seen> {
        self.node(id).map(|node| &node.seen)
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        let slot = self.slots.get_mut(id.index as usize)?;
        (slot.generation == id.generation).then_some(slot.node.as_mut())?
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.node(id).is_some()
    }

    pub fn data(&self, id: NodeId) -> Option<&NodeData> {
        self.node(id).map(|n| &n.data)
    }

    pub fn data_mut(&mut self, id: NodeId) -> Option<&mut NodeData> {
        self.version += 1;
        let is_text =
            matches!(self.data(id), Some(NodeData::Text(_) | NodeData::CData(_) | NodeData::Comment(_)));
        self.shape += u64::from(!is_text);
        self.note_data(id);
        self.note_names(id);
        self.node_mut(id).map(|n| &mut n.data)
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match self.data_mut(id)? {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    /// An element, to change what the user or a script put in it, or attributes
    /// that are not [for finding it](Self::is_for_finding).
    pub fn content_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        let shape = self.shape;
        self.data_mut(id)?;
        self.shape = shape;
        match &mut self.node_mut(id)?.data {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    /// The document node that `id` belongs to, or `id` itself if it is one.
    pub fn owner(&self, id: NodeId) -> NodeId {
        match self.node(id) {
            Some(node) if !matches!(node.data, NodeData::Document(_)) => node.owner,
            Some(_) => id,
            None => self.root,
        }
    }

    pub fn set_owner(&mut self, id: NodeId, owner: NodeId) {
        if let Some(node) = self.node_mut(id) {
            node.owner = owner;
        }
    }

    /// <https://html.spec.whatwg.org/multipage/scripting.html#appropriate-template-contents-owner-document>
    pub fn template_owner(&mut self, document: NodeId) -> NodeId {
        if let Some(inert) = self.template_document(document) {
            return inert;
        }
        let kind = DocumentKind { xml: self.kind(document).xml, ..DocumentKind::default() };
        let inert = self.add(document, NodeData::Document(kind));
        self.template_documents.insert(document, inert);
        self.template_documents.insert(inert, inert);
        inert
    }

    /// The existing association, without allocating one during tracing.
    pub fn template_document(&self, document: NodeId) -> Option<NodeId> {
        self.template_documents.get(&document).copied()
    }

    pub fn register_element(&mut self, document: NodeId, name: &str, local: &str, disable_shadow: bool) {
        let map = self.definitions.entry(document).or_default();
        Arc::make_mut(map).insert(name.to_owned(), Definition { local: local.to_owned(), disable_shadow });
    }

    /// Matching elements in shadow-including tree order at definition time.
    /// Pages without definitions and copies made for layout need no index.
    pub fn upgrade_candidates(&mut self, document: NodeId, name: &str, local: &str) -> Vec<NodeId> {
        self.upgrade_candidates_of(document, Registry::Global, name, local)
    }

    /// The same for the elements that have this registry.
    pub fn upgrade_candidates_of(
        &mut self,
        document: NodeId,
        registry: Registry,
        name: &str,
        local: &str,
    ) -> Vec<NodeId> {
        if self.candidates.is_none() {
            let mut candidates = Candidates::default();
            for (index, slot) in self.slots.iter().enumerate() {
                if let Some(node) = &slot.node {
                    let id = NodeId { index: index as u32, generation: slot.generation };
                    candidates.add(id, &node.data);
                }
            }
            self.candidates = Some(candidates);
        }
        let Some(nodes) = self.candidates.as_ref().and_then(|c| c.0.get(name)) else {
            return Vec::new();
        };
        let matches = |&id: &NodeId| {
            self.owner(id) == document
                && self.registry(id) == registry
                && self.element(id).is_some_and(|e| e.name == local && e.custom_name() == Some(name))
        };
        let mut found = Vec::new();
        for id in nodes.iter().copied().filter(matches) {
            if self.shadow_including_root(id) != document {
                continue;
            }
            found.push(id);
            // For a large group, walking the tree once beats ranking siblings
            // separately for each candidate in a long list.
            if found.len() > 8 {
                let mut all = self.shadow_including_descendants(document);
                all.retain(matches);
                return all;
            }
        }
        if found.len() > 1 {
            found.sort_by_cached_key(|&id| {
                let mut path = Vec::new();
                let mut node = id;
                while let Some(parent) = self.parent(node).or_else(|| self.host(node)) {
                    // The shadow root precedes all of the host's light children.
                    path.push(if self.host(node).is_some() { 0 } else { self.index_of(node) + 1 });
                    node = parent;
                }
                path.reverse();
                path
            });
        }
        found
    }

    fn definition(&self, owner: NodeId, registry: Registry, element: &Element) -> Option<&Definition> {
        let found = match registry {
            Registry::Global if self.definitions.is_empty() => None,
            Registry::Global => self.definitions.get(&owner)?.get(element.custom_name()?),
            Registry::None { .. } => None,
            Registry::Scoped(number) => self.registries.definition(number, element.custom_name()?),
        };
        found.filter(|d| d.local == element.name)
    }

    pub fn has_definition(&self, owner: NodeId, registry: Registry, element: &Element) -> bool {
        self.definition(owner, registry, element).is_some()
    }

    pub fn disables_shadow(&self, node: NodeId) -> bool {
        self.element(node)
            .and_then(|e| self.definition(self.owner(node), self.registry(node), e))
            .is_some_and(|d| d.disable_shadow)
    }

    /// What kind of document a node belongs to.
    pub fn kind(&self, id: NodeId) -> DocumentKind {
        match self.data(self.owner(id)) {
            Some(NodeData::Document(kind)) => *kind,
            _ => DocumentKind::default(),
        }
    }

    /// Whether the user can edit what is in an element:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#editing-host>
    pub fn is_editing_host(&self, id: NodeId) -> bool {
        let is_set = |element: &Element| {
            element.namespace == Namespace::Html
                && element.attr("contenteditable").is_some_and(|value| {
                    ["", "true", "plaintext-only"].iter().any(|word| value.eq_ignore_ascii_case(word))
                })
        };
        self.element(id).is_some_and(|element| {
            is_set(element) || self.parent(id).is_some_and(|parent| self.is_design(parent))
        })
    }

    /// Content editing follows DOM parents, even where a slot supplies the
    /// style parent. An invalid value inherits like an absent attribute.
    pub fn is_content_editable(&self, id: NodeId) -> bool {
        for node in std::iter::once(id).chain(self.ancestors(id)) {
            if self.is_editing_host(node) {
                return true;
            }
            let value = self.element(node).and_then(|e| e.attr("contenteditable"));
            if value.is_some_and(|value| value.eq_ignore_ascii_case("false")) {
                return false;
            }
        }
        false
    }

    /// Whether a node is a document that the user can edit.
    pub fn is_design(&self, id: NodeId) -> bool {
        matches!(self.data(id), Some(NodeData::Document(DocumentKind { design: true, .. })))
    }

    pub fn set_design(&mut self, id: NodeId, design: bool) {
        if self.is_design(id) != design
            && let Some(NodeData::Document(kind)) = self.data_mut(id)
        {
            kind.design = design;
            self.note_whole(id);
        }
    }

    pub fn set_mode(&mut self, id: NodeId, mode: Mode) {
        if let Some(NodeData::Document(kind)) = self.data_mut(id) {
            kind.mode = mode;
        }
    }

    /// The topmost node of the tree `id` is in, which may be `id` itself.
    pub fn root_of(&self, id: NodeId) -> NodeId {
        self.ancestors(id).last().unwrap_or(id)
    }

    /// Like [`Self::root_of`], but goes on from shadow roots to what they
    /// belong to.
    pub fn shadow_including_root(&self, id: NodeId) -> NodeId {
        let mut root = self.root_of(id);
        while let Some(NodeData::ShadowRoot { host, .. }) = self.data(root) {
            root = self.root_of(*host);
        }
        root
    }

    /// Whether `id` is in a document, through shadow roots too.
    pub fn is_connected(&self, id: NodeId) -> bool {
        matches!(self.data(self.shadow_including_root(id)), Some(NodeData::Document(_)))
    }

    /// Whether `inner` is `outer` or below it.
    pub fn is_inclusive_descendant(&self, inner: NodeId, outer: NodeId) -> bool {
        inner == outer || self.ancestors(inner).any(|a| a == outer)
    }

    /// Whether `outer` is `inner` or around it, counting the hosts of shadow
    /// trees and of template contents:
    /// <https://dom.spec.whatwg.org/#concept-tree-host-including-inclusive-ancestor>
    pub fn is_host_including_ancestor(&self, outer: NodeId, inner: NodeId) -> bool {
        let Some(data) = self.data(outer) else { return false };
        // Only nodes that something is in can be around anything.
        if matches!(data, NodeData::Text(_) | NodeData::Comment(_)) {
            return outer == inner;
        }
        let mut next = inner;
        loop {
            if self.is_inclusive_descendant(next, outer) {
                return true;
            }
            let root = self.root_of(next);
            next = match self.data(root) {
                Some(NodeData::ShadowRoot { host, .. }) => *host,
                Some(NodeData::Fragment) => {
                    // Fragments do not know their template. The template can
                    // itself be in a shadow tree or another template's content.
                    let mut trees = vec![outer];
                    while let Some(tree) = trees.pop() {
                        for node in std::iter::once(tree).chain(self.descendants(tree)) {
                            let Some(extra) = self.element(node).and_then(|e| e.extra.as_deref()) else {
                                continue;
                            };
                            if extra.content == Some(root) {
                                return true;
                            }
                            trees.extend(extra.shadow_root);
                            trees.extend(extra.content);
                        }
                    }
                    return false;
                }
                _ => return false,
            };
        }
    }

    pub fn is_shadow_including_ancestor(&self, outer: NodeId, inner: NodeId) -> bool {
        let mut next = inner;
        loop {
            if self.is_inclusive_descendant(next, outer) {
                return true;
            }
            let Some(NodeData::ShadowRoot { host, .. }) = self.data(self.root_of(next)) else {
                return false;
            };
            next = *host;
        }
    }

    /// A node and all below it, shadow trees included and each right after its host.
    pub fn shadow_including_descendants(&self, id: NodeId) -> Vec<NodeId> {
        if !self.has_shadow_roots() {
            return std::iter::once(id).chain(self.descendants(id)).collect();
        }
        let mut found = Vec::new();
        let mut work = vec![id];
        while let Some(id) = work.pop() {
            found.push(id);
            let mark = work.len();
            work.extend(self.children(id));
            work[mark..].reverse();
            work.extend(self.shadow_root(id));
        }
        found
    }

    pub fn has_shadow_roots(&self) -> bool {
        !self.shadow_roots.is_empty()
    }

    pub fn shadow_root(&self, id: NodeId) -> Option<NodeId> {
        self.element(id)?.extra.as_ref()?.shadow_root
    }

    /// How many siblings are before a node.
    pub fn index_of(&self, id: NodeId) -> u32 {
        std::iter::successors(self.previous_sibling(id), |n| self.previous_sibling(*n)).count() as u32
    }

    /// Which of two nodes in the same tree comes first.
    pub fn compare(&self, a: NodeId, b: NodeId) -> Ordering {
        let path = |id: NodeId| {
            let mut path: Vec<NodeId> = std::iter::once(id).chain(self.ancestors(id)).collect();
            path.reverse();
            path
        };
        let (left, right) = (path(a), path(b));
        let shared = left.iter().zip(&right).take_while(|(a, b)| a == b).count();
        match (left.get(shared), right.get(shared)) {
            (None, None) => Ordering::Equal,
            (None, _) => Ordering::Less,
            (_, None) => Ordering::Greater,
            (Some(a), Some(b)) => {
                let mut after = std::iter::successors(Some(*a), |n| self.next_sibling(*n));
                if after.any(|n| n == *b) { Ordering::Less } else { Ordering::Greater }
            }
        }
    }

    /// The node after `id` and everything below it, in tree order.
    pub fn next_outside(&self, id: NodeId) -> Option<NodeId> {
        std::iter::once(id).chain(self.ancestors(id)).find_map(|n| self.next_sibling(n))
    }

    pub fn next_in_tree(&self, id: NodeId) -> Option<NodeId> {
        self.first_child(id).or_else(|| self.next_outside(id))
    }

    /// The shadow root and template content that belong to an element.
    pub fn attached(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        let extra = self.element(id).and_then(|e| e.extra.as_deref());
        let roots = |e: &'_ crate::Extra| {
            [e.content, e.shadow_root].into_iter().flatten().chain(e.attribute_nodes.clone())
        };
        extra.into_iter().flat_map(roots)
    }

    /// The nodes that are not part of another tree, and not a document.
    pub fn loose_roots(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let node = slot.node.as_ref()?;
            node.parent.is_none().then_some(NodeId { index: index as u32, generation: slot.generation })
        })
    }

    /// Whether an element or something it is in is disabled:
    /// <https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled>
    pub fn is_disabled(&self, id: NodeId) -> bool {
        let Some(element) = self.element(id) else { return false };
        if element.is_disabled() {
            return true;
        }
        match element.name.as_str() {
            "option" => self.option_group(id).and_then(|p| self.element(p)).is_some_and(Element::is_disabled),
            "optgroup" => false,
            _ if element.can_be_disabled() => {
                let mut below = id;
                self.ancestors(id).any(|around| {
                    let child = std::mem::replace(&mut below, around);
                    let is_fieldset =
                        self.element(around).is_some_and(|e| e.is_html("fieldset") && e.is_disabled());
                    let legend = || {
                        self.children(around).find(|n| self.element(*n).is_some_and(|e| e.is_html("legend")))
                    };
                    is_fieldset && legend() != Some(child)
                })
            }
            _ => false,
        }
    }

    /// Whether an element is a disabled control, which hears of no clicks and
    /// keeps them from what is around it. A `<fieldset>` does not do that.
    pub fn blocks_clicks(&self, id: NodeId) -> bool {
        self.is_disabled(id) && !self.element(id).is_some_and(|e| e.is_html("fieldset"))
    }

    /// The text a form control holds:
    /// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value>
    pub fn control_value(&self, id: NodeId) -> String {
        let Some(element) = self.element(id) else { return String::new() };
        if element.is_html("output") {
            return self.text_content(id);
        }
        if let Some(value) = element.extra.as_ref().and_then(|e| e.value.clone()) {
            return value;
        }
        match element.name.as_str() {
            "textarea" => self.children(id).filter_map(|n| self.text(n)).collect(),
            _ => {
                let value = element.attr("value").unwrap_or("");
                if element.is_number_input() && crate::forms::number::parse(value).is_none() {
                    return String::new();
                }
                if element.is_email_input() {
                    return crate::forms::email::sanitize(value, element.attr("multiple").is_some());
                }
                value.to_owned()
            }
        }
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match self.data(id)? {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    pub fn text(&self, id: NodeId) -> Option<&str> {
        match self.data(id)? {
            NodeData::Text(text) | NodeData::CData(text) => Some(text),
            _ => None,
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.parent
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.first_child
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.last_child
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.next
    }

    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.previous
    }

    pub fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).filter(|p| self.element(*p).is_some())
    }

    pub fn previous_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.previous_sibling(id), |n| self.previous_sibling(*n))
            .find(|n| self.element(*n).is_some())
    }

    pub fn next_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.next_sibling(id), |n| self.next_sibling(*n))
            .find(|n| self.element(*n).is_some())
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { document: self, next: self.first_child(id) }
    }

    /// The first `<summary>` of a `<details>`, which shows even if that is closed.
    pub fn main_summary(&self, details: NodeId) -> Option<NodeId> {
        let is = |id: NodeId, name: &str| self.element(id).is_some_and(|element| element.is_html(name));
        if !is(details, "details") {
            return None;
        }
        self.children(details).find(|child| is(*child, "summary"))
    }

    /// Whether this is that of its parent. Few elements are a `<summary>`, so
    /// this seldom looks at others.
    pub fn is_main_summary(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|element| element.is_html("summary"))
            && self.parent(id).and_then(|parent| self.main_summary(parent)) == Some(id)
    }

    /// Whether this is the button that a `<select>` shows in place of the label
    /// of its choice, if it is one that pages can style.
    pub fn is_picker_button(&self, id: NodeId) -> bool {
        let is = |id: NodeId, name: &str| self.element(id).is_some_and(|element| element.is_html(name));
        is(id, "button")
            && self.parent(id).is_some_and(|parent| is(parent, "select"))
            && self.previous_element(id).is_none()
    }

    /// Whether a child is not in the `::details-content` or `::picker()` that its
    /// parent has.
    pub fn is_first_part(&self, id: NodeId) -> bool {
        self.is_main_summary(id) || self.is_picker_button(id)
    }

    /// `id`'s parent, then its parent, up to the document node.
    pub fn ancestors(&self, id: NodeId) -> Ancestors<'_> {
        Ancestors { document: self, next: self.parent(id) }
    }

    /// Everything below `id` in tree order, excluding `id`.
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants { document: self, scope: id, next: self.first_child(id) }
    }

    pub fn text_content(&self, id: NodeId) -> String {
        self.descendants(id).filter_map(|n| self.text(n)).collect()
    }

    /// Moves `child` to the end of `parent`. Returns false, changing nothing,
    /// if either handle is stale or the move would create a cycle.
    pub fn append(&mut self, parent: NodeId, child: NodeId) -> bool {
        self.insert_before(parent, child, None)
    }

    /// Moves `child` under `parent`, before `reference` (or last, if `None`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> bool {
        let valid = self.contains(parent)
            && self.contains(child)
            && parent != child
            && reference != Some(child)
            && reference.is_none_or(|r| self.parent(r) == Some(parent))
            // Only a node with children can be its new parent's ancestor.
            && (self.first_child(child).is_none() || self.ancestors(parent).all(|a| a != child));
        if !valid {
            return false;
        }
        self.version += 1;
        self.shape += 1;
        self.detach(child);
        let previous = match reference {
            Some(r) => self.previous_sibling(r),
            None => self.last_child(parent),
        };
        if let Some(node) = self.node_mut(child) {
            node.parent = Some(parent);
            node.previous = previous;
            node.next = reference;
        }
        match previous.and_then(|p| self.node_mut(p)) {
            Some(node) => node.next = Some(child),
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.first_child = Some(child);
                }
            }
        }
        match reference.and_then(|r| self.node_mut(r)) {
            Some(node) => node.previous = Some(child),
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.last_child = Some(child);
                }
            }
        }
        self.note_added(parent, child);
        if self.has_options {
            crate::forms::select::inserted(self, child);
        }
        crate::forms::radio::tree_changed(self, child, true);
        true
    }

    /// Unlinks `id` from its parent, keeping it and its subtree alive.
    pub fn detach(&mut self, id: NodeId) {
        self.version += 1;
        self.shape += 1;
        let reset = self.has_options.then(|| crate::forms::select::removing(self, id)).flatten();
        let shown = self.has_selectedcontent.then(|| crate::forms::select::losing(self, id)).flatten();
        let Some(node) = self.node_mut(id) else { return };
        let (parent, previous, next) = (node.parent.take(), node.previous.take(), node.next.take());
        let Some(parent) = parent else { return };
        self.note_removed(parent, id, next);
        match previous.and_then(|p| self.node_mut(p)) {
            Some(node) => node.next = next,
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.first_child = next;
                }
            }
        }
        match next.and_then(|n| self.node_mut(n)) {
            Some(node) => node.previous = previous,
            None => {
                if let Some(node) = self.node_mut(parent) {
                    node.last_child = previous;
                }
            }
        }
        if let Some(select) = reset {
            crate::forms::select::fallback(self, select);
        }
        if let Some(select) = shown {
            crate::forms::select::note_change(self, select);
        }
    }

    /// Destroys `id` and its subtree. Every handle into it becomes stale.
    /// The document node cannot be removed.
    pub fn remove(&mut self, id: NodeId) {
        self.remove_except(id, |_| false);
    }

    /// The same, but the content of templates stays if it is still needed.
    pub fn remove_except(&mut self, id: NodeId, is_needed: impl Fn(NodeId) -> bool) {
        if id == self.root || !self.contains(id) {
            return;
        }
        self.detach(id);
        let mut doomed = vec![id];
        let mut next = 0;
        while let Some(id) = doomed.get(next).copied() {
            next += 1;
            doomed.extend(self.children(id));
            // Parsers put a shadow tree into its template before the host has it.
            let is_own = |root: &NodeId| self.host(*root).is_none_or(|host| host == id);
            doomed.extend(self.attached(id).filter(|root| is_own(root) && !is_needed(*root)));
        }
        for id in &doomed {
            if matches!(self.data(*id), Some(NodeData::Document(_))) {
                self.forget_changes(*id);
            }
        }
        doomed.iter().for_each(|id| self.note_gone(*id));
        if self.has_radios {
            self.forget_radios(&doomed);
        }
        self.forget_parser_links(&doomed);
        for id in doomed {
            // What was attached may be gone already, and its place taken.
            if !self.contains(id) {
                continue;
            }
            if !self.single_selections.is_empty() {
                self.single_selections.remove(&id);
            }
            if matches!(self.data(id), Some(NodeData::Document(_))) {
                self.definitions.remove(&id);
                self.targets.remove(&id);
                self.languages.remove(&id);
                self.scattered_schemes.remove(&id);
                if self.template_documents.remove(&id) == Some(id) {
                    self.template_documents.retain(|_, inert| *inert != id);
                }
            }
            self.registries.forget(id);
            let slot = &mut self.slots[id.index as usize];
            if let Some(candidates) = &mut self.candidates
                && let Some(node) = &slot.node
            {
                candidates.remove(id, &node.data);
            }
            slot.node = None;
            slot.generation = slot.generation.wrapping_add(1);
            self.free.push(id.index);
        }
        let mut roots = std::mem::take(&mut self.shadow_roots);
        roots.retain(|root| self.contains(*root));
        self.shadow_roots = roots;
        let mut titles = std::mem::take(&mut self.titles);
        titles.retain(|title| self.contains(*title));
        self.titles = titles;
        let mut sheets = std::mem::take(&mut self.sheets);
        sheets.retain(|sheet| self.contains(*sheet));
        self.sheets = sheets;
        // Each address in a document is relative to one of these, if there are any.
        let mut bases = std::mem::take(&mut self.bases);
        bases.retain(|base| self.contains(*base));
        self.bases = bases;
        let mut anchors = std::mem::take(&mut self.anchors);
        anchors.retain(|(own, _)| self.contains(*own));
        self.anchors = anchors;
        let mut slots = std::mem::take(&mut self.manual_slots);
        slots.retain(|(slot, _)| self.contains(*slot));
        self.manual_slots = slots;
    }
}

pub struct Children<'a> {
    document: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.next_sibling(id);
        Some(id)
    }
}

pub struct Ancestors<'a> {
    document: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Ancestors<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.parent(id);
        Some(id)
    }
}

pub struct Descendants<'a> {
    document: &'a Document,
    scope: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.document.node(id).and_then(|node| self.after(id, node));
        Some(id)
    }
}

impl<'a> Descendants<'a> {
    /// What comes after a node, which is looked up only once.
    #[inline]
    fn after(&self, id: NodeId, mut node: &'a Node) -> Option<NodeId> {
        if node.first_child.is_some() {
            return node.first_child;
        }
        let mut current = id;
        loop {
            if current == self.scope {
                return None;
            }
            if node.next.is_some() {
                return node.next;
            }
            current = node.parent?;
            node = self.document.node(current)?;
        }
    }

    /// Only the elements, each with what it is.
    pub fn elements(mut self) -> impl Iterator<Item = (NodeId, &'a Element)> {
        std::iter::from_fn(move || {
            loop {
                let id = self.next?;
                let node = self.document.node(id)?;
                self.next = self.after(id, node);
                if let NodeData::Element(element) = &node.data {
                    return Some((id, element));
                }
            }
        })
    }
}
