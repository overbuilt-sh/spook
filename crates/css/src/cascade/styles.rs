//! The styles of a document over time. After a change only those that may
//! depend on it are worked out again.

use super::containers::{self, Containers, Lookup};
use super::custom::Substitutions;
use super::effects::{Effect, Effects};
use super::engine::{Context, HighlightDecoration, Matches, PARTS, Samples, Shared, may_be_base};
use super::nearness::Nearness;
use super::{BarLook, ComputedStyle, FontUnits, StyleEngine, Viewport};
use crate::hash::{FastMap, FastSet};
use crate::selectors::PseudoElement;
use crate::selectors::dependencies::Feature;
use crate::selectors::marks::{Marks, Subject, mark};
use crate::selectors::names::{Filter, Name};
use crate::selectors::{Facts, Having, Known, Sought, State, Tree, having_state, work};
use crate::values::background::Shadow;
use crate::values::content::ContentItem;
use crate::values::motion::MotionStyle;
use crate::values::{Color, Declaration, Display, LengthPercentage, Longhand};
use spook_dom::{Change, Document, Element, Namespace, NodeData, NodeId, Selects};
use std::cell::RefCell;
use std::ops::Index;
use std::rc::Rc;

/// How a highlight changes the text of an element. What no rule says is absent.
#[derive(Clone, Debug)]
pub struct HighlightPaint {
    pub background: Option<Color>,
    /// Whether the background is `currentColor`, which is the ink.
    pub background_follows: bool,
    pub ink: Option<Color>,
    /// Whether the ink is `currentColor`, which is that of the layer below.
    pub follows: bool,
    /// Lines of its own, next to those that the element has.
    pub decoration: Option<crate::decoration::TextDecoration>,
    /// How far its underlines are below the baseline. Without a rule it is as
    /// far as those of the element.
    pub underline_offset: Option<Option<LengthPercentage>>,
    /// Shadows of its own, over its background. The first one is on top.
    pub shadows: Option<Rc<[Shadow]>>,
}

/// Which highlighted text a rule is about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HighlightLayer<'a> {
    /// `::selection`
    Selection,
    /// `::target-text`
    TargetText,
    /// `::highlight()`
    Named(&'a str),
}

impl<'a> HighlightLayer<'a> {
    fn of(name: Option<&'a str>) -> Self {
        name.map_or(Self::Selection, Self::Named)
    }
}

/// The document that elements are in, and the element that shows it, if any.
#[derive(Clone, Copy)]
pub struct Around {
    pub root: NodeId,
    pub container: Option<NodeId>,
}

/// The computed style of every element that shows somewhere.
#[derive(Clone, Default)]
pub struct StyleMap {
    /// By the index of the node.
    entries: Vec<Option<Entry>>,
    /// Keep ordinary Tab navigation independent of the number of styled nodes.
    reading: FastSet<NodeId>,
    marker_hosts: FastSet<NodeId>,
    /// The elements that give timelines a name.
    namers: FastSet<NodeId>,
    current_markers: FastSet<NodeId>,
    pub(super) marker_columns: FastMap<NodeId, (usize, Option<usize>)>,
}

#[derive(Clone)]
struct Entry {
    node: NodeId,
    style: Rc<ComputedStyle>,
    /// What it would be without effects, if there are any.
    base: Option<Rc<ComputedStyle>>,
    matches: Rc<Matches>,
}

impl StyleMap {
    /// Those of a tree that no style sheet is for.
    pub fn of(styles: impl IntoIterator<Item = (NodeId, Rc<ComputedStyle>)>) -> Self {
        let mut map = Self::default();
        for (node, style) in styles {
            map.insert(Entry { node, style, base: None, matches: Rc::default() });
        }
        map
    }

    /// Those of all elements, in no particular order.
    pub fn all(&self) -> impl Iterator<Item = &Rc<ComputedStyle>> {
        self.entries.iter().flatten().map(|entry| &entry.style)
    }

    /// The same with their elements.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &Rc<ComputedStyle>)> {
        self.entries.iter().flatten().map(|entry| (entry.node, &entry.style))
    }

    pub fn get(&self, id: &NodeId) -> Option<&Rc<ComputedStyle>> {
        self.entry(*id).map(|entry| &entry.style)
    }

    /// Whether something does not show because an element around it skips what
    /// is in it, or is a closed `<details>`.
    pub fn is_skipped(&self, document: &Document, node: NodeId) -> bool {
        let mut inner = node;
        while let Some(outer) = document.flat_parent(inner) {
            let skips =
                |style: &Rc<ComputedStyle>| style.skips_content() || style.folds_away(document, inner);
            if self.get(&outer).is_some_and(skips) {
                return true;
            }
            inner = outer;
        }
        false
    }

    pub fn reading_candidates(&self) -> impl Iterator<Item = (NodeId, &Rc<ComputedStyle>)> {
        self.reading.iter().filter_map(|id| Some((*id, self.get(id)?)))
    }

    /// The elements that give timelines a name, in no particular order.
    pub fn timeline_namers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.namers.iter().copied()
    }

    pub fn marker_hosts(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.marker_hosts.iter().copied()
    }

    pub fn is_current_marker(&self, id: NodeId) -> bool {
        self.current_markers.contains(&id)
    }

    pub fn has_marker_groups(&self) -> bool {
        !self.marker_hosts.is_empty() || !self.current_markers.is_empty() || !self.marker_columns.is_empty()
    }

    /// The style without what animations and transitions do.
    pub fn base(&self, id: &NodeId) -> Option<&Rc<ComputedStyle>> {
        self.entry(*id).map(|entry| entry.base.as_ref().unwrap_or(&entry.style))
    }

    fn entry(&self, id: NodeId) -> Option<&Entry> {
        self.entries.get(id.index())?.as_ref().filter(|entry| entry.node == id)
    }

    fn insert(&mut self, entry: Entry) {
        let index = entry.node.index();
        if self.entries.len() <= index {
            self.entries.resize_with(index + 1, || None);
        }
        if (!self.reading.is_empty() || !self.marker_hosts.is_empty() || !self.namers.is_empty())
            && let Some(old) = &self.entries[index]
        {
            self.reading.remove(&old.node);
            self.marker_hosts.remove(&old.node);
            self.namers.remove(&old.node);
        }
        let declared = entry.style.motion.as_ref().and_then(|motion| motion.declared.as_ref());
        if declared.is_some_and(|declared| declared.has_names()) {
            self.namers.insert(entry.node);
        }
        if entry.style.scroll.marker_group.enabled() {
            self.marker_hosts.insert(entry.node);
        }
        if entry.style.flex.reading_flow != crate::ReadingFlow::Normal {
            self.reading.insert(entry.node);
        }
        self.entries[index] = Some(entry);
    }

    fn remove(&mut self, id: NodeId) -> Option<Entry> {
        let entry = self.entries.get_mut(id.index())?.take_if(|entry| entry.node == id)?;
        self.reading.remove(&id);
        self.marker_hosts.remove(&id);
        self.namers.remove(&id);
        Some(entry)
    }
}

impl Index<&NodeId> for StyleMap {
    type Output = Rc<ComputedStyle>;

    fn index(&self, id: &NodeId) -> &Self::Output {
        self.get(id).expect("no style for this element")
    }
}

/// What styles are worked out from.
#[derive(Clone, Copy)]
pub struct StyleInput<'a> {
    pub engine: &'a Rc<StyleEngine>,
    pub document: &'a Document,
    /// The document node.
    pub root: NodeId,
    /// The element of another document that shows this one.
    pub container: Option<NodeId>,
    pub viewport: Viewport,
    pub units: FontUnits<'a>,
    /// Changes when the units of fonts may.
    pub fonts: u64,
}

/// What came out different.
#[derive(Debug, Default)]
pub struct Changes {
    /// Whether to look at everything again.
    pub all: bool,
    /// Elements with another style, and what it was.
    pub styles: Vec<(NodeId, Option<Rc<ComputedStyle>>)>,
    /// Elements that may start or end animations or transitions.
    pub moving: Vec<Moving>,
    /// Elements that left the document, even if they are back.
    pub gone: Vec<NodeId>,
    /// Nodes with other text in them, without something that showed, or in
    /// another place.
    pub children: Vec<NodeId>,
    /// Elements that may show something else because of an attribute or state.
    pub elements: Vec<NodeId>,
}

impl Changes {
    /// Adds what another update changed after this one.
    pub fn extend(&mut self, later: Self) {
        self.all |= later.all;
        self.styles.extend(later.styles);
        self.children.extend(later.children);
        self.elements.extend(later.elements);
    }
}

/// An element whose style is another one, apart from effects.
#[derive(Debug)]
pub struct Moving {
    pub node: NodeId,
    pub before: Option<Rc<ComputedStyle>>,
    pub after: Rc<ComputedStyle>,
}

/// Whether an element only matters to the picture that it is in.
fn is_part_of_picture(element: &Element) -> bool {
    matches!(element.name.as_str(), "source" | "track")
}

/// The style that a child inherits from. All in a `<details>` but its summary
/// is in its `::details-content`, and options are in the `::picker()`.
fn passed_on<'a>(document: &Document, parent: &'a Rc<ComputedStyle>, child: NodeId) -> &'a Rc<ComputedStyle> {
    match parent.content_part() {
        Some(content) if !document.is_first_part(child) => content,
        _ => parent,
    }
}

/// What an element is in, or the host of the shadow tree that it is at the top
/// of.
fn outer_of(document: &Document, id: NodeId) -> Option<NodeId> {
    let parent = document.parent(id)?;
    document.host(parent).or(Some(parent))
}

/// What selectors ask about an element, by the same of what is around it.
fn facts_for(
    engine: &StyleEngine,
    document: &Document,
    id: NodeId,
    element: &Element,
    outer: Option<&Facts>,
) -> Facts {
    let around = outer.map(|outer| outer.around.join(outer.names.iter().collect())).unwrap_or_default();
    let tree = match document.parent(id) {
        Some(parent) if document.element(parent).is_none() => parent,
        Some(parent) => {
            let known = outer.filter(|outer| outer.node == parent);
            known.map_or_else(|| document.root_of(id), |outer| outer.tree)
        }
        None => id,
    };
    let inherited = || outer.is_some_and(|outer| outer.rtl);
    let rtl = document.own_direction(id, element).unwrap_or_else(inherited);
    let is_slot = element.is_html("slot") && document.has_shadow_trees();
    let slot_of = is_slot.then_some(id).and_then(|id| document.host(document.root_of(id)));
    Facts { node: id, tree, names: engine.names.of(element), around, rtl, slot_of }
}

/// The same for what is around an element, without any that are known.
fn facts_around(engine: &StyleEngine, document: &Document, id: NodeId) -> Option<Facts> {
    let mut around = Vec::new();
    let mut next = outer_of(document, id);
    while let Some(id) = next {
        around.extend(document.element(id).map(|element| (id, element)));
        next = outer_of(document, id);
    }
    around
        .into_iter()
        .rev()
        .fold(None, |outer, (id, element)| Some(facts_for(engine, document, id, element, outer.as_ref())))
}

/// The slots that show what is in an element.
fn slots_of(document: &Document, id: NodeId) -> Vec<NodeId> {
    let Some(shadow) = document.shadow_root(id) else { return Vec::new() };
    let is_slot = |id: &NodeId| document.element(*id).is_some_and(|element| element.is_html("slot"));
    document.descendants(shadow).filter(is_slot).collect()
}

impl ComputedStyle {
    /// Unlike `==`, this is never false for styles that are the same.
    pub fn is_equal(&self, other: &Self) -> bool {
        self == other || format!("{self:?}") == format!("{other:?}")
    }

    /// Whether it or a pseudo-element has animations or transitions.
    pub fn moves(&self) -> bool {
        let parts = self.parts.as_deref();
        let mut parts = PARTS.iter().filter_map(|part| parts?.get(*part));
        self.motion.is_some() || parts.any(|part| part.motion.is_some())
    }

