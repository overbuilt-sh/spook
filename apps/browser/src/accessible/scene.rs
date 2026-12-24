//! All windows as screen readers find them: the documents of the interface and
//! the web pages in it, put together.

use super::Updates;
use spook_engine::accessibility::{Id, Line, Mark, Node, Role, Spot, State, Tree, Update, Way};
use std::collections::{HashMap, HashSet};

/// A document in a window with all that are inside of it: a part of the
/// interface or a web page.
pub type SurfaceId = u64;

/// Something that screen readers can talk about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    App,
    Window(u64),
    Node(SurfaceId, Id),
}

/// A window, with what it shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    pub has_focus: bool,
    /// Where its content is on the screen, if the system tells, and its size.
    /// All of this is in logical pixels.
    pub corner: [f32; 2],
    pub size: [f32; 2],
    /// In the order that they are read.
    pub surfaces: Vec<Place>,
    /// The one that gets what the user types.
    pub focus: Option<SurfaceId>,
}

/// Where a surface is in its window, and how much larger than usual.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub surface: SurfaceId,
    pub corner: [f32; 2],
    pub zoom: f32,
    /// Whether it is a web page.
    pub is_page: bool,
}

/// Something that screen readers want to know of when it happens.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    WindowOpened(u64),
    WindowClosed(u64),
    /// A window got the focus or lost it.
    Active(u64, bool),
    Focused(Key),
    Unfocused(Key),
    Renamed(Key),
    Described(Key),
    /// The value of a control is another one.
    Changed(Key),
    /// In the text of something, this was replaced from this character on.
    Rewritten {
        key: Key,
        at: usize,
        old: String,
        new: String,
    },
    Switched(Key, State, bool),
    /// The caret is at another place in the text of something now.
    Caret(Key, usize),
    /// More or less of its text is selected.
    Selected(Key),
    /// It is checked or pressed now, or not any more.
    Marked(Key),
    /// Something is new or gone, and this is which child it is or was.
    Added(Key, usize, Key),
    Removed(Key, usize, Key),
    /// There is another document in place of the last one.
    Loaded(Key),
}

/// What is directly in something: its own text with [`HOLE`] wherever something
/// else is, and these.
#[derive(Debug, Default, PartialEq)]
pub struct Content {
    pub text: String,
    /// With the character of the text that stands for it.
    pub children: Vec<(usize, Key)>,
    /// The parts of the text, each from this character on.
    pub runs: Vec<(usize, Id)>,
}

/// How far inwards to look for what is at a place.
const DEEPEST: usize = 1500;

/// What stands for something that is no text.
pub const HOLE: char = '\u{FFFC}';

/// The states that have events of their own.
const WATCHED: [State; 9] = [
    State::Busy,
    State::Disabled,
    State::Editable,
    State::Expanded,
    State::Expandable,
    State::Invalid,
    State::ReadOnly,
    State::Required,
    State::Selected,
];

#[derive(Default)]
pub struct Scene {
    windows: Vec<Window>,
    /// The first tree is what the surface shows, and the others are in it.
    surfaces: HashMap<SurfaceId, Vec<Tree>>,
}

impl Scene {
    pub fn window(&self, id: u64) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    fn found(&self, surface: SurfaceId, id: Id) -> Option<(&Tree, &Node)> {
        self.surfaces.get(&surface)?.iter().find_map(|tree| Some((tree, tree.get(id)?)))
    }

    pub fn node(&self, key: Key) -> Option<&Node> {
        let Key::Node(surface, id) = key else { return None };
        Some(self.found(surface, id)?.1)
    }

    pub fn exists(&self, key: Key) -> bool {
        match key {
            Key::App => true,
            Key::Window(id) => self.window(id).is_some(),
            Key::Node(..) => self.node(key).is_some(),
        }
    }

    /// Everything that is there, from the outside in.
    #[cfg(test)]
    pub fn all(&self) -> Vec<Key> {
        let mut found = vec![Key::App];
        let mut at = 0;
        while let Some(key) = found.get(at) {
            found.extend(self.content(*key).children.iter().map(|(_, child)| *child));
            at += 1;
        }
        found
    }

    /// The document that a surface shows.
    pub fn top(&self, surface: SurfaceId) -> Option<Key> {
        Some(Key::Node(surface, self.surfaces.get(&surface)?.first()?.root()?.id))
    }

    pub fn content(&self, key: Key) -> Content {
        let mut content = Content::default();
        let (surface, id) = match key {
            Key::App => {
                content.children = self.windows.iter().map(|window| (0, Key::Window(window.id))).collect();
                return content;
            }
            Key::Window(id) => {
                let places = self.window(id).into_iter().flat_map(|window| &window.surfaces);
                content.children = places.filter_map(|place| Some((0, self.top(place.surface)?))).collect();
                return content;
            }
            Key::Node(surface, id) => (surface, id),
        };
        match self.found(surface, id) {
            Some((tree, node)) => {
                let is_there = |document| self.found(surface, document).is_some();
                inside(surface, tree, node, is_there)
            }
            None => content,
        }
    }