    /// Whether content of the element shows its attributes.
    fn shows_attributes(&self) -> bool {
        let shows = |style: &ComputedStyle| {
            let content = style.generated.content.iter();
            let mut items =
                content.flat_map(|content| content.items.iter().chain(content.alternative.iter().flatten()));
            items.any(|item| matches!(item, ContentItem::Attribute(_)))
        };
        let parts = self.parts.iter().flat_map(|parts| {
            [&parts.before, &parts.after, &parts.marker, &parts.picker_icon, &parts.checkmark]
        });
        shows(self)
            || parts.flatten().any(|part| shows(part))
            || self.content_part().is_some_and(|content| content.shows_attributes())
    }
}

/// What to work out again for an element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Task {
    #[default]
    None,
    /// Its style, from the same rules.
    Style,
    /// Which rules match it, too.
    Rules,
}

/// The elements to look at, the outermost first.
#[derive(Default)]
struct Queue {
    /// By depth.
    levels: Vec<Vec<NodeId>>,
    /// By the index of a node.
    tasks: Vec<Task>,
}

impl Queue {
    fn add(&mut self, id: NodeId, depth: usize, task: Task) {
        if self.tasks.len() <= id.index() {
            self.tasks.resize(id.index() + 1, Task::None);
        }
        let known = &mut self.tasks[id.index()];
        if *known == Task::None {
            if self.levels.len() <= depth {
                self.levels.resize_with(depth + 1, Vec::new);
            }
            self.levels[depth].push(id);
        }
        *known = task.max(*known);
    }

    fn take(&mut self, id: NodeId) -> Task {
        self.tasks.get_mut(id.index()).map(std::mem::take).unwrap_or_default()
    }
}

/// Which elements of a place are affected.
#[derive(Clone, Debug, Default)]
struct Keys {
    all: bool,
    names: Vec<Name>,
}

impl Keys {
    const ALL: Self = Self { all: true, names: Vec::new() };

    fn add(&mut self, key: Option<Name>) {
        match key {
            Some(name) if !self.names.contains(&name) => self.names.push(name),
            Some(_) => {}
            None => self.all = true,
        }
    }

    fn is_empty(&self) -> bool {
        !self.all && self.names.is_empty()
    }

    fn include(&self, facts: &Facts) -> bool {
        self.all || self.names.iter().any(|name| facts.names.contains(name))
    }
}

/// States that elements get from their attributes and what users do to them.
const OWN_STATES: [State; 27] = [
    State::Checked,
    State::Default,
    State::Indeterminate,
    State::Enabled,
    State::Disabled,
    State::PlaceholderShown,
    State::ReadWrite,
    State::ReadOnly,
    State::Required,
    State::Optional,
    State::Valid,
    State::Invalid,
    State::UserValid,
    State::UserInvalid,
    State::InRange,
    State::OutOfRange,
    State::Defined,
    State::PopoverOpen,
    State::Modal,
    State::Fullscreen,
    State::Open,
    State::Playing,
    State::Paused,
    State::Seeking,
    State::Muted,
    State::Buffering,
    State::Stalled,
];

/// States that elements have while the user does something with them.
const USER_STATES: [State; 6] =
    [State::Hover, State::Active, State::FocusWithin, State::Focus, State::FocusVisible, State::Target];

#[derive(Default)]
pub struct Styles {
    engine: Option<Rc<StyleEngine>>,
    /// Which engine it was the last time, and which version of it.
    seen: Option<(u64, u64)>,
    /// Whether elements know our rules for lists that pages can style.
    has_base: bool,
    pub(super) map: StyleMap,
    /// By the index of the node.
    facts: Vec<Option<Facts>>,
    marks: Marks,
    /// Elements with a name that some `:has()` looks for.
    sought: Sought,
    /// Answers for the update under way.
    having: Having,
    shared: Shared,
    substitutions: Substitutions,
    /// Whether any style ever depended on the number of siblings.
    counts_siblings: bool,
    /// Whether the media queries of each rule match.
    active: Vec<bool>,
    /// The same with the rules for something new, if there are any.
    starting: Option<Vec<bool>>,
    viewport: Option<Viewport>,
    fonts: u64,
    /// The margins that the frame around the document asks for.
    margins: [Option<String>; 2],
    /// The elements in each of [`USER_STATES`].
    having_state: [Vec<NodeId>; USER_STATES.len()],
    /// Hosts of shadow trees that lost a slot.
    lost_slots: Vec<NodeId>,
    /// The outermost element.
    top: Option<NodeId>,
    queue: Queue,
    effects: FastMap<NodeId, Effects>,
    /// Elements with other effects than their styles have.
    affected: Vec<NodeId>,
    containers: Containers,
    nearness: Nearness,
    waiting: RefCell<Waiting>,
}

/// With more changes than this it is time for an update, which none of them
/// makes much longer.
const MAX_WAITING: usize = 4_000;

/// What the changes that no update took in yet may matter to.
#[derive(Default)]
struct Waiting {
    /// How many of them this is about.
    count: usize,
    /// Which places in the journal that and the fields are.
    renewed: usize,
    anywhere: bool,
    /// All that is in these.
    places: FastSet<NodeId>,
    /// The places in the list of fields where maybe only the value is another
    /// one. They can go on changing.
    fields: Vec<usize>,
}

/// All that has to happen to an element before anything is matched.
#[derive(Default)]
struct Events {
    features: Vec<(NodeId, Feature)>,
    /// Elements that need another look for reasons of their own.
    tasks: Vec<(NodeId, Task)>,
    /// Elements to look at with everything inside.
    whole: Vec<NodeId>,
    /// Where elements with these names came or went, for `:has()`.
    places: Vec<(NodeId, Rc<FastSet<Name>>)>,
    /// Hosts whose slots may have other content.
    hosts: Vec<NodeId>,
    /// Elements whose descendants do not know all names around them.
    widened: Vec<NodeId>,
    /// Those in which controls may have another state.
    controls: FastSet<NodeId>,
    validity_changed: bool,
    defaults_changed: bool,
    /// Nodes that were looked at with all around them, for what has the
    /// direction of its text.
    turned: FastSet<NodeId>,
    /// Hosts with other text.
    slotted: FastSet<NodeId>,
    selects: Selects,
    /// Those with other children, if that may matter to the styles of these.
    counted: FastSet<NodeId>,
    /// Elements that were found along with all siblings after them.
    later: FastSet<NodeId>,
    /// The same for those before.
    earlier: FastSet<NodeId>,
}

impl Events {
    /// Finds an element and its siblings in one direction, but only up to where
    /// that happened before: many of them may come or go at once.
    fn find_all(
        seen: &mut FastSet<NodeId>,
        first: Option<NodeId>,
        next: impl Fn(NodeId) -> Option<NodeId>,
        found: &mut Vec<NodeId>,
    ) {
        for id in std::iter::successors(first, |id| next(*id)) {
            work::extra();
            if !seen.insert(id) {
                break;
            }
            found.push(id);
        }
    }
}

/// Where a `:has()` was asked again already, by its number.
#[derive(Default)]
struct Looked {
    /// For these elements and all around them.
    above: FastSet<(usize, NodeId)>,
    /// For all children of these.
    inside: FastSet<(usize, NodeId)>,
}

impl Styles {
    /// The size that units like `vw` are parts of.
    pub fn window(&self) -> [f32; 2] {
        self.viewport.map_or([0.0; 2], |viewport| [viewport.width, viewport.height])
    }

    pub fn map(&self) -> &StyleMap {
        &self.map
    }

    /// Selector matching caches the originating element's rules. Only the
    /// pseudo-element cascade needs another pass when selection changes.
    pub fn select_markers(
        &mut self,
        selected: Vec<NodeId>,
        columns: Vec<(NodeId, (usize, Option<usize>))>,
    ) -> bool {
        let columns: FastMap<_, _> = columns.into_iter().collect();
        let changed = columns != self.map.marker_columns;
        if changed {
            for id in columns.keys().chain(self.map.marker_columns.keys()) {
                if columns.get(id) != self.map.marker_columns.get(id) {
                    self.affected.push(*id);
                }
            }
            self.map.marker_columns = columns;
        }
        let current: FastSet<_> = selected.into_iter().collect();
        if current == self.map.current_markers {
            return changed;
        }
        self.affected.extend(self.map.current_markers.symmetric_difference(&current).copied());
        self.map.current_markers = current;
        true
    }

    /// Takes in what changed since the last time.
    pub fn update(&mut self, input: &StyleInput) -> Changes {
        let StyleInput { engine, document, root, container, viewport, fonts, .. } = *input;
        let changes = document.take_changes(root);
        self.waiting = RefCell::default();
        self.having = Having::default();
        let margins = ["marginheight", "marginwidth"]
            .map(|name| Some(document.element(container?)?.attr(name)?.to_owned()));
        let now = (engine.id, engine.version);
        let seen = self.seen.replace(now);
        self.engine = Some(engine.clone());
        // Whether it has other style sheets than the last time.
        let has_news = seen == Some((now.0, now.1.wrapping_sub(1)));
        let is_new = seen != Some(now) && !has_news;
        self.has_base &= !is_new;
        let is_moved = self.viewport != Some(viewport) || self.margins != margins;
        let has_properties = has_news && engine.news.has_properties;
        let is_other = self.fonts != fonts
            || has_properties
            || has_news && (engine.news.is_reordered || engine.news.has_tries || engine.news.has_functions);
        if is_new || is_moved || is_other {
            (self.shared, self.substitutions) = Default::default();
        }
        self.shared.trim();
        self.substitutions.trim();
        (self.viewport, self.fonts, self.margins) = (Some(viewport), fonts, margins);
        // The window only matters to which rules match by way of media queries and
        // containers, which rarely say anything else after a step of a drag.
        let mut may_match = has_properties;
        if is_new || is_moved || has_news {
            let active = engine.active(viewport);
            // With other style sheets, the same places can be those of other rules.
            may_match |= is_moved && (has_news || active != self.active || self.containers.is_used());
            (self.active, self.starting) = (active, engine.starting(viewport));
        }
        let mut result = Changes::default();
        match changes {
            Some(changes) if !is_new => {
                let features = self.update_interaction(document);
                let mut events = self.take_in(engine, document, changes, &mut result);
                events.features.extend(features);
                if has_news {
                    if engine.news.has_names {
                        self.learn_latest(engine, document, root);
                    }
                    let trees = &engine.news.trees;
                    events.whole.extend(trees.iter().filter_map(|tree| document.host(*tree)));
                }
                if is_moved || is_other {
                    self.ask_all(document, root, if may_match { Task::Rules } else { Task::Style });
                }
                self.run(input, events, has_news, &mut result);
                if has_news && engine.news.has_keyframes {
                    self.move_all(&mut result);
                }
            }
            _ => {
                self.learn_all(engine, document, root);
                self.update_interaction(document);
                let mut old = std::mem::take(&mut self.map);
                self.map.current_markers = std::mem::take(&mut old.current_markers);
                self.map.marker_columns = std::mem::take(&mut old.marker_columns);
                self.ask_all(document, root, Task::Rules);
                self.restyle(input, &mut old, &mut result);
                result.all = true;
            }
        }
        self.having = Having::default();
        result
    }