    pub fn children(&self, key: Key) -> Vec<Key> {
        self.content(key).children.into_iter().map(|(_, child)| child).collect()
    }

    pub fn parent(&self, key: Key) -> Option<Key> {
        let (surface, id) = match key {
            Key::App => return None,
            Key::Window(_) => return Some(Key::App),
            Key::Node(surface, id) => (surface, id),
        };
        if let Some(parent) = self.found(surface, id)?.0.parent(id) {
            return Some(Key::Node(surface, parent.id));
        }
        let trees = self.surfaces.get(&surface)?;
        if self.top(surface) == Some(key) {
            return self.window_of(key).map(|window| Key::Window(window.id));
        }
        let shows = |node: &&Node| node.details.as_ref().is_some_and(|details| details.document == Some(id));
        trees.iter().find_map(|tree| tree.nodes().find(shows)).map(|node| Key::Node(surface, node.id))
    }

    /// Which child of its parent something is.
    pub fn index(&self, key: Key) -> Option<usize> {
        self.children(self.parent(key)?).iter().position(|child| *child == key)
    }

    pub fn window_of(&self, key: Key) -> Option<&Window> {
        match key {
            Key::App => None,
            Key::Window(id) => self.window(id),
            Key::Node(surface, _) => self
                .windows
                .iter()
                .find(|window| window.surfaces.iter().any(|place| place.surface == surface)),
        }
    }

    /// The document that something is in.
    pub fn document_of(&self, key: Key) -> Option<Key> {
        let Key::Node(surface, id) = key else { return None };
        Some(Key::Node(surface, self.found(surface, id)?.0.root()?.id))
    }

    /// Where something is in its window: `x`, `y`, width and height.
    pub fn area(&self, key: Key) -> Option<[f32; 4]> {
        let window = self.window_of(key)?;
        let Key::Node(surface, _) = key else { return Some([0.0, 0.0, window.size[0], window.size[1]]) };
        let place = window.surfaces.iter().find(|place| place.surface == surface)?;
        let Key::Node(_, id) = key else { return None };
        let area = self.found(surface, id)?.0.area(id)?;
        self.in_window(key, place, area)
    }

    /// Where a part of the window of a document is in the whole window. `key`
    /// is something in the document.
    fn in_window(
        &self,
        key: Key,
        place: &Place,
        [mut x, mut y, width, height]: [f32; 4],
    ) -> Option<[f32; 4]> {
        // Documents in others count from their own corner.
        let mut inner = self.document_of(key)?;
        while Some(inner) != self.top(place.surface) {
            let around @ Key::Node(surface, id) = self.parent(inner)? else { return None };
            let [left, top, ..] = self.found(surface, id)?.0.area(id)?;
            (x, y, inner) = (x + left, y + top, self.document_of(around)?);
        }
        let [left, top] = place.corner;
        let zoom = place.zoom;
        Some([left + x * zoom, top + y * zoom, width * zoom, height * zoom])
    }

    /// The lines of what is in something, and from which character on in its
    /// text each of them is.
    fn lines_in<'a>(&'a self, key: Key, content: &Content) -> Vec<(usize, &'a Line)> {
        let Key::Node(surface, id) = key else { return Vec::new() };
        let of = |start: usize, id: Id| {
            let lines = self.found(surface, id).map_or(&[][..], |(_, node)| &node.lines);
            lines.iter().map(move |line| (start + line.at as usize, line))
        };
        if content.runs.is_empty() {
            return of(0, id).collect();
        }
        content.runs.iter().flat_map(|(start, id)| of(*start, *id)).collect()
    }

    /// Where characters of the text of something are in the window: one area
    /// for all of them, or that of a caret.
    pub fn area_of(&self, key: Key, from: usize, to: usize) -> Option<[f32; 4]> {
        let Key::Node(surface, id) = key else { return None };
        let place = self.window_of(key)?.surfaces.iter().find(|place| place.surface == surface)?;
        let (tree, content) = (self.found(surface, id)?.0, self.content(key));
        let lines = self.lines_in(key, &content);
        let holes = content.children.iter().filter(|(at, _)| (from..to).contains(at));
        let holes = holes.filter_map(|(_, child)| self.area(*child));
        let is_there = |(at, line): &&(usize, &Line)| from < at + line.ends.len() && to > *at;
        let mut parts: Vec<[f32; 4]> = lines
            .iter()
            .filter(is_there)
            .map(|(at, line)| line.part(from.saturating_sub(*at), (to - at).min(line.ends.len())))
            .collect();
        if parts.is_empty() && from == to
            || to == from + 1 && !content.children.iter().any(|(at, _)| *at == from)
        {
            // The end of a line, or a space that is not shown.
            let line = lines.iter().rev().find(|(at, _)| *at <= from).or(lines.first());
            if parts.is_empty() || from == to {
                parts = line
                    .map(|(at, line)| {
                        let at = from.saturating_sub(*at).min(line.ends.len());
                        line.part(at, at)
                    })
                    .into_iter()
                    .collect();
            }
        }
        let parts = parts.into_iter().filter_map(|part| self.in_window(key, place, tree.in_window(part)));
        parts.chain(holes).reduce(|a, b| {
            let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
            [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
        })
    }

    /// From which characters on the text of something is on another line.
    pub fn line_starts(&self, key: Key) -> Vec<usize> {
        let content = self.content(key);
        let is_down = |line: &Line| line.way == Way::Down;
        let lines = self.lines_in(key, &content);
        let axis = usize::from(!lines.first().is_some_and(|(_, line)| is_down(line)));
        let zoom = || {
            let Key::Node(surface, _) = key else { return None };
            self.window_of(key)?.surfaces.iter().find(|place| place.surface == surface)
        };
        let (Some(place), Key::Node(surface, id)) = (zoom(), key) else { return vec![0] };
        let Some((tree, _)) = self.found(surface, id) else { return vec![0] };
        let own = lines.iter().filter_map(|(at, line)| {
            let area = self.in_window(key, place, tree.in_window(line.area))?;
            Some((*at, area, area))
        });
        let others = content.children.iter().filter_map(|(at, child)| {
            let [first, last] = [false, true].map(|last| self.edge_line(*child, last));
            Some((*at, first?, last?))
        });
        let mut parts: Vec<(usize, [f32; 4], [f32; 4])> = own.chain(others).collect();
        parts.sort_by_key(|(at, ..)| *at);
        let mut starts = vec![0];
        for pair in parts.windows(2) {
            let ((_, _, before), (at, now, _)) = (pair[0], pair[1]);
            let [start, end] = [now[axis], now[axis] + now[axis + 2]];
            let [above, below] = [before[axis], before[axis] + before[axis + 2]];
            // Letters of other sizes are only partly beside each other.
            let beside = end.min(below) - start.max(above);
            if beside < (end - start).min(below - above) / 2.0 || beside <= 0.0 {
                starts.push(at);
            }
        }
        starts.dedup();
        starts
    }

    /// The first or last line in something, or all of it if it has no text.
    fn edge_line(&self, key: Key, is_last: bool) -> Option<[f32; 4]> {
        let content = self.content(key);
        let text = content.text.chars().count();
        let hole =
            |at: usize| content.children.iter().find(|(place, _)| *place == at).map(|(_, child)| *child);
        let at = if is_last { text.checked_sub(1) } else { (text > 0).then_some(0) };
        match at {
            Some(at) => match hole(at) {
                Some(child) => self.edge_line(child, is_last),
                None => self.area_of(key, at, at + 1).or_else(|| self.area(key)),
            },
            None => self.area(key),
        }
    }

    /// The character of the text of something that is at a place in the window.
    pub fn character_at(&self, key: Key, x: f32, y: f32) -> Option<usize> {
        let content = self.content(key);
        let holds = |[left, top, width, height]: [f32; 4]| {
            x >= left && y >= top && x < left + width && y < top + height
        };
        let hole = content.children.iter().find(|(_, child)| self.area(*child).is_some_and(holds));
        let lines = self.lines_in(key, &content);
        let mut letters = lines.iter().flat_map(|(at, line)| *at..at + line.ends.len());
        hole.map(|(at, _)| *at)
            .or_else(|| letters.find(|at| self.area_of(key, *at, at + 1).is_some_and(holds)))
    }

    /// The place that something in a tree has in the text of what is around it.
    fn place_of(&self, surface: SurfaceId, tree: &Tree, spot: Spot) -> Option<(Key, usize)> {
        let node = tree.get(spot.id)?;
        if is_field(node) && node.children.is_empty() {
            return Some((Key::Node(surface, spot.id), spot.at as usize));
        }
        let around = Key::Node(surface, tree.parent(spot.id)?.id);
        let content = self.content(around);
        let run = content.runs.iter().find(|(_, id)| *id == spot.id).map(|(at, _)| at + spot.at as usize);
        let child = || content.children.iter().find(|(_, child)| *child == Key::Node(surface, spot.id));
        Some((around, run.or_else(|| Some(child()?.0))?))
    }

    /// Where the caret is, or the end of the selection: in the text of what, and
    /// before which character. This is only for the document with the focus.
    pub fn caret(&self) -> Option<(Key, usize)> {
        let Some(focus @ Key::Node(surface, id)) = self.focus() else { return None };
        let (tree, _) = self.found(surface, id)?;
        let place = self.place_of(surface, tree, tree.selection?[1])?;
        // What is elsewhere in the document is not of interest to a field.
        let mut around = std::iter::successors(Some(place.0), |key| self.parent(*key));
        let is_elsewhere = self.node(focus).is_some_and(is_field) && !around.any(|key| key == focus);
        (!is_elsewhere).then_some(place)
    }

    /// Where the caret is in the text of something, if it is in that.
    pub fn caret_in(&self, key: Key) -> Option<usize> {
        let Key::Node(surface, id) = key else { return None };
        let (tree, _) = self.found(surface, id)?;
        self.place_of(surface, tree, tree.selection?[1]).filter(|(own, _)| *own == key).map(|(_, at)| at)
    }

    /// Which part of the text of something is selected.
    pub fn selected_in(&self, key: Key) -> Option<(usize, usize)> {
        let Key::Node(surface, id) = key else { return None };
        let (tree, _) = self.found(surface, id)?;
        let [from, to] = tree.selection.filter(|[from, to]| from != to)?;
        if from.id == id && to.id == id {
            return Some((from.at as usize, to.at as usize));
        }
        let (mut order, mut next) = (HashMap::new(), vec![tree.root()?]);
        while let Some(node) = next.pop() {
            order.insert(node.id, order.len());
            next.extend(tree.children(node).rev());
        }
        let [start, end] = [from, to].map(|spot| Some((*order.get(&spot.id)?, spot.at as usize)));
        let (start, end) = (start?, end?);
        let content = self.content(key);
        let mut parts: Vec<(usize, usize)> = Vec::new();
        for (at, id) in &content.runs {
            let (Some(own), Some(node)) = (order.get(id), tree.get(*id)) else { continue };
            let length = node.name.chars().count();
            let first = if start.0 == *own {
                start.1
            } else if start.0 < *own {
                0
            } else {
                length
            };
            let last = if end.0 == *own {
                end.1
            } else if end.0 > *own {
                length
            } else {
                0
            };
            parts.extend((first < last).then_some((at + first, at + last)));
        }
        for (at, child) in &content.children {
            let Key::Node(_, id) = child else { continue };
            let is_in = order.get(id).is_some_and(|own| start.0 <= *own && end.0 > *own);
            parts.extend(is_in.then_some((*at, at + 1)));
        }
        Some((parts.iter().map(|part| part.0).min()?, parts.iter().map(|part| part.1).max()?))
    }

    /// The place in a document that a character of the text of something is at.
    pub fn spot(&self, key: Key, at: usize) -> Option<Spot> {
        let Key::Node(_, id) = key else { return None };
        let content = self.content(key);
        if is_field(self.node(key)?) && content.runs.is_empty() && content.children.is_empty() {
            return Some(Spot { id, at: at as u32 });
        }
        if let Some((_, Key::Node(_, child))) = content.children.iter().find(|(place, _)| *place == at) {
            return Some(Spot { id: *child, at: 0 });
        }
        let (start, run) = content.runs.iter().rev().find(|(start, _)| *start <= at)?;
        Some(Spot { id: *run, at: (at - start) as u32 })
    }

    /// Whether something is in a web page.
    pub fn is_in_page(&self, key: Key) -> bool {
        let Key::Node(surface, _) = key else { return false };
        let places = self.windows.iter().flat_map(|window| &window.surfaces);
        places.into_iter().any(|place| place.surface == surface && place.is_page)
    }

    /// The web page in a window.
    pub fn page_in(&self, window: u64) -> Option<Key> {
        let page = self.window(window)?.surfaces.iter().find(|place| place.is_page)?;
        self.top(page.surface)
    }

    /// What is at a place in the window, from something inwards.
    pub fn at(&self, from: Key, x: f32, y: f32) -> Option<Key> {
        self.at_within(from, x, y, DEEPEST)
    }

    fn at_within(&self, from: Key, x: f32, y: f32, depth: usize) -> Option<Key> {
        let holds = |key: Key| {
            let Some([left, top, width, height]) = self.area(key) else { return false };
            x >= left && y >= top && x < left + width && y < top + height
        };
        // Later ones are over those before them, and what has no place of its
        // own can still hold something that has.
        let children = if depth > 0 { self.children(from) } else { Vec::new() };
        let inside = children.into_iter().rev().find_map(|child| self.at_within(child, x, y, depth - 1));
        inside.or_else(|| holds(from).then_some(from))
    }

    /// What has the focus in the window that has it.
    pub fn focus(&self) -> Option<Key> {
        let window = self.windows.iter().find(|window| window.has_focus)?;
        let surface = window.focus?;
        let trees = self.surfaces.get(&surface)?;
        // If a frame has it, something in that does.
        let inner = trees.iter().rev().find_map(|tree| tree.focus());
        inner.map(|node| Key::Node(surface, node.id)).or_else(|| self.top(surface))
    }

    /// Takes in how a window and documents are now, and says what happened. What
    /// had the focus in between is of no interest.
    pub fn take(&mut self, updates: Updates, window: Option<Window>) -> Vec<Event> {
        let (focus, caret, selected) = (self.focus(), self.caret(), self.selection());
        let mut events = Vec::new();
        for (surface, updates) in updates {
            events.extend(self.update(surface, updates));
        }
        events.extend(window.into_iter().flat_map(|window| self.set_window(window)));
        self.tell_focus(focus, &mut events);
        let now = self.caret();
        if now != caret {
            events.extend(now.map(|(key, at)| Event::Caret(key, at)));
        }
        if self.selection() != selected {
            events.extend(now.or(caret).map(|(key, _)| Event::Selected(key)));
        }
        events
    }

    /// Notes how a window is now.
    fn set_window(&mut self, window: Window) -> Vec<Event> {
        let id = window.id;
        let new = |scene: &Self| scene.children(Key::Window(id));
        let (mut events, before) = (Vec::new(), new(self));
        let had_focus = match self.windows.iter_mut().find(|known| known.id == id) {
            Some(known) => {
                let had_focus = known.has_focus;
                if known.title != window.title {
                    events.push(Event::Renamed(Key::Window(id)));
                }
                *known = window;
                had_focus
            }
            None => {
                self.windows.push(window);
                events.push(Event::Added(Key::App, self.windows.len() - 1, Key::Window(id)));
                events.push(Event::WindowOpened(id));
                false
            }
        };
        differ(Key::Window(id), &before, &new(self), &mut events);
        let has_focus = self.window(id).is_some_and(|window| window.has_focus);
        if had_focus != has_focus {
            events.push(Event::Active(id, has_focus));
        }
        events
    }

    pub fn remove_window(&mut self, id: u64) -> Vec<Event> {
        let Some(index) = self.windows.iter().position(|window| window.id == id) else { return Vec::new() };
        self.windows.remove(index);
        vec![Event::WindowClosed(id), Event::Removed(Key::App, index, Key::Window(id))]
    }

    pub fn remove_surface(&mut self, surface: SurfaceId) {
        self.surfaces.remove(&surface);
    }

    fn tell_focus(&self, before: Option<Key>, events: &mut Vec<Event>) {
        let now = self.focus();
        if before != now {
            events.extend(before.filter(|key| self.exists(*key)).map(Event::Unfocused));
            events.extend(now.map(Event::Focused));
        }
    }

    /// Takes in how the documents of a surface are now. There is an update for
    /// each of them, and the outermost is the first.
    fn update(&mut self, surface: SurfaceId, updates: Vec<Update>) -> Vec<Event> {
        let window = self.window_of_surface(surface);
        let before = window.map(|id| self.children(Key::Window(id)));
        let mut known = self.surfaces.remove(&surface).unwrap_or_default();
        let mut events = Vec::new();
        let mut trees = Vec::new();
        for update in updates {
            let last = known.iter().position(|tree| tree.root().is_some_and(|root| root.id == update.root));
            let mut tree = last.map(|index| known.swap_remove(index)).unwrap_or_default();
            let changed: Vec<Id> = update.nodes.iter().map(|node| node.id).collect();
            let old = tree.clone();
            let is_new = update.is_whole;
            let root = Key::Node(surface, update.root);
            tree.apply(update);
            if is_new {
                events.push(Event::Loaded(root));
            } else {
                let mut texts = HashSet::new();
                for id in changed {
                    let (Some(before), Some(node)) = (old.get(id), tree.get(id)) else { continue };
                    let holder = if node.role == Role::Text { tree.parent(id) } else { Some(node) };
                    compare(surface, (&old, before), (&tree, node), &mut events);
                    if let Some(holder) = holder.filter(|holder| texts.insert(holder.id))
                        && let Some(before) = old.get(holder.id)
                    {
                        let [before, now] = [(&old, before), (&tree, holder)]
                            .map(|(tree, node)| inside(surface, tree, node, |_| true));
                        events.extend(rewritten(Key::Node(surface, holder.id), &before.text, &now.text));
                    }
                }
            }
            trees.push(tree);
        }
        untangle(&mut trees);
        self.surfaces.insert(surface, trees);
        if let Some((id, before)) = window.zip(before) {
            let mut around = Vec::new();
            differ(Key::Window(id), &before, &self.children(Key::Window(id)), &mut around);
            events.splice(0..0, around);
        }
        events
    }

    /// What is selected in the document with the focus, if anything is.
    fn selection(&self) -> Option<[Spot; 2]> {
        let Some(Key::Node(surface, id)) = self.focus() else { return None };
        self.found(surface, id)?.0.selection.filter(|[from, to]| from != to)
    }

    fn window_of_surface(&self, surface: SurfaceId) -> Option<u64> {
        let shows = |window: &&Window| window.surfaces.iter().any(|place| place.surface == surface);
        self.windows.iter().find(shows).map(|window| window.id)
    }
}