    /// Whether an element certainly has the style that an update would give it,
    /// though the document changed since the last one. Scripts often ask about
    /// one element while they fill another.
    pub fn keeps(&self, document: &Document, root: NodeId, node: NodeId) -> bool {
        // With any of these a change can matter somewhere else.
        if self.engine.as_ref().is_none_or(|engine| engine.has_having())
            || self.containers.is_used()
            || self.containers.has_counts()
            || document.has_shadow_trees()
            || document.has_scattered_schemes(root)
            || !self.affected.is_empty()
            || !self.marks.validity_groups.borrow().is_empty()
            || !self.marks.submitters.borrow().is_empty()
        {
            return false;
        }
        let look = |changes: &[Change], renewed| {
            let waiting = &mut *self.waiting.borrow_mut();
            if waiting.renewed != renewed {
                (waiting.count, waiting.renewed) = (0, renewed);
                waiting.fields.clear();
            }
            if waiting.anywhere || changes.len() > MAX_WAITING || changes.len() < waiting.count {
                return false;
            }
            for (index, change) in changes.iter().enumerate().skip(waiting.count) {
                match change {
                    Change::Added { parent, .. }
                    | Change::Removed { parent, .. }
                    | Change::Text { parent } => {
                        self.wait_in(document, *parent, waiting);
                    }
                    Change::Moved(id) | Change::TopLayer(id) => {
                        if let Some(parent) = document.parent(*id) {
                            self.wait_in(document, parent, waiting);
                        }
                    }
                    Change::Data(..) => waiting.fields.push(index),
                    Change::Whole(_) | Change::Slots { .. } => waiting.anywhere = true,
                    Change::Gone(_) | Change::Undone => {}
                }
            }
            waiting.count = changes.len();
            let mut fields = std::mem::take(&mut waiting.fields);
            fields.retain(|index| {
                let Change::Data(id, old) = &changes[*index] else { return false };
                let (NodeData::Element(old), Some(new)) = (&**old, document.element(*id)) else {
                    return false;
                };
                let is_same = self.is_same_but_value(old, new);
                if !is_same && let Some(parent) = document.parent(*id) {
                    self.wait_in(document, parent, waiting);
                }
                is_same
            });
            waiting.fields = fields;
            let mut top = node;
            for around in document.ancestors(node) {
                if waiting.places.contains(&around) {
                    return false;
                }
                top = around;
            }
            top == root && !waiting.anywhere
        };
        document.with_changes(root, look).unwrap_or(false)
    }

    /// Whether an update would leave these elements with the styles that they
    /// have, which takes working them out again and nothing else. They go from
    /// the outermost element inwards, each in the one before. This changes
    /// nothing that the next update goes by.
    pub fn confirms(&self, document: &Document, chain: &[NodeId], around: Around, units: FontUnits) -> bool {
        let Around { root, container } = around;
        let (Some(engine), Some(viewport)) = (&self.engine, self.viewport) else { return false };
        // These take more than an element and those around it.
        if engine.has_having()
            || engine.uses_base()
            || self.containers.is_used()
            || self.containers.has_counts()
            || self.map.has_marker_groups()
            || self.has_autos()
            || self.has_rememberers()
            || !self.affected.is_empty()
        {
            return false;
        }
        let (shared, containers) = (Shared::default(), self.containers.copy());
        let tree = Tree::new(document);
        let context = Context {
            document: &tree,
            container: container.and_then(|container| document.element(container)),
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &shared,
            effects: &self.effects,
            containers: &containers,
            instead: None,
            samples: None,
        };
        let initial = engine.outermost(viewport);
        let mut parent = &initial;
        let mut top: Option<&ComputedStyle> = None;
        let mut facts: Option<Facts> = None;
        let mut before = root;
        for id in chain {
            let (Some(element), Some(entry)) = (document.element(*id), self.map.entry(*id)) else {
                return false;
            };
            if document.flat_parent(*id) != Some(before) {
                return false;
            }
            // An element that left and came back starts to move again.
            let may_start = |motion: &MotionStyle| !motion.names.is_empty() || self.starting.is_some();
            if self.effects.contains_key(id)
                || entry.style.moves() && entry.style.motion.as_deref().is_none_or(may_start)
            {
                return false;
            }
            // What is around a slotted element is not what it is shown in.
            let outer = facts.take().filter(|outer| document.parent(*id) == Some(outer.node));
            let outer = outer.or_else(|| facts_around(engine, document, *id));
            let own = facts_for(engine, document, *id, element, outer.as_ref());
            let matches = engine.find((&context, &self.map), *id, element, &own).into();
            let parent_style = if before == root { parent } else { passed_on(document, parent, *id) };
            let (style, _) = engine.compute((&context, &self.map), *id, &matches, parent_style, top);
            if style != entry.style || *matches != *entry.matches || containers.is_used() {
                return false;
            }
            (parent, before, facts) = (&entry.style, *id, Some(own));
            top = top.or(Some(&*entry.style));
        }
        !engine.uses_base()
    }

    /// Something in an element is another one. That matters at most to all that
    /// is next to it and in that, but some elements pass more on.
    fn wait_in(&self, document: &Document, parent: NodeId, waiting: &mut Waiting) {
        if !waiting.places.insert(parent) {
            return;
        }
        let mut place = Some(parent);
        if self.marks.of(parent) & (mark::EMPTY | mark::AROUND) != 0 {
            place = document.parent(parent);
        }
        for id in std::iter::once(parent).chain(document.ancestors(parent)) {
            // The direction of text goes any way up, and what is in the head is
            // about the whole page.
            waiting.anywhere |= document.follows_text(id);
            match document.element(id).filter(|element| element.namespace == Namespace::Html) {
                Some(element) if matches!(&*element.name, "head" | "html") => {
                    waiting.anywhere |= id == parent;
                }
                Some(element) if matches!(&*element.name, "select" | "fieldset" | "textarea") => {
                    place = document.parent(id);
                }
                _ => {}
            }
        }
        waiting.places.extend(place);
    }

    /// Whether nothing about an element is different that a style can depend on:
    /// at most the text in a field.
    fn is_same_but_value(&self, old: &Element, new: &Element) -> bool {
        const STATES: [State; 7] = [
            State::PlaceholderShown,
            State::InRange,
            State::OutOfRange,
            State::Valid,
            State::Invalid,
            State::UserValid,
            State::UserInvalid,
        ];
        let is_same =
            (&old.name, &old.namespace, &old.attributes) == (&new.name, &new.namespace, &new.attributes);
        if !is_same
            || new.attr("dir").is_some()
            || STATES.iter().any(|state| self.uses(Feature::State(*state)))
        {
            return false;
        }
        let without_value = |element: &Element| {
            let mut extra = element.extra.as_deref().cloned().unwrap_or_default();
            (extra.value, extra.value_from_type) = (None, false);
            (extra.selection, extra.selection_direction) = Default::default();
            extra
        };
        without_value(old) == without_value(new)
    }

    /// Lets go of the style engine, so that it can change before the next
    /// update.
    pub fn release(&mut self) {
        self.engine = None;
    }

    /// Goes back to the styles of before if all are equal to those, so that
    /// boxes made of them are up to date. Returns whether that is so.
    pub fn go_back(&mut self, old: StyleMap) -> bool {
        let is_same = |new: &Option<Entry>, old: &Option<Entry>| match (new, old) {
            (Some(new), Some(old)) => new.node == old.node && new.style == old.style && new.base == old.base,
            (None, None) => true,
            _ => false,
        };
        let count = self.map.entries.len().max(old.entries.len());
        let entry = |map: &StyleMap, index: usize| map.entries.get(index).cloned().flatten();
        if !(0..count).all(|index| is_same(&entry(&self.map, index), &entry(&old, index))) {
            return false;
        }
        for (new, old) in self.map.entries.iter_mut().zip(old.entries) {
            if let (Some(new), Some(old)) = (new, old) {
                (new.style, new.base) = (old.style, old.base);
            }
        }
        true
    }

    /// Animations may have other keyframes now.
    fn move_all(&self, result: &mut Changes) {
        let known: FastSet<NodeId> = result.moving.iter().map(|moving| moving.node).collect();
        for entry in self.map.entries.iter().flatten().filter(|entry| !known.contains(&entry.node)) {
            let style = entry.base.as_ref().unwrap_or(&entry.style);
            if style.moves() {
                let (before, after) = (Some(style.clone()), style.clone());
                result.moving.push(Moving { node: entry.node, before, after });
            }
        }
    }

    /// Compares all styles to those worked out from nothing. For finding bugs.
    pub fn check(&self, input: &StyleInput) -> Result<(), String> {
        let StyleInput { document, root, .. } = *input;
        let engine = Rc::new(input.engine.anew());
        let own = input.engine;
        let input = &StyleInput { engine: &engine, ..*input };
        let mut fresh = Self { engine: Some(input.engine.clone()), ..Self::default() };
        fresh.effects.clone_from(&self.effects);
        fresh.map.current_markers.clone_from(&self.map.current_markers);
        fresh.map.marker_columns.clone_from(&self.map.marker_columns);
        fresh.containers = self.containers.copy();
        fresh.nearness = self.nearness.clone();
        (fresh.viewport, fresh.fonts, fresh.margins) = (self.viewport, self.fonts, self.margins.clone());
        fresh.active = input.engine.active(input.viewport);
        fresh.learn(input.engine, document, root);
        fresh.ask_all(document, root, Task::Rules);
        fresh.restyle(input, &mut StyleMap::default(), &mut Changes::default());
        let count = self.map.entries.len().max(fresh.map.entries.len());
        for index in 0..count {
            let of = |map: &StyleMap| map.entries.get(index).cloned().flatten();
            let (mine, right) = (of(&self.map), of(&fresh.map));
            let node = mine.as_ref().or(right.as_ref()).map(|entry| entry.node);
            let is_same = match (&mine, &right) {
                (Some(mine), Some(right)) => mine.node == right.node && mine.style.is_equal(&right.style),
                (None, None) => true,
                _ => false,
            };
            if !is_same {
                let element = node.and_then(|node| document.element(node));
                let lines = |entry: &Option<Entry>| Some(format!("{:#?}", entry.as_ref()?.style));
                let differences = lines(&mine).zip(lines(&right)).map(|(own, right)| {
                    let mut property = "";
                    let mut out = String::new();
                    for (own, right) in own.lines().zip(right.lines()) {
                        if own.starts_with("    ") && !own.starts_with("     ") {
                            property = own;
                        }
                        if own != right && out.len() < 1000 {
                            out += &format!("\n{property} {own} is not {right}");
                        }
                    }
                    out
                });
                let [mine, right] = [&mine, &right].map(|entry| entry.as_ref().map(|entry| &*entry.matches));
                let what = match (mine, right) {
                    (Some(mine), Some(right)) => own.difference(mine, input.engine, right),
                    (mine, _) => format!("has a style: {}", mine.is_some()),
                };
                return Err(format!("{node:?} {element:?}: {what} {}", differences.unwrap_or_default()));
            }
        }
        Ok(())
    }

    /// The styles of an element that is not in the page, and of those in it.
    pub fn detached(&self, document: &Document, top: NodeId, units: FontUnits) -> StyleMap {
        let Some(engine) = &self.engine else { return StyleMap::default() };
        let mut own = Self { engine: Some(engine.clone()), ..Self::default() };
        (own.viewport, own.active) = (self.viewport, self.active.clone());
        own.learn(engine, document, document.root_of(top));
        let styles = own.instance(document, top, &Rc::default(), units);
        // Nobody waits for changes to these.
        own.facts.iter().flatten().for_each(|facts| document.set_styled(facts.node, false));
        styles
    }