/// Documents are in at most one other, and never in themselves. A process that a
/// page has taken over may say something else, and whoever follows that would
/// never come to an end.
fn untangle(trees: &mut [Tree]) {
    let roots: Vec<Id> = trees.iter().filter_map(|tree| Some(tree.root()?.id)).collect();
    let mut seen = HashSet::new();
    for first in roots {
        if !seen.insert(first) {
            continue;
        }
        let mut next = vec![first];
        while let Some(root) = next.pop() {
            let mut own = trees.iter_mut().filter(|tree| tree.root().is_some_and(|node| node.id == root));
            if let Some(tree) = own.next() {
                tree.keep_documents(|document| {
                    let is_new = seen.insert(document);
                    if is_new {
                        next.push(document);
                    }
                    is_new
                });
            }
        }
    }
}

/// What macOS needs, where texts are things of their own.
#[cfg(any(target_os = "macos", test))]
impl Scene {
    /// Where the lines of the text of something are in the window, each with the
    /// character that it starts with.
    pub fn line_areas(&self, key: Key) -> Vec<(usize, [f32; 4])> {
        let Key::Node(surface, id) = key else { return Vec::new() };
        let places = self.window_of(key).into_iter().flat_map(|window| &window.surfaces);
        let place = places.into_iter().find(|place| place.surface == surface);
        let (Some(place), Some((tree, _))) = (place, self.found(surface, id)) else { return Vec::new() };
        let lines = self.lines_in(key, &self.content(key));
        let area = |line: &Line| self.in_window(key, place, tree.in_window(line.area));
        lines.into_iter().filter_map(|(at, line)| Some((at, area(line)?))).collect()
    }