    /// The styles of an element and those in it as if it was at the top of a
    /// tree of its own, inside of an element with another style:
    /// <https://svgwg.org/svg2-draft/struct.html#UseStyleInheritance>
    pub fn instance(
        &self,
        document: &Document,
        node: NodeId,
        parent: &Rc<ComputedStyle>,
        units: FontUnits,
    ) -> StyleMap {
        let mut styles = StyleMap::default();
        let (Some(engine), Some(viewport)) = (&self.engine, self.viewport) else { return styles };
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let context = Context {
            document: &Tree::with(document, known).alone(node),
            container: None,
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects: &self.effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let top = self.top.and_then(|top| self.map.get(&top));
        let mut open = vec![(node, parent.clone())];
        while let Some((id, parent)) = open.pop() {
            let (Some(element), Some(facts)) = (document.element(id), self.facts_of(id)) else { continue };
            let matches = engine.find((&context, &self.map), id, element, facts).into();
            let (style, base) =
                engine.compute((&context, &self.map), id, &matches, &parent, top.map(|top| &**top));
            open.extend(document.flat_children(id).map(|child| (child, style.clone())));
            styles.insert(Entry { node: id, style, base, matches });
        }
        styles
    }

    /// The style of an element without what animates it, or with a value for
    /// an attribute that is a property. `None` if that has no such value.
    pub fn unanimated(
        &self,
        document: &Document,
        node: NodeId,
        value: Option<(&str, &str)>,
        units: FontUnits,
    ) -> Option<Rc<ComputedStyle>> {
        let mut instead = Vec::new();
        if let Some((name, value)) = value {
            super::presentation::property(name, value, false, &mut instead);
            if instead.is_empty() {
                return None;
            }
        }
        self.computed_instead(document, node, Some(&instead), &self.effects, None, units)
    }

    /// The style of an element if only these effects were on it.
    pub fn with_effects(
        &self,
        document: &Document,
        node: NodeId,
        own: Vec<Effect>,
        units: FontUnits,
    ) -> Option<Rc<ComputedStyle>> {
        let effects = Effects { own, parts: Vec::new() };
        self.computed_instead(document, node, None, &[(node, effects)].into_iter().collect(), None, units)
    }

    /// How an element or pseudo-element looks with each of these effects, if
    /// they are only about its transform, opacity and filters.
    pub fn samples(
        &self,
        document: &Document,
        (node, part): (NodeId, Option<PseudoElement>),
        effects: &[Vec<Effect>],
        units: FontUnits,
    ) -> Vec<ComputedStyle> {
        let samples = Samples { part, effects, styles: RefCell::default() };
        self.computed_instead(document, node, None, &FastMap::default(), Some(&samples), units);
        samples.styles.into_inner()
    }

    /// What an element that is new changes from, if there are rules for that:
    /// <https://drafts.csswg.org/css-transitions-2/#starting-style>
    pub fn starting(&self, input: &StyleInput, node: NodeId) -> Option<Rc<ComputedStyle>> {
        let (active, entry) = (self.starting.as_deref()?, self.map.entry(node)?);
        let StyleInput { engine, document, root, container, viewport, units, .. } = *input;
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let (shared, effects) = (Shared::default(), FastMap::default());
        let context = Context {
            document: &Tree::with(document, known),
            container: container.and_then(|container| document.element(container)),
            viewport,
            active,
            substitutions: &self.substitutions,
            units,
            shared: &shared,
            effects: &effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let matches = engine.find((&context, &self.map), node, document.element(node)?, self.facts_of(node)?);
        if matches == *entry.matches {
            return None;
        }
        let initial = engine.outermost(viewport);
        let parent = document.flat_parent(node).filter(|parent| *parent != root);
        let parent = parent.map_or(Some(&initial), |parent| self.map.get(&parent))?;
        let parent = passed_on(document, parent, node);
        let top = self.top.filter(|top| *top != node).and_then(|top| self.map.get(&top));
        Some(engine.compute((&context, &self.map), node, &matches.into(), parent, top.map(|top| &**top)).0)
    }

    fn computed_instead(
        &self,
        document: &Document,
        node: NodeId,
        instead: Option<&[Declaration]>,
        effects: &FastMap<NodeId, Effects>,
        samples: Option<&Samples>,
        units: FontUnits,
    ) -> Option<Rc<ComputedStyle>> {
        let (engine, viewport) = (self.engine.as_ref()?, self.viewport?);
        let entry = self.map.entry(node)?;
        let initial = engine.outermost(viewport);
        let parent = document.flat_parent(node).and_then(|parent| self.map.get(&parent)).unwrap_or(&initial);
        let parent = passed_on(document, parent, node);
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let context = Context {
            document: &Tree::with(document, known),
            container: None,
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects,
            containers: &self.containers,
            instead,
            samples,
        };
        let top = self.top.filter(|top| *top != node).and_then(|top| self.map.get(&top));
        Some(engine.compute((&context, &self.map), node, &entry.matches, parent, top.map(|top| &**top)).0)
    }

    /// Whether a rule of the page that matches an element sets a property.
    pub fn is_set_by_page(&self, node: NodeId, property: Longhand) -> bool {
        let (Some(engine), Some(entry)) = (&self.engine, self.map.entry(node)) else { return false };
        engine.page_sets(&entry.matches, property)
    }

    /// How selected text in an element looks if the page says so: the color
    /// behind it and its own. What an element does not say is as around it.
    pub fn selection(&self, document: &Document, node: NodeId, units: FontUnits) -> Option<[Color; 2]> {
        let paint = self.highlight_paint(document, node, None, units)?;
        let own = self.map.get(&node)?.color;
        Some([paint.background.unwrap_or(Color::TRANSPARENT), paint.ink.unwrap_or(own)])
    }

    /// An unspecified ink leaves the color of the text below this layer alone.
    pub fn highlight(
        &self,
        document: &Document,
        node: NodeId,
        name: &str,
        units: FontUnits,
    ) -> Option<[Option<Color>; 2]> {
        self.highlight_paint(document, node, Some(name), units).map(|paint| [paint.background, paint.ink])
    }

    /// All that a named highlight, or `::selection` without a name, says.
    /// Keep decoration-only highlights even when both colors are absent.
    pub fn highlight_paint(
        &self,
        document: &Document,
        node: NodeId,
        name: Option<&str>,
        units: FontUnits,
    ) -> Option<HighlightPaint> {
        self.highlight_colors(document, node, HighlightLayer::of(name), units, false)
    }

    /// The same for `::target-text`.
    pub fn target_text_paint(
        &self,
        document: &Document,
        node: NodeId,
        units: FontUnits,
    ) -> Option<HighlightPaint> {
        self.highlight_colors(document, node, HighlightLayer::TargetText, units, false)
    }

    /// SVG text can specify fill independently of color. Leave an absent
    /// foreground unset so the painter can retain the original brush.
    pub fn svg_highlight(
        &self,
        document: &Document,
        node: NodeId,
        name: Option<&str>,
        units: FontUnits,
    ) -> Option<[Option<Color>; 2]> {
        self.highlight_colors(document, node, HighlightLayer::of(name), units, true)
            .map(|paint| [paint.background, paint.ink])
    }

    /// What the page says about the scroll bars of an element in the way from
    /// before there was `scrollbar-width`.
    pub fn bar_look(&self, document: &Document, node: NodeId, units: FontUnits) -> Option<BarLook> {
        let (engine, viewport) = (self.engine.as_ref()?, self.viewport?);
        let top = self.top.and_then(|top| self.map.get(&top));
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let context = Context {
            document: &Tree::with(document, known),
            container: None,
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects: &self.effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let entry = self.map.entry(node)?;
        let lookup = Lookup { context: &context, styles: &self.map, node, own: Some(&entry.style) };
        Some(engine.bar_look(&entry.matches, lookup, &entry.style, top.map(|top| &**top)))
    }

    fn highlight_colors(
        &self,
        document: &Document,
        node: NodeId,
        layer: HighlightLayer,
        units: FontUnits,
        svg: bool,
    ) -> Option<HighlightPaint> {
        let (engine, viewport) = (self.engine.as_ref()?, self.viewport?);
        let top = self.top.and_then(|top| self.map.get(&top));
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let context = Context {
            document: &Tree::with(document, known),
            container: None,
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects: &self.effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let (mut found, mut follows) = ([None; 2], [false; 2]);
        let mut decoration = HighlightDecoration::default();
        let mut seen = Vec::new();
        for node in document.flat_ancestors(node) {
            let Some(entry) = self.map.entry(node) else { continue };
            let lookup = Lookup { context: &context, styles: &self.map, node, own: Some(&entry.style) };
            let top = top.map(|top| &**top);
            let (own, own_follows, line) =
                engine.highlight(&entry.matches, lookup, &entry.style, top, (layer, svg), &mut seen);
            follows = [0, 1].map(|i| if found[i].is_none() { own_follows[i] } else { follows[i] });
            found = [found[0].or(own[0]), found[1].or(own[1])];
            decoration.lines = decoration.lines.or(line.lines);
            decoration.style = decoration.style.or(line.style);
            decoration.color = decoration.color.or(line.color);
            decoration.thickness = decoration.thickness.or(line.thickness);
            decoration.offset = decoration.offset.or(line.offset);
            decoration.shadows = decoration.shadows.or(line.shadows);
            let complete = decoration.lines.is_some()
                && decoration.style.is_some()
                && decoration.color.is_some()
                && decoration.thickness.is_some()
                && decoration.offset.is_some()
                && decoration.shadows.is_some();
            if found.iter().all(Option::is_some) && (svg || complete) {
                break;
            }
        }
        let (shadows, underline_offset) = (decoration.shadows.flatten(), decoration.offset);
        let decoration = decoration.lines.map(|lines| crate::decoration::TextDecoration {
            lines,
            style: decoration.style.unwrap_or_default(),
            color: decoration.color.flatten(),
            thickness: decoration.thickness.unwrap_or_default(),
            inset: Default::default(),
        });
        let ([background, ink], [background_follows, follows]) = (found, follows);
        let says = background.is_some()
            || ink.is_some()
            || decoration.is_some()
            || underline_offset.is_some()
            || shadows.is_some();
        says.then_some(HighlightPaint {
            background,
            background_follows,
            ink,
            follows,
            decoration,
            underline_offset,
            shadows,
        })
    }

    /// The style of an element, or of a part of it, with some more
    /// declarations but without what animates it.
    pub fn with_declarations(
        &self,
        document: &Document,
        (node, part): (NodeId, Option<PseudoElement>),
        more: &[Declaration],
        units: FontUnits,
    ) -> Option<Rc<ComputedStyle>> {
        let style = self.computed_instead(document, node, Some(more), &self.effects, None, units)?;
        match part {
            // Where text is in it, it is as large as in the element.
            Some(part) if more.is_empty() => style.parts.as_ref()?.get(part).cloned(),
            _ => Some(style),
        }
    }

    /// The tree above the document, in parent-before-child order. It exists
    /// only between capture and the end of the last animation.
    pub fn view_group(
        &self,
        document: &Document,
        target: &super::ViewGroup,
        units: FontUnits,
        animated: bool,
    ) -> Option<Vec<(PseudoElement, Rc<ComputedStyle>)>> {
        use super::effects::Overlay;
        use PseudoElement::*;
        let (engine, viewport, root) = (self.engine.as_ref()?, self.viewport?, self.top?);
        let style = self.map.get(&root)?;
        let mut group = Vec::new();
        let mut parent = style.clone();
        for (part, kind) in [
            (ViewTransition, "view-transition"),
            (ViewGroup(target.index), "view-transition-group"),
            (ViewPair(target.index), "view-transition-image-pair"),
            (ViewOld(target.index), "view-transition-old"),
            (ViewNew(target.index), "view-transition-new"),
        ] {
            if matches!(part, ViewOld(_)) && !target.old || matches!(part, ViewNew(_)) && !target.new {
                continue;
            }
            let rules = engine.view_rules(document, root, (&self.active, viewport), kind, target);
            let declarations: Vec<_> = rules.iter().collect();
            let compute = |list: &[&Declaration], overlay: Option<&Overlay>| {
                ComputedStyle::compute(
                    list.into(),
                    &parent,
                    Some(style),
                    viewport,
                    &self.substitutions,
                    units,
                    overlay,
                )
            };
            let mut own = compute(&declarations, None);
            if animated && let Some(effects) = self.effects.get(&root) {
                let effects = effects.of(part);
                if !effects.is_empty() {
                    let overlay = Overlay::new(effects, &own, &declarations, &|more| {
                        let all: Vec<_> = declarations.iter().copied().chain(more).collect();
                        compute(&all, None)
                    });
                    own = compute(&declarations, Some(&overlay));
                }
            }
            let own = Rc::new(own);
            if !matches!(part, ViewOld(_) | ViewNew(_)) {
                parent = own.clone();
            }
            group.push((part, own));
        }
        Some(group)
    }

    /// Sets what animates an element. The next update takes that in.
    pub fn set_effects(&mut self, node: NodeId, effects: Effects) {
        let is_same = match self.effects.get(&node) {
            Some(known) => *known == effects,
            None => effects.is_empty(),
        };
        if is_same {
            return;
        }
        if effects.is_empty() {
            self.effects.remove(&node);
        } else {
            self.effects.insert(node, effects);
        }
        self.affected.push(node);
    }

    /// A number that changes when styles depend on the size of other elements
    /// than before. It is 0 if they never did on any.
    pub fn container_asks(&self) -> u64 {
        self.containers.asks()
    }

    /// The elements whose size matters to styles.
    pub fn containers(&self) -> Vec<NodeId> {
        self.containers.asked()
    }

    /// Takes in the size of content boxes for a layout without position tries.
    pub fn resize_containers(&mut self, sizes: Vec<(NodeId, [f32; 2])>) -> bool {
        self.update_containers(sizes, Vec::new())
    }

    /// Commit size and fallback results from the same layout pass.
    pub fn update_containers(
        &mut self,
        sizes: Vec<(NodeId, [f32; 2])>,
        choices: Vec<(NodeId, usize)>,
    ) -> bool {
        let fallbacks = choices
            .into_iter()
            .filter_map(|(node, index)| {
                let anchor = self.map.get(&node)?.anchor.as_ref()?;
                Some((node, anchor.tries.as_ref()?.get(index)?.clone()))
            })
            .collect();
        self.containers.resize(sizes.into_iter().collect(), fallbacks)
    }

    /// Those of a document that is a picture. It has no window that something
    /// could be far away from.
    pub fn of_picture() -> Self {
        let mut new = Self::default();
        new.nearness.shows_all = true;
        new
    }

    /// The elements with `content-visibility: auto`.
    pub fn autos(&self) -> Vec<NodeId> {
        self.nearness.autos()
    }

    pub fn has_autos(&self) -> bool {
        self.nearness.has_autos()
    }

    pub fn is_auto(&self, id: NodeId) -> bool {
        self.nearness.is_auto(id)
    }

    /// Whether one of these was near when somebody looked.
    pub fn nearness_of(&self, id: NodeId) -> Option<bool> {
        self.nearness.is_near(id)
    }

    /// Another one after any of these, their styles or what is known of them
    /// changed.
    pub fn autos_version(&self) -> u64 {
        self.nearness.version()
    }

    /// Takes in which of these are near. Returns whether any style has to
    /// change.
    pub fn set_near(&mut self, found: Vec<(NodeId, bool)>) -> bool {
        let changed = self.nearness.set(found);
        let has_changed = !changed.is_empty();
        self.affected.extend(changed);
        has_changed
    }

    /// The elements that were found near or far since the last time, with
    /// whether they are far.
    pub fn take_near_changes(&mut self) -> Vec<(NodeId, bool)> {
        self.nearness.take_news()
    }

    pub fn has_near_changes(&self) -> bool {
        self.nearness.has_news()
    }

    /// The elements that remember how large their content was, or did.
    pub fn has_rememberers(&self) -> bool {
        self.nearness.has_rememberers()
    }

    pub fn rememberers(&self) -> Vec<NodeId> {
        self.nearness.rememberers()
    }

    /// Has them remember these sizes the next time that their content does not
    /// count.
    pub fn remember(&mut self, sizes: Vec<(NodeId, [f32; 2])>) {
        self.nearness.remember(sizes);
    }

    /// Whether effects wait for an update.
    pub fn is_affected(&self) -> bool {
        !self.affected.is_empty()
    }

    // What is known about elements.

    fn facts_of(&self, id: NodeId) -> Option<&Facts> {
        self.facts.get(id.index())?.as_ref().filter(|facts| facts.node == id)
    }

    fn learn_all(&mut self, engine: &StyleEngine, document: &Document, root: NodeId) {
        for facts in self.facts.drain(..).flatten() {
            document.set_styled(facts.node, false);
        }
        self.marks = Marks::default();
        self.sought.clear();
        self.learn(engine, document, root);
    }

    /// Looks at a node and all below it, in shadow trees too.
    fn learn(&mut self, engine: &StyleEngine, document: &Document, top: NodeId) {
        let mut open = vec![top];
        while let Some(id) = open.pop() {
            document.set_styled(id, true);
            if let Some(element) = document.element(id) {
                self.learn_one(engine, document, id, element);
                open.extend(document.shadow_root(id));
            }
            open.extend(document.children(id).filter(|child| document.element(*child).is_some()));
        }
    }

    /// Looks for the names that came with the last style sheets.
    fn learn_latest(&mut self, engine: &StyleEngine, document: &Document, root: NodeId) {
        let sought = &engine.dependencies.latest_sought;
        // With the new names around each.
        let mut open = vec![(root, Filter::default())];
        while let Some((id, mut around)) = open.pop() {
            if let Some(element) = document.element(id)
                && let Some(facts) = self.facts.get_mut(id.index()).and_then(Option::as_mut)
            {
                if !around.is_empty() {
                    facts.around = facts.around.join(around);
                }
                let names = engine.names.latest_of(element);
                if !names.is_empty() {
                    around = around.join(names.iter().collect());
                    facts.names = facts.names.iter().copied().chain(names).collect();
                }
                for name in facts.names.iter().filter(|name| sought.contains(name)) {
                    self.sought.entry((*name, facts.tree)).or_default().insert(id);
                }
                open.extend(document.shadow_root(id).map(|root| (root, around)));
            }
            let children = document.children(id).filter(|child| document.element(*child).is_some());
            open.extend(children.map(|child| (child, around)));
        }
    }

    fn learn_one(&mut self, engine: &StyleEngine, document: &Document, id: NodeId, element: &Element) {
        self.forget_facts(id);
        let outer = outer_of(document, id).and_then(|outer| self.facts_of(outer));
        let facts = facts_for(engine, document, id, element, outer);
        for name in facts.names.iter().filter(|name| engine.dependencies.sought.contains(name)) {
            self.sought.entry((*name, facts.tree)).or_default().insert(id);
        }
        if self.facts.len() <= id.index() {
            self.facts.resize_with(id.index() + 1, || None);
        }
        self.facts[id.index()] = Some(facts);
    }

    fn forget_facts(&mut self, id: NodeId) -> Option<Facts> {
        let facts = self.facts.get_mut(id.index())?.take_if(|facts| facts.node == id)?;
        if self.sought.is_empty() {
            return Some(facts);
        }
        for name in &facts.names {
            if let Some(nodes) = self.sought.get_mut(&(*name, facts.tree)) {
                nodes.remove(&id);
            }
        }
        Some(facts)
    }

    fn forget(&mut self, id: NodeId, names: Option<&mut FastSet<Name>>) {
        if let Some(facts) = self.forget_facts(id) {
            if let Some(names) = names {
                names.extend(facts.names);
            }
            self.lost_slots.extend(facts.slot_of);
        }
        self.marks.clear(id);
        self.containers.forget(id);
        self.nearness.forget(id);
        self.map.remove(id);
    }

    /// Lets go of what is no longer in the document. Returns the names there.
    fn forget_tree(&mut self, document: &Document, top: NodeId, mut names: Option<&mut FastSet<Name>>) {
        for id in document.shadow_including_descendants(top) {
            document.set_styled(id, false);
            self.forget(id, names.as_deref_mut());
        }
    }

    // What changes mean.

    /// Whether rules have `:target`.
    pub fn uses_target(&self) -> bool {
        self.uses(Feature::State(State::Target))
    }

    /// Whether any `<select>` ever was one that pages can style.
    pub fn uses_base_select(&self) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine.uses_base())
    }

    fn uses(&self, feature: Feature) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine.asks_for(feature))
    }

    /// Returns what is different for which elements.
    fn update_interaction(&mut self, document: &Document) -> Vec<(NodeId, Feature)> {
        let mut features = Vec::new();
        for (state, before) in USER_STATES.iter().zip(&mut self.having_state) {
            let now = having_state(document, *state).unwrap_or_default();
            let old = std::mem::replace(before, now);
            let changed = old.iter().filter(|id| !before.contains(id));
            let changed = changed.chain(before.iter().filter(|id| !old.contains(id)));
            features.extend(changed.map(|id| (*id, Feature::State(*state))));
        }
        features.retain(|(id, feature)| document.contains(*id) && self.uses(*feature));
        features
    }

    /// Works out what changes mean, and brings the facts up to date.
    fn take_in(
        &mut self,
        engine: &StyleEngine,
        document: &Document,
        changes: Vec<Change>,
        result: &mut Changes,
    ) -> Events {
        let mut events = Events::default();
        // Only `:has()` looks at the names in whole subtrees that came or went.
        let uses_has = !engine.dependencies.having.is_empty();
        // First what is gone, as the same nodes may be somewhere else now.
        let (mut gone, mut losers) = (uses_has.then(FastSet::default), Vec::new());
        let mut moved = Vec::new();
        for change in &changes {
            if let Change::Moved(id) = change {
                moved.extend(document.shadow_including_descendants(*id));
            }
        }
        let kept = (!moved.is_empty()).then(|| self.nearness.part(&moved));
        let stays: FastSet<NodeId> = moved.iter().copied().collect();
        for change in &changes {
            if let Change::Gone(id) = change {
                self.forget(*id, gone.as_mut());
                self.effects.remove(id);
                result.gone.push(*id);
            }
        }
        for change in &changes {
            if let Change::Removed { parent, child, .. } = change {
                let was_shown = self.map.get(child).map(|style| style.display != Display::None);
                // Text has no style, nor do elements that moved again since.
                if document.element(*child).is_some_and(is_part_of_picture) {
                    result.children.extend(document.children(*parent));
                } else if was_shown.unwrap_or(true) || events.selects.around(document, *parent).is_some() {
                    result.children.extend(Self::showers(document, *parent));
                    result.children.extend(slots_of(document, *parent));
                }
                // What is back by now starts anew all the same.
                let below = document.shadow_including_descendants(*child);
                let has_left = |id: &NodeId| self.map.get(id).is_some() && !stays.contains(id);
                result.gone.extend(below.into_iter().filter(has_left));
                self.forget_tree(document, *child, gone.as_mut());
                if uses_has {
                    losers.push(*parent);
                }
            }
        }
        // Parts of what left may have left it before or since, so what is gone
        // may be gone from any of these.
        if let Some(gone) = gone {
            let gone = Rc::new(gone);
            // A list that is emptied loses all of them in one place.
            losers.sort_unstable();
            losers.dedup();
            events.places.extend(losers.into_iter().map(|id| (id, gone.clone())));
        }
        for change in &changes {
            if let Change::Added { parent, child } = change
                && document.parent(*child) == Some(*parent)
                && self.is_known(document, *parent)
            {
                self.learn(engine, document, *child);
                if uses_has {
                    let below = document.shadow_including_descendants(*child);
                    let names = below.iter().filter_map(|id| self.facts_of(*id)).flat_map(|f| f.names.iter());
                    events.places.push((*parent, Rc::new(names.copied().collect())));
                }
                events.tasks.push((*child, Task::Rules));
            }
        }
        if let Some(kept) = kept {
            // Unless they left after all.
            moved.retain(|id| self.facts_of(*id).is_some());
            self.nearness.join(kept.part(&moved));
        }
        for change in changes {
            match change {
                Change::Data(id, old) => {
                    if let (NodeData::Element(old), Some(new)) = (&*old, document.element(id))
                        && self.facts_of(id).is_some()
                        && self.compare(engine, document, id, old, new, &mut events)
                    {
                        result.elements.extend(Self::showers(document, id));
                    }
                    if let Some(parent) = document.parent(id) {
                        Self::scheme_changed(document, parent, id, &mut events);
                        Self::sources_changed(document, parent, &mut events);
                    }
                }
                Change::Text { parent } => {
                    self.children_changed(document, parent, None, &mut events);
                    result.children.extend(Self::showers(document, parent));
                    result.children.extend(slots_of(document, parent));
                }
                Change::Added { parent, child } => {
                    if document.parent(child) == Some(parent) {
                        self.children_changed(document, parent, Some((child, true)), &mut events);
                    }
                    if document.element(child).is_some_and(is_part_of_picture) {
                        result.children.extend(Self::showers(document, child));
                    } else if document.text(child).is_some() {
                        result.children.extend(Self::showers(document, parent));
                        result.children.extend(slots_of(document, parent));
                    } else {
                        // It may only have moved.
                        result.children.push(child);
                    }
                }
                Change::Removed { parent, child, next } => {
                    self.sibling_left(document, parent, next, &mut events);
                    self.children_changed(document, parent, Some((child, false)), &mut events);
                }
                Change::TopLayer(id) => {
                    events.tasks.push((id, Task::Style));
                    result.elements.push(id);
                }
                Change::Whole(document) => events.whole.push(document),
                Change::Slots { host } => events.hosts.push(host),
                Change::Moved(_) | Change::Gone(_) | Change::Undone => {}
            }
        }
        for around in std::mem::take(&mut events.controls) {
            self.validity_changed(around, &mut events);
            self.controls_changed(document, around, &mut events);
        }
        if events.validity_changed {
            for &node in self.marks.validity_groups.borrow().iter() {
                self.validity_changed(node, &mut events);
                if self.uses(Feature::State(State::Indeterminate))
                    && document.element(node).is_some_and(spook_dom::forms::radio::is_radio)
                {
                    events.features.push((node, Feature::State(State::Indeterminate)));
                }
            }
        }
        if events.defaults_changed {
            for &node in self.marks.submitters.borrow().iter() {
                events.features.push((node, Feature::State(State::Default)));
            }
        }
        let lost = std::mem::take(&mut self.lost_slots);
        events.hosts.extend(lost.into_iter().filter(|host| self.facts_of(*host).is_some()));
        self.turn_slots(document, &mut events);
        for nodes in [&mut result.children, &mut result.elements] {
            nodes.sort_unstable();
            nodes.dedup();
        }
        events
    }