    /// Everything directly in something, with texts as things of their own.
    pub fn parts(&self, key: Key) -> Vec<Key> {
        let Key::Node(surface, id) = key else { return self.children(key) };
        let Some((tree, node)) = self.found(surface, id) else { return Vec::new() };
        let shown = node.details.as_ref().and_then(|details| details.document);
        match shown.filter(|document| self.found(surface, *document).is_some()) {
            Some(document) => vec![Key::Node(surface, document)],
            None => tree.children(node).map(|child| Key::Node(surface, child.id)).collect(),
        }
    }

    /// Where the selection of the document with the focus starts and ends.
    pub fn selection_in(&self, surface: SurfaceId) -> Option<[Spot; 2]> {
        let trees = self.surfaces.get(&surface)?;
        trees.iter().rev().find(|tree| tree.focus().is_some()).or(trees.first())?.selection
    }
}

/// What is in something. `has` says whether a document is there.
fn inside(surface: SurfaceId, tree: &Tree, node: &Node, has: impl Fn(Id) -> bool) -> Content {
    let mut content = Content::default();
    if let Some(document) = node.details.as_ref().and_then(|details| details.document).filter(|id| has(*id)) {
        content.text.push(HOLE);
        content.children.push((0, Key::Node(surface, document)));
        return content;
    }
    let mut length = 0;
    for child in tree.children(node) {
        if child.role == Role::Text {
            content.runs.push((length, child.id));
            content.text.push_str(&child.name);
            length += child.name.chars().count();
        } else {
            content.text.push(HOLE);
            content.children.push((length, Key::Node(surface, child.id)));
            length += 1;
        }
    }
    // Fields hold what the user has typed, whatever they are made of.
    if is_field(node) && content.children.is_empty() && !node.value.is_empty() {
        (content.text, content.runs) = (node.value.clone(), Vec::new());
    }
    content
}