    /// Whether a node is part of the document as far as this knows.
    fn is_known(&self, document: &Document, id: NodeId) -> bool {
        self.facts_of(id).is_some()
            || match document.data(id) {
                Some(NodeData::Document(_)) => true,
                Some(NodeData::ShadowRoot { host, .. }) => self.facts_of(*host).is_some(),
                _ => false,
            }
    }

    /// The elements whose looks depend on a node: pictures are drawn as one.
    fn showers(document: &Document, id: NodeId) -> Vec<NodeId> {
        let around = |id: &NodeId| document.host(*id).or_else(|| document.parent(*id));
        let is_svg = |id: &NodeId| document.element(*id).is_some_and(|e| e.namespace == Namespace::Svg);
        if document.element(id).is_some_and(is_part_of_picture) {
            // Those next to it choose from these.
            return document.parent(id).map_or_else(Vec::new, |parent| document.children(parent).collect());
        }
        // Any of those in between may have a box, like in a `<foreignObject>`.
        let is_whole = |id: &NodeId| !is_svg(id) || !around(id).is_some_and(|parent| is_svg(&parent));
        let mut found = Vec::new();
        for id in std::iter::successors(Some(id), around).map(|id| Self::shown_in(document, id)) {
            found.push(id);
            if is_whole(&id) {
                break;
            }
        }
        found
    }

    /// The node that shows what is in another one.
    fn shown_in(document: &Document, id: NodeId) -> NodeId {
        document.host(id).unwrap_or(id)
    }

    fn is_slot_in(document: &Document, id: NodeId) -> bool {
        document
            .shadow_including_descendants(id)
            .iter()
            .any(|n| document.element(*n).is_some_and(|e| e.is_html("slot")))
    }

    /// The hosts that a slot is in, itself or as a part of what another slot
    /// has for when it is empty.
    fn hosts_shown(document: &Document, slot: NodeId) -> Vec<NodeId> {
        let is_slot = |id: &NodeId| document.element(*id).is_some_and(|element| element.is_html("slot"));
        let around = std::iter::once(slot).chain(document.ancestors(slot)).take_while(is_slot);
        let around = around.filter_map(|id| document.parent(id));
        around.filter(|id| document.shadow_root(*id).is_some()).collect()
    }

    /// Something came into a node, left it, or has other text.
    fn children_changed(
        &mut self,
        document: &Document,
        parent: NodeId,
        child: Option<(NodeId, bool)>,
        events: &mut Events,
    ) {
        let marks = self.marks.of(parent);
        if marks & mark::EMPTY != 0 {
            events.tasks.push((parent, Task::Rules));
            if marks & mark::AROUND != 0 {
                events.whole.extend(document.parent(parent).map(|around| Self::shown_in(document, around)));
            }
        }
        if let Some((child, is_new)) = child {
            Self::scheme_changed(document, parent, child, events);
            Self::sources_changed(document, parent, events);
            // An insertion or removal can also retarget a control's form by
            // ID. Ordinary text updates outside controls need no group work.
            if !events.validity_changed && !self.marks.validity_groups.borrow().is_empty() {
                let matters = |id| {
                    document
                        .element(id)
                        .is_some_and(|e| e.can_be_disabled() || e.is_html("legend") || e.attr("id").is_some())
                };
                events.validity_changed =
                    !document.contains(child) || matters(child) || document.descendants(child).any(matters);
            }
            if !events.defaults_changed && !self.marks.submitters.borrow().is_empty() {
                let matters = |id| {
                    document.element(id).is_some_and(|e| {
                        e.attr("id").is_some()
                            || e.is_html("button")
                            || (e.is_html("input") && matches!(e.input_type(), "submit" | "image"))
                    })
                };
                events.defaults_changed =
                    !document.contains(child) || matters(child) || document.descendants(child).any(matters);
            }
            if is_new && document.element(child).is_some() {
                self.sibling_came(document, parent, child, events);
            }
            // A removed node may already have been discarded.
            if (self.counts_siblings || self.containers.has_counts())
                && (document.element(child).is_some() || !document.contains(child))
            {
                events.counted.insert(parent);
            }
            if document.has_shadow_trees() {
                events.hosts.extend(document.shadow_root(parent).map(|_| parent));
                if is_new && Self::is_slot_in(document, child) {
                    events.hosts.extend(document.host(document.root_of(parent)));
                }
                if self.uses(Feature::Slotted) {
                    events.hosts.extend(Self::hosts_shown(document, parent));
                }
            }
        }
        self.turn_around(document, parent, events);
        let Some(element) = document.element(parent) else { return };
        match element.name.as_str() {
            "textarea" => {
                events.features.push((parent, Feature::State(State::PlaceholderShown)));
                self.value_changed(document, parent, events);
            }
            "fieldset" => _ = events.controls.insert(parent),
            _ => {}
        }
        // A control may show the text in a node even if that has no box.
        events.controls.extend(events.selects.around(document, parent));
    }

    /// A `<meta>` may say whether the page can be dark, which nearly always is in the head.
    fn scheme_changed(document: &Document, parent: NodeId, child: NodeId, events: &mut Events) {
        // What was removed may be gone.
        let is = |id, name| document.element(id).is_none_or(|element| element.is_html(name));
        let page = match document.element(parent) {
            Some(element) if element.is_html("head") && is(child, "meta") => document.parent(parent),
            Some(element) if element.is_html("html") && is(child, "head") => Some(parent),
            Some(_) if document.has_scattered_schemes(document.owner(parent)) => {
                let is_meta = |id| is(id, "meta");
                let is_near = is_meta(child) || document.descendants(child).any(is_meta);
                let is_page = |id: &NodeId| document.element(*id).is_some_and(|e| e.is_html("html"));
                document.children(document.owner(parent)).find(|id| is_near && is_page(id))
            }
            _ => None,
        };
        events.tasks.extend(page.filter(|_| document.text(child).is_none()).map(|page| (page, Task::Rules)));
    }

    /// The sources in a `<picture>` say how large it is.
    fn sources_changed(document: &Document, parent: NodeId, events: &mut Events) {
        let is = |id, name| document.element(id).is_some_and(|element| element.is_html(name));
        if is(parent, "picture") {
            let images = document.children(parent).filter(|id| is(*id, "img"));
            events.tasks.extend(images.map(|image| (image, Task::Rules)));
        }
    }

    /// All in an element may be disabled, enabled or selected now.
    fn controls_changed(&self, document: &Document, around: NodeId, events: &mut Events) {
        let mut features = vec![
            State::Enabled,
            State::Disabled,
            State::Checked,
            State::ReadWrite,
            State::ReadOnly,
            State::Valid,
            State::Invalid,
            State::UserValid,
            State::UserInvalid,
            State::InRange,
            State::OutOfRange,
        ];
        features.retain(|state| self.uses(Feature::State(*state)));
        if features.is_empty() {
            return;
        }
        for id in document.descendants(around).filter(|id| document.element(*id).is_some()) {
            work::extra();
            events.features.extend(features.iter().map(|state| (id, Feature::State(*state))));
        }
    }

    /// This may also be so for any group that it could have been in.
    fn validity_changed(&self, id: NodeId, events: &mut Events) {
        events.validity_changed |= self.note_validity(id, events);
    }

    /// Returns whether any rule is about that.
    fn note_validity(&self, id: NodeId, events: &mut Events) -> bool {
        let states = [State::Valid, State::Invalid, State::UserValid, State::UserInvalid];
        let used = states.map(Feature::State).into_iter().filter(|feature| self.uses(*feature));
        let before = events.features.len();
        events.features.extend(used.map(|feature| (id, feature)));
        events.features.len() > before
    }

    /// The user types in a control, or a script does. Only the groups that it is in
    /// can be valid or not because of that, and looking at one takes long.
    fn value_changed(&self, document: &Document, id: NodeId, events: &mut Events) {
        if document.element(id).is_some_and(spook_dom::forms::radio::is_radio) {
            return self.validity_changed(id, events);
        }
        let groups = self.marks.validity_groups.borrow();
        if !self.note_validity(id, events) || groups.is_empty() {
            return;
        }
        let is_set = |node: &NodeId| document.element(*node).is_some_and(|e| e.is_html("fieldset"));
        let sets = document.ancestors(id).filter(is_set);
        for group in spook_dom::forms::owner(document, id).into_iter().chain(sets) {
            if groups.contains(&group) {
                self.note_validity(group, events);
            }
        }
    }

    /// Finds all around a node that have the direction of the first text in
    /// them.
    fn turn_around(&mut self, document: &Document, id: NodeId, events: &mut Events) {
        // Any text right in a host may be in a slot.
        events.slotted.extend(document.shadow_root(id).map(|_| id));
        for id in std::iter::once(id).chain(document.ancestors(id)) {
            if !events.turned.insert(id) {
                break;
            }
            let slot = document.slot_of(id);
            for id in std::iter::once(id).chain(slot).filter(|id| document.follows_text(*id)) {
                self.turn(document, id, events);
            }
        }
    }

    /// Finds the slots that have the direction of what is in them, where that
    /// may be something else now.
    fn turn_slots(&mut self, document: &Document, events: &mut Events) {
        let mut hosts = std::mem::take(&mut events.slotted);
        hosts.extend(events.hosts.iter().copied());
        for root in hosts.into_iter().filter_map(|host| document.shadow_root(host)) {
            let slots = document.descendants(root).filter(|id| {
                document.element(*id).is_some_and(|element| element.is_html("slot"))
                    && document.follows_text(*id)
            });
            for slot in slots.collect::<Vec<_>>() {
                self.turn(document, slot, events);
            }
        }
    }

    /// Text in an element may run in the other direction now.
    fn turn(&mut self, document: &Document, id: NodeId, events: &mut Events) {
        events.whole.push(document.parent(id).map_or(id, |parent| Self::shown_in(document, parent)));
        events.places.push((id, Rc::default()));
        for id in document.shadow_including_descendants(id) {
            let Some(element) = document.element(id) else { continue };
            let around = document.parent(id).map(|parent| Self::shown_in(document, parent));
            let inherited = around.and_then(|around| self.facts_of(around));
            let inherited = inherited.is_some_and(|facts| facts.rtl);
            let rtl = document.own_direction(id, element).unwrap_or(inherited);
            if let Some(facts) = self.facts.get_mut(id.index()).and_then(Option::as_mut) {
                facts.rtl = rtl;
            }
        }
    }

    fn sibling_came(&self, document: &Document, parent: NodeId, child: NodeId, events: &mut Events) {
        let marks = self.marks.of(parent);
        let mut found = Vec::new();
        if marks & mark::PREVIOUS != 0 {
            let after = document.next_element(child);
            Events::find_all(&mut events.later, after, |id| document.next_element(id), &mut found);
        } else if marks & (mark::ADJACENT | mark::FIRST) != 0 {
            found.extend(document.next_element(child));
        }
        if marks & mark::NEXT != 0 {
            let before = document.previous_element(child);
            Events::find_all(&mut events.earlier, before, |id| document.previous_element(id), &mut found);
        } else if marks & mark::LAST != 0 {
            found.extend(document.previous_element(child));
        }
        Self::siblings_changed(document, parent, marks, found, events);
    }