/// Whether the user types text into something.
pub fn is_field(node: &Node) -> bool {
    matches!(
        node.role,
        Role::TextBox
            | Role::SearchBox
            | Role::ComboBox
            | Role::SpinButton
            | Role::HtmlInputPassword
            | Role::HtmlInputDate
            | Role::HtmlInputDatetimeLocal
            | Role::HtmlInputMonth
            | Role::HtmlInputTime
            | Role::HtmlInputWeek
    )
}

/// Whether something is a part of a page that people go to directly.
pub fn is_landmark(role: Role) -> bool {
    matches!(
        role,
        Role::Banner
            | Role::Complementary
            | Role::ContentInfo
            | Role::Form
            | Role::Main
            | Role::Navigation
            | Role::Region
            | Role::Search
            | Role::DocAcknowledgments
            | Role::DocAfterword
            | Role::DocAppendix
            | Role::DocBibliography
            | Role::DocChapter
            | Role::DocConclusion
            | Role::DocCredits
            | Role::DocEndnotes
            | Role::DocEpilogue
            | Role::DocErrata
            | Role::DocForeword
            | Role::DocGlossary
            | Role::DocIndex
            | Role::DocIntroduction
            | Role::DocPagelist
            | Role::DocPart
            | Role::DocPreface
            | Role::DocPrologue
            | Role::DocToc
    )
}

/// Says what became different about something.
fn compare(surface: SurfaceId, old: (&Tree, &Node), new: (&Tree, &Node), events: &mut Vec<Event>) {
    let ((old_tree, old), (tree, node)) = (old, new);
    if node.role == Role::Text {
        return;
    }
    let key = Key::Node(surface, node.id);
    if old.name != node.name {
        events.push(Event::Renamed(key));
    }
    if old.description != node.description {
        events.push(Event::Described(key));
    }
    if old.value != node.value || old.range != node.range {
        events.push(Event::Changed(key));
    }
    if (old.checked, old.pressed) != (node.checked, node.pressed) {
        events.push(Event::Marked(key));
    }
    for state in WATCHED {
        let is_so = node.states.has(state);
        if old.states.has(state) != is_so {
            events.push(Event::Switched(key, state, is_so));
        }
    }
    if old.children != node.children {
        let others = |tree: &Tree, node: &Node| -> Vec<Key> {
            let others = tree.children(node).filter(|child| child.role != Role::Text);
            others.map(|child| Key::Node(surface, child.id)).collect()
        };
        differ(key, &others(old_tree, old), &others(tree, node), events);
    }
}

/// Says which part of a text changed, without what is the same around it.
fn rewritten(key: Key, old: &str, new: &str) -> Option<Event> {
    if old == new {
        return None;
    }
    let same = |(old, new): &(char, char)| old == new;
    let start = old.chars().zip(new.chars()).take_while(same).count();
    let [old, new] = [old, new].map(|text| text.chars().skip(start).collect::<Vec<char>>());
    let end = old.iter().rev().zip(new.iter().rev()).take_while(|(old, new)| old == new).count();
    let [old, new] = [old, new].map(|text| text[..text.len() - end].iter().collect());
    Some(Event::Rewritten { key, at: start, old, new })
}

/// Says which children came and went.
fn differ(parent: Key, old: &[Key], new: &[Key], events: &mut Vec<Event>) {
    // Usually most of them stay.
    let same = old.iter().zip(new).take_while(|(old, new)| old == new).count();
    let (old, new) = (&old[same..], &new[same..]);
    let end = old.iter().rev().zip(new.iter().rev()).take_while(|(old, new)| old == new).count();
    let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);
    for (index, key) in old.iter().enumerate().rev() {
        events.push(Event::Removed(parent, same + index, *key));
    }
    for (index, key) in new.iter().enumerate() {
        events.push(Event::Added(parent, same + index, *key));
    }
}