    /// Something that was before `next` is gone.
    fn sibling_left(&self, document: &Document, parent: NodeId, next: Option<NodeId>, events: &mut Events) {
        let marks = self.marks.of(parent);
        let next = next.filter(|next| document.parent(*next) == Some(parent));
        let is_element = |id: &NodeId| document.element(*id).is_some();
        let first =
            next.and_then(|next| if is_element(&next) { Some(next) } else { document.next_element(next) });
        let mut found = Vec::new();
        if marks & mark::PREVIOUS != 0 {
            Events::find_all(&mut events.later, first, |id| document.next_element(id), &mut found);
        } else if marks & (mark::ADJACENT | mark::FIRST) != 0 {
            found.extend(first);
        }
        if marks & (mark::NEXT | mark::LAST) != 0 {
            let last = match next {
                Some(next) => document.previous_element(next),
                None => document.last_child(parent).and_then(|last| {
                    if is_element(&last) { Some(last) } else { document.previous_element(last) }
                }),
            };
            if marks & mark::NEXT != 0 {
                Events::find_all(&mut events.earlier, last, |id| document.previous_element(id), &mut found);
            } else {
                found.extend(last);
            }
        }
        Self::siblings_changed(document, parent, marks, found, events);
    }

    fn siblings_changed(
        document: &Document,
        parent: NodeId,
        marks: u8,
        found: Vec<NodeId>,
        events: &mut Events,
    ) {
        const PLACES: u8 = mark::ADJACENT | mark::PREVIOUS | mark::NEXT | mark::FIRST | mark::LAST;
        if marks & PLACES != 0 && marks & mark::AROUND != 0 {
            events.whole.push(Self::shown_in(document, parent));
        } else if marks & mark::INSIDE != 0 {
            events.whole.extend(found);
        } else {
            events.tasks.extend(found.into_iter().map(|id| (id, Task::Rules)));
        }
    }

    /// Finds out what is different about an element. Returns whether it may
    /// show that, apart from its style.
    fn compare(
        &mut self,
        engine: &StyleEngine,
        document: &Document,
        id: NodeId,
        old: &Element,
        new: &Element,
        events: &mut Events,
    ) -> bool {
        let is_other = |name: &str| old.attr(name) != new.attr(name);
        let mut names: Vec<&str> = Vec::new();
        for attribute in old.attributes.iter().chain(&new.attributes) {
            let name = attribute.name.as_str();
            if !names.contains(&name) && is_other(name) {
                names.push(name);
            }
        }
        let mut features = Vec::new();
        let (mut has_state, mut shows) = (false, new.namespace != Namespace::Html);
        let shows_attributes = self.map.get(&id).is_some_and(|style| style.shows_attributes());
        if !names.is_empty() && self.map.get(&id).is_some_and(|style| style.asks_attributes) {
            events.tasks.push((id, Task::Style));
        }
        if !names.is_empty() && self.containers.shows_attributes(id) {
            events.whole.push(id);
        }
        let shown_class = |element: &Element| element.shown_attr("class").map(str::to_owned);
        if !names.contains(&"class") && shown_class(old) != shown_class(new) {
            names.push("class");
        }
        for name in &names {
            features.extend(engine.names.changed_attribute(name, old, new).map(Feature::Name));
            match *name {
                "id" => {
                    events.validity_changed = true;
                    events.defaults_changed = true;
                    let ids = [old, new].into_iter().filter_map(|e| engine.names.id(e.attr("id")?));
                    features.extend(ids.map(Feature::Name));
                }
                "class" => {
                    let lost = old.classes().filter(|class| !new.has_class(class));
                    let won = new.classes().filter(|class| !old.has_class(class));
                    let classes = lost.chain(won).filter_map(|class| engine.names.class(class));
                    features.extend(classes.map(Feature::Name));
                }
                "dir" => {
                    self.turn(document, id, events);
                    self.turn_around(document, id, events);
                }
                "lang" | "xml:lang" => {
                    let around = document.parent(id).map_or(id, |parent| Self::shown_in(document, parent));
                    events.whole.push(around);
                    events.places.push((id, Rc::default()));
                }
                "part" | "exportparts" => events.whole.push(id),
                "slot" => events.hosts.extend(document.parent(id)),
                "name" if new.is_html("slot") => {
                    events.hosts.extend(document.host(document.root_of(id)));
                }
                "href" | "xlink:href" => features.push(Feature::Link),
                "cellpadding" | "rules" | "border" if new.name == "table" => events.whole.push(id),
                "contenteditable" => {
                    self.controls_changed(document, id, events);
                    // A light child follows DOM editability, but the style
                    // update from its parent can stop at a shadow boundary.
                    if document.has_shadow_trees() {
                        let assigned = document.descendants(id).filter(|n| document.slot_of(*n).is_some());
                        events.tasks.extend(assigned.map(|node| (node, Task::Style)));
                    }
                }
                "type" => {
                    self.turn(document, id, events);
                    events.defaults_changed |= new.is_html("input") || new.is_html("button");
                }
                "command" | "commandfor" | "form" => {
                    events.defaults_changed |= new.is_html("input") || new.is_html("button");
                }
                _ => {}
            }
            let is_plain = matches!(*name, "class" | "id" | "part" | "slot" | "href" | "title" | "role")
                || name.starts_with("data-")
                || name.starts_with("aria-");
            if !is_plain {
                events.tasks.push((id, Task::Style));
                has_state |= *name != "style";
            }
            shows |= shows_attributes;
        }
        // Other names may lead to other elements for `:has()`, as well.
        if !features.is_empty() {
            let known = self.facts_of(id).map(|facts| (facts.around, facts.rtl));
            self.learn_one(engine, document, id, new);
            if let (Some((around, rtl)), Some(facts)) =
                (known, self.facts.get_mut(id.index()).and_then(Option::as_mut))
            {
                (facts.around, facts.rtl) = (around, rtl);
            }
            events.widened.push(id);
        }
        if old.extra != new.extra {
            let fields = |element: &Element| element.extra.as_deref().cloned().unwrap_or_default();
            let (mut before, after) = (fields(old), fields(new));
            if before.custom_states != after.custom_states {
                features.push(Feature::CustomState);
                before.custom_states.clone_from(&after.custom_states);
            }
            if before.view_types != after.view_types {
                features.push(Feature::ViewTransition);
                before.view_types.clone_from(&after.view_types);
            }
            if before.shadow_root != after.shadow_root {
                self.forget_tree(document, id, None);
                self.learn(engine, document, id);
                events.tasks.push((id, Task::Rules));
            }
            if before.value != after.value {
                features.push(Feature::State(State::PlaceholderShown));
                self.value_changed(document, id, events);
                if new.is_html("input") {
                    for state in [State::InRange, State::OutOfRange] {
                        if self.uses(Feature::State(state)) {
                            features.push(Feature::State(state));
                        }
                    }
                }
                if new.attr("dir").is_some() {
                    self.turn(document, id, events);
                }
            }
            before.value.clone_from(&after.value);
            before.selection = after.selection;
            before.animated.clone_from(&after.animated);
            has_state |= before != after;
            events.tasks.push((id, Task::Style));
            shows = true;
        }
        if has_state {
            features.extend(OWN_STATES.map(Feature::State));
            events.validity_changed |= new.can_be_disabled() || old.can_be_disabled();
            if matches!(new.name.as_str(), "fieldset" | "optgroup" | "select") {
                self.controls_changed(document, id, events);
            }
            if new.name == "option"
                && let Some(select) = document.select_of(id)
            {
                // Many options of the same one often change together.
                events.controls.insert(select);
            }
        }
        events.features.extend(features.into_iter().map(|feature| (id, feature)));
        shows || has_state
    }

    // Finding the elements that changes affect.

    fn ask_all(&mut self, document: &Document, root: NodeId, task: Task) {
        let mut open = vec![(root, 0)];
        while let Some((id, depth)) = open.pop() {
            for child in document.flat_children(id).filter(|child| document.element(*child).is_some()) {
                self.queue.add(child, depth, task);
                open.push((child, depth + 1));
            }
        }
    }

    /// How deep a node is in what shows, if it does.
    fn depth(document: &Document, root: NodeId, id: NodeId) -> Option<usize> {
        let mut depth = 0;
        let mut next = document.flat_parent(id)?;
        while next != root {
            depth += 1;
            next = document.flat_parent(next)?;
        }
        Some(depth)
    }

    fn ask(&mut self, document: &Document, root: NodeId, id: NodeId, task: Task) {
        if document.element(id).is_some()
            && let Some(depth) = Self::depth(document, root, id)
        {
            self.queue.add(id, depth, task);
        }
    }

    /// Asks for those of all in an element that have certain names.
    fn ask_inside(&mut self, document: &Document, root: NodeId, id: NodeId, keys: &Keys) {
        if keys.is_empty() {
            return;
        }
        let depth = if id == root { Some(0) } else { Self::depth(document, root, id).map(|depth| depth + 1) };
        let Some(depth) = depth else { return };
        let mut open = vec![(id, depth)];
        while let Some((id, depth)) = open.pop() {
            for child in document.flat_children(id) {
                let Some(facts) = self.facts.get(child.index()).and_then(Option::as_ref) else { continue };
                if facts.node == child {
                    if keys.include(facts) {
                        self.queue.add(child, depth, Task::Rules);
                    }
                    open.push((child, depth + 1));
                }
            }
        }
    }

    /// Tells everything in an element about names that are around it now.
    fn widen(&mut self, document: &Document, id: NodeId) {
        let Some(facts) = self.facts_of(id) else { return };
        let around = facts.around.join(facts.names.iter().collect());
        let mut open: Vec<(NodeId, Filter)> = vec![(id, around)];
        while let Some((id, around)) = open.pop() {
            let inside = document.shadow_root(id).into_iter().flat_map(|root| document.children(root));
            for child in document.children(id).chain(inside) {
                let Some(facts) = self.facts.get_mut(child.index()).and_then(Option::as_mut) else {
                    continue;
                };
                if facts.node == child && !facts.around.may_contain(&around) {
                    facts.around = facts.around.join(around);
                    open.push((child, facts.around.join(facts.names.iter().collect())));
                }
            }
        }
    }

    fn run(&mut self, input: &StyleInput, mut events: Events, has_news: bool, result: &mut Changes) {
        let StyleInput { engine, document, root, .. } = *input;
        for id in std::mem::take(&mut events.widened) {
            self.widen(document, id);
        }
        let mut seen = FastSet::default();
        while let Some(host) = events.hosts.pop() {
            if !seen.insert(host) {
                continue;
            }
            for id in document.shadow_including_descendants(host).into_iter().skip(1) {
                let Some(element) = document.element(id) else { continue };
                if element.is_html("slot") {
                    // What is in here comes and goes with the slot.
                    events.hosts.extend(document.host(document.root_of(id)));
                    if engine.dependencies.contains(Feature::Slotted) {
                        events.features.push((id, Feature::Slotted));
                    }
                }
                if Self::depth(document, root, id).is_some() {
                    self.ask(document, root, id, Task::Rules);
                } else {
                    self.map.remove(id);
                }
            }
            result.children.push(host);
            result.children.extend(slots_of(document, host));
        }
        for id in events.counted.iter().flat_map(|parent| document.children(*parent)) {
            if self.containers.counts_siblings(id) {
                // Queries can change even when the container's own style
                // and size stay the same. Include its pseudo-elements.
                events.whole.push(id);
            } else if self.map.get(&id).is_some_and(|style| style.counts_siblings) {
                self.ask(document, root, id, Task::Style);
            }
        }
        for (id, task) in events.tasks {
            self.ask(document, root, id, task);
        }
        events.whole.sort_unstable();
        events.whole.dedup();
        for id in events.whole {
            self.ask(document, root, id, Task::Rules);
            self.ask_inside(document, root, id, &Keys::ALL);
        }
        for id in std::mem::take(&mut self.affected) {
            self.ask(document, root, id, Task::Style);
        }
        for id in self.containers.take_resized() {
            // Its pseudo-elements are in it as well.
            self.ask(document, root, id, Task::Style);
            self.ask_inside(document, root, id, &Keys::ALL);
        }
        self.fire(engine, document, root, events.features, events.places);
        if has_news {
            self.ask_matching(input);
        }
        self.restyle(input, &mut StyleMap::default(), result);
    }