/// Whether something is checked, or pressed.
pub fn is_on(node: &Node) -> bool {
    node.checked.or(node.pressed) == Some(Mark::On)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_engine::Page;
    use spook_engine::accessibility::Details;

    fn window(surfaces: &[SurfaceId]) -> Window {
        let place =
            |surface: &SurfaceId| Place { surface: *surface, corner: [10.0, 50.0], zoom: 2.0, is_page: true };
        Window {
            id: 1,
            has_focus: true,
            size: [800.0, 600.0],
            surfaces: surfaces.iter().map(place).collect(),
            focus: surfaces.last().copied(),
            ..Window::default()
        }
    }

    fn page(html: &str) -> Page {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(html, None);
        page
    }

    fn find(scene: &Scene, role: Role) -> Key {
        let is_it = |key: &Key| scene.node(*key).is_some_and(|node| node.role == role);
        scene.all().into_iter().find(is_it).expect("nothing has that role")
    }

    #[test]
    fn windows_hold_documents() {
        let mut scene = Scene::default();
        let mut page = page("<style>*{margin:0}</style><p>Go <a href=x>there</a> now</p><button>b</button>");
        scene.take(vec![(7, page.read_accessible())], None);
        let events = scene.take(Vec::new(), Some(window(&[7])));
        assert!(events.contains(&Event::WindowOpened(1)) && events.contains(&Event::Active(1, true)));

        let paragraph = find(&scene, Role::Paragraph);
        let content = scene.content(paragraph);
        assert_eq!(content.text, format!("Go {HOLE} now"));
        assert_eq!(content.children, [(3, find(&scene, Role::Link))]);
        let document = scene.parent(paragraph).unwrap();
        assert_eq!(scene.parent(document), Some(Key::Window(1)));
        assert_eq!(scene.index(find(&scene, Role::Button)), Some(1));
        // The page is at a corner of its own and twice as large.
        let [x, y, ..] = scene.area(paragraph).unwrap();
        assert_eq!([x, y], [10.0, 50.0]);
        assert_eq!(scene.at(Key::Window(1), 11.0, 51.0), Some(paragraph));
    }

    #[test]
    fn frames_are_in_their_elements() {
        let mut scene = Scene::default();
        let mut page = page("<p>a</p><iframe srcdoc='<button>b</button>'></iframe>");
        scene.take(Vec::new(), Some(window(&[7])));
        scene.take(vec![(7, page.read_accessible())], None);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let is_button =
            |scene: &Scene, key: Key| scene.node(key).is_some_and(|node| node.role == Role::Button);
        while !scene.all().iter().any(|key| is_button(&scene, *key)) && std::time::Instant::now() < end {
            page.poll();
            scene.take(vec![(7, page.read_accessible())], None);
        }
        let button = find(&scene, Role::Button);
        let document = scene.parent(button).unwrap();
        let frame = scene.parent(document).unwrap();
        assert_eq!(scene.node(frame).unwrap().role, Role::HtmlIframe);
        assert_eq!(scene.document_of(frame), scene.children(Key::Window(1)).first().copied());
        // What is in the frame counts from its corner.
        assert!(scene.area(button).unwrap()[1] > scene.area(frame).unwrap()[1]);
        assert_eq!(scene.children(Key::Window(1)).len(), 1);
    }

    #[test]
    fn documents_that_hold_each_other_come_to_an_end() {
        let id = |node| Id { node, part: 0 };
        let mut page = page("<p>a</p>");
        let some = page.read_accessible().swap_remove(0).nodes.swap_remove(0);
        let shows = |own: u64, other: u64| {
            let details = Details { document: Some(id(other)), ..Details::default() };
            let node = Node {
                id: id(own),
                children: Vec::new(),
                area: Some([0.0, 0.0, 9.0, 9.0]),
                details: Some(details.into()),
                ..some.clone()
            };
            Update {
                root: id(own),
                is_whole: true,
                nodes: vec![node],
                gone: Vec::new(),
                focus: None,
                selection: None,
                scroll: [0.0; 2],
            }
        };
        let mut scene = Scene::default();
        scene.set_window(window(&[7]));
        scene.update(7, vec![shows(1, 2), shows(2, 1), shows(3, 4), shows(4, 3), shows(5, 5)]);
        assert_eq!(scene.all().len(), 4);
        assert_eq!(scene.at(Key::Window(1), 11.0, 51.0), Some(Key::Node(7, id(2))));
        for own in 1..6 {
            assert_eq!(scene.area(Key::Node(7, id(own))).is_some(), own < 3, "{own}");
        }
    }

    #[test]
    fn changes_become_events() {
        let mut scene = Scene::default();
        let mut page =
            page("<ul id=l><li>a<li>b</ul><button id=b aria-expanded=false>c</button><p id=p>d</p>");
        scene.take(Vec::new(), Some(window(&[7])));
        let events = scene.take(vec![(7, page.read_accessible())], None);
        assert!(matches!(
            events[..],
            [Event::Added(Key::Window(1), 0, _), Event::Loaded(_), Event::Focused(_)]
        ));

        let run = "l.lastChild.remove(); b.ariaExpanded = true; b.focus(); p.firstChild.data = 'e'; ''";
        page.evaluate(run).unwrap();
        let events = scene.take(vec![(7, page.read_accessible())], None);
        let [list, button, text] = [Role::List, Role::Button, Role::Paragraph].map(|role| find(&scene, role));
        assert!(events.iter().any(|event| matches!(event, Event::Removed(from, 1, _) if *from == list)));
        assert!(events.contains(&Event::Switched(button, State::Expanded, true)));
        let changed = Event::Rewritten { key: text, at: 0, old: "d".to_owned(), new: "e".to_owned() };
        assert!(events.contains(&changed));
        assert_eq!(events.last(), Some(&Event::Focused(button)));
        assert_eq!(scene.focus(), Some(button));
        assert!(scene.take(vec![(7, page.read_accessible())], None).is_empty());
    }

    #[test]
    fn texts_have_lines_and_a_caret() {
        let mut scene = Scene::default();
        let mut page = page(
            "<style>*{margin:0}</style><p id=p>\n one<br><b id=b>two</b> <a href=x>three</a></p>\
             <div contenteditable role=textbox id=e>four</div><div style='height:2000px'>",
        );
        scene.take(vec![(7, page.read_accessible())], Some(window(&[7])));
        let paragraph = find(&scene, Role::Paragraph);
        assert_eq!(scene.content(paragraph).text, format!("one\ntwo {HOLE}"));
        assert_eq!(scene.line_starts(paragraph), [0, 4]);
        let [x, y, width, height] = scene.area_of(paragraph, 4, 5).unwrap();
        assert!(x == 10.0 && y > 60.0 && width > 0.0 && height > 20.0);
        assert_eq!(scene.character_at(paragraph, x + 1.0, y + 1.0), Some(4));

        let select = "getSelection().setBaseAndExtent(p.firstChild, 3, b.firstChild, 2); ''";
        page.evaluate(select).unwrap();
        let events = scene.take(vec![(7, page.read_accessible())], None);
        assert_eq!(events, [Event::Caret(paragraph, 6), Event::Selected(paragraph)]);
        assert_eq!(scene.selected_in(paragraph), Some((1, 6)));

        let editor = find(&scene, Role::TextBox);
        let spot = scene.spot(editor, 2).unwrap();
        page.select_accessible([spot; 2]);
        let events = scene.take(vec![(7, page.read_accessible())], None);
        assert!(events.contains(&Event::Focused(editor)) && events.contains(&Event::Caret(editor, 2)));
        assert_eq!(scene.selected_in(editor), None);

        // Scrolling changes no node.
        page.scroll_to(100.0);
        let updates = page.read_accessible();
        assert!(updates[0].nodes.is_empty());
        scene.take(vec![(7, updates)], None);
        assert_eq!(scene.area_of(paragraph, 4, 5).unwrap()[1], y - 200.0);
    }
}