    /// Asks for all elements with a rule that came or went.
    fn ask_matching(&mut self, input: &StyleInput) {
        let StyleInput { engine, document, root, container, viewport, units, .. } = *input;
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let context = Context {
            document: &Tree::sharing(document, known, &self.having),
            container: container.and_then(|container| document.element(container)),
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects: &self.effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let is_affected = |facts: &&Facts| {
            let id = facts.node;
            let entry = self.map.entry(id).filter(|_| engine.news.has_dead);
            entry.is_some_and(|entry| engine.has_dead(&entry.matches)) || {
                self.marks.subject.set(Subject::One(id));
                document.element(id).is_some_and(|element| engine.is_new_for(&context, id, element, facts))
            }
        };
        let affected: Vec<NodeId> =
            self.facts.iter().flatten().filter(is_affected).map(|facts| facts.node).collect();
        self.marks.subject.set(Subject::Nobody);
        for id in affected {
            self.ask(document, root, id, Task::Rules);
        }
    }

    /// Asks for all elements that features of others matter to.
    fn fire(
        &mut self,
        engine: &StyleEngine,
        document: &Document,
        root: NodeId,
        mut features: Vec<(NodeId, Feature)>,
        places: Vec<(NodeId, Rc<FastSet<Name>>)>,
    ) {
        let dependencies = &engine.dependencies;
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let mut looked = Looked::default();
        if !dependencies.having.is_empty() {
            let tree = Tree::sharing(document, known, &self.having);
            let open: Vec<usize> =
                (0..dependencies.having.len()).filter(|index| dependencies.having[*index].is_open).collect();
            for (place, names) in places {
                // Those that are gone do not have to know.
                if !self.is_known(document, place) {
                    continue;
                }
                let named = names.iter().inspect(|_| work::extra());
                let named = named.flat_map(|name| dependencies.having(Feature::Name(*name), &[]));
                let found: FastSet<usize> = named.chain(open.iter().copied()).collect();
                for index in found {
                    let place = if dependencies.having[index].is_far { root } else { place };
                    self.look_around(engine, &tree, (index, place), &mut looked, &mut features);
                }
            }
        }
        while !features.is_empty() {
            let mut asked: FastMap<NodeId, [Keys; 5]> = FastMap::default();
            let mut next = Vec::new();
            let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
            let tree = Tree::sharing(document, known, &self.having);
            for (id, feature) in features {
                let names = self.facts_of(id).map_or(&[][..], |facts| &facts.names);
                if !engine.concerns(feature, names) {
                    continue;
                }
                work::extra();
                for (place, key) in engine.targets(feature, names) {
                    asked.entry(id).or_default()[place as usize].add(key);
                }
                for index in dependencies.having(feature, names) {
                    let place = if dependencies.having[index].is_far { root } else { id };
                    self.look_around(engine, &tree, (index, place), &mut looked, &mut next);
                }
            }
            for (id, [same, inside, after, inside_after, around]) in asked {
                if !same.is_empty() {
                    self.ask(document, root, id, Task::Rules);
                }
                self.ask_inside(document, root, id, &inside);
                if !after.is_empty() || !inside_after.is_empty() {
                    let mut sibling = document.next_element(id);
                    while let Some(id) = sibling {
                        if self.facts_of(id).is_some_and(|facts| after.include(facts)) {
                            self.ask(document, root, id, Task::Rules);
                        }
                        self.ask_inside(document, root, id, &inside_after);
                        sibling = document.next_element(id);
                    }
                }
                if !around.is_empty()
                    && let Some(parent) = document.parent(id)
                {
                    self.ask_inside(document, root, Self::shown_in(document, parent), &around);
                }
            }
            features = next;
        }
    }

    /// Asks a `:has()` again for all elements around a place that had an
    /// answer, and notes those that have another one now.
    fn look_around(
        &self,
        engine: &StyleEngine,
        tree: &Tree,
        (index, place): (usize, NodeId),
        looked: &mut Looked,
        out: &mut Vec<(NodeId, Feature)>,
    ) {
        let having = &engine.dependencies.having[index];
        let relative = Rc::as_ptr(&having.relative);
        let ask = |id: NodeId, out: &mut Vec<(NodeId, Feature)>| {
            for (_, host, before) in self.marks.answers(id, relative) {
                if tree.seen_from(host, || tree.has(id, &having.relative)) != before {
                    out.push((id, Feature::Has(relative)));
                }
            }
        };
        if having.is_far {
            if looked.above.insert((index, place)) {
                self.marks.answered().into_iter().for_each(|id| ask(id, out));
            }
            return;
        }
        if having.has_siblings && looked.inside.insert((index, place)) {
            tree.children(place).for_each(|child| ask(child, out));
        }
        let mut next = Some(place);
        while let Some(id) = next.filter(|id| looked.above.insert((index, *id))) {
            ask(id, out);
            let parent = tree.parent(id);
            if having.has_siblings && having.is_open {
                if let Some(parent) = parent.filter(|parent| looked.inside.insert((index, *parent))) {
                    tree.children(parent).for_each(|sibling| ask(sibling, out));
                }
            } else if having.has_siblings {
                let before =
                    std::iter::successors(tree.previous_element(id), |id| tree.previous_element(*id));
                before.for_each(|sibling| ask(sibling, out));
            }
            next = tree.host(id).or(parent);
        }
    }

    /// Asks for all that our rules for lists which pages can style may be about.
    fn ask_base(queue: &mut Queue, facts: &[Option<Facts>], document: &Document, root: NodeId) {
        for id in facts.iter().flatten().map(|facts| facts.node) {
            if document.element(id).is_some_and(|element| may_be_base(document, id, element))
                && let Some(depth) = Self::depth(document, root, id)
            {
                queue.add(id, depth, Task::Rules);
            }
        }
    }

    // Styles.

    /// Works out what is in the queue. `old` has styles from before this
    /// started over.
    fn restyle(&mut self, input: &StyleInput, old: &mut StyleMap, result: &mut Changes) {
        let StyleInput { engine, document, root, container, viewport, units, .. } = *input;
        let known = Known { facts: &self.facts, marks: &self.marks, sought: &self.sought };
        let tree = Tree::sharing(document, known, &self.having);
        let context = Context {
            document: &tree,
            container: container.and_then(|container| document.element(container)),
            viewport,
            active: &self.active,
            substitutions: &self.substitutions,
            units,
            shared: &self.shared,
            effects: &self.effects,
            containers: &self.containers,
            instead: None,
            samples: None,
        };
        let initial = engine.outermost(viewport);
        self.top = document.children(root).find(|id| document.element(*id).is_some());
        let mut depth = 0;
        // Something else may have found the first list that pages can style.
        if engine.uses_base() && !std::mem::replace(&mut self.has_base, true) {
            Self::ask_base(&mut self.queue, &self.facts, document, root);
        }
        let mut starts_over = false;
        while depth < self.queue.levels.len() {
            for id in std::mem::take(&mut self.queue.levels[depth]) {
                let task = self.queue.take(id);
                let Some(element) = document.element(id) else { continue };
                let Some(facts) = self.facts.get(id.index()).and_then(Option::as_ref) else { continue };
                let parent = match document.flat_parent(id) {
                    Some(parent) if parent == root => &initial,
                    Some(parent) => match self.map.get(&parent) {
                        Some(style) => passed_on(document, style, id),
                        None => continue,
                    },
                    None => continue,
                };
                let is_top = self.top == Some(id);
                let top = self.top.filter(|_| !is_top).and_then(|top| self.map.get(&top)).cloned();
                let before = self.map.entry(id).cloned();
                let is_new = before.is_none();
                let before = before.or_else(|| old.remove(id));
                let matches = match &before {
                    Some(before) if task != Task::Rules => before.matches.clone(),
                    _ => {
                        self.marks.subject.set(Subject::One(id));
                        let matches = engine.find((&context, &self.map), id, element, facts);
                        self.marks.subject.set(Subject::Nobody);
                        match &before {
                            Some(before) if *before.matches == matches => before.matches.clone(),
                            _ => matches.into(),
                        }
                    }
                };
                // What is from before a new engine has numbers of other rules, and all
                // elements count as changed then anyway.
                if let Some(before) =
                    before.as_ref().filter(|before| !is_new && !Rc::ptr_eq(&before.matches, &matches))
                    && (engine.selects(&before.matches) || engine.selects(&matches))
                {
                    // The element's own style does not include highlight colors.
                    result.elements.push(id);
                }
                let (mut style, base) =
                    engine.compute((&context, &self.map), id, &matches, parent, top.as_deref());
                if engine.uses_base() && !std::mem::replace(&mut self.has_base, true) {
                    // What is in it comes later. Those before it only have to
                    // know the rules, in case they become one too.
                    Self::ask_base(&mut self.queue, &self.facts, document, root);
                    starts_over = true;
                }
                self.nearness.apply(id, &mut style, viewport.paper.is_some());
                self.counts_siblings |= style.counts_siblings;
                let before =
                    before.map(|before| (before.base.unwrap_or_else(|| before.style.clone()), before.style));
                let after = base.as_ref().unwrap_or(&style);
                let old = before.as_ref().map(|(base, _)| base);
                if (after.moves() || old.is_some_and(|old| old.moves()))
                    && (is_new || old.is_none_or(|old| *old != *after))
                {
                    // What it was without the size of a container never showed.
                    let is_first = self.containers.is_fresh(document.flat_ancestors(id));
                    let (before, after) = (old.filter(|_| !is_first).cloned(), after.clone());
                    result.moving.push(Moving { node: id, before, after });
                }
                let before = before.map(|(_, style)| style);
                let is_same = before.as_ref().is_some_and(|before| *before == style);
                if let Some(before) = before.as_ref().filter(|_| is_same) {
                    style = before.clone();
                }
                self.map.insert(Entry { node: id, style: style.clone(), base, matches });
                if is_same && !is_new {
                    continue;
                }
                let passes_same = before.as_ref().is_some_and(|before| before.passes_on_same(&style));
                if is_top
                    && !is_new
                    && let Some(before) = &before
                    && (before.font() != style.font() || before.line_height != style.line_height)
                {
                    // Lengths anywhere may be relative to it.
                    self.shared.clear();
                    let task = if self.containers.is_used() { Task::Rules } else { Task::Style };
                    let mut open = vec![(id, depth + 1)];
                    while let Some((id, depth)) = open.pop() {
                        for child in document.flat_children(id) {
                            if document.element(child).is_some() {
                                self.queue.add(child, depth, task);
                                open.push((child, depth + 1));
                            }
                        }
                    }
                }
                if !is_new
                    && self.containers.is_used()
                    && let Some(before) = &before
                    && containers::is_other(before, &style, self.containers.is_asked(id))
                {
                    let mut open = vec![(id, depth + 1)];
                    while let Some((id, depth)) = open.pop() {
                        for child in document.flat_children(id) {
                            if document.element(child).is_some() {
                                self.queue.add(child, depth, Task::Rules);
                                open.push((child, depth + 1));
                            }
                        }
                    }
                }
                if !is_same {
                    result.styles.push((id, before));
                    if element.namespace != Namespace::Html {
                        result.elements.extend(Self::showers(document, id));
                    }
                }
                for child in document.flat_children(id).filter(|child| document.element(*child).is_some()) {
                    match self.map.get(&child) {
                        None => self.queue.add(child, depth + 1, Task::Rules),
                        Some(own) if !passes_same || own.copies_parent => {
                            self.queue.add(child, depth + 1, Task::Style);
                        }
                        Some(_) => {}
                    }
                }
            }
            depth += 1;
            if depth == self.queue.levels.len() && std::mem::take(&mut starts_over) {
                depth = 0;
            }
        }
        self.queue.levels.clear();
        self.containers.settle();
    }
}
