//! All windows as screen readers find them: the documents of the interface and
//! the web pages in it, put together.

use spook_engine::accessibility::{Id, Mark, Node, Role, State, Tree, Update};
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
    fn top(&self, surface: SurfaceId) -> Option<Key> {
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
        let [mut x, mut y, width, height] = self.node(key)?.area?;
        // Documents in others count from their own corner.
        let mut inner = self.document_of(key)?;
        while Some(inner) != self.top(surface) {
            let around = self.parent(inner)?;
            let [left, top, ..] = self.node(around)?.area?;
            (x, y, inner) = (x + left, y + top, self.document_of(around)?);
        }
        let [left, top] = place.corner;
        let zoom = place.zoom;
        Some([left + x * zoom, top + y * zoom, width * zoom, height * zoom])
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

    /// Notes how a window is now.
    pub fn set_window(&mut self, window: Window) -> Vec<Event> {
        let focus = self.focus();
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
        self.tell_focus(focus, &mut events);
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
    pub fn update(&mut self, surface: SurfaceId, updates: Vec<Update>) -> Vec<Event> {
        let focus = self.focus();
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
        self.tell_focus(focus, &mut events);
        events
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
        scene.update(7, page.read_accessible());
        let events = scene.set_window(window(&[7]));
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
        scene.set_window(window(&[7]));
        scene.update(7, page.read_accessible());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let is_button =
            |scene: &Scene, key: Key| scene.node(key).is_some_and(|node| node.role == Role::Button);
        while !scene.all().iter().any(|key| is_button(&scene, *key)) && std::time::Instant::now() < end {
            page.poll();
            scene.update(7, page.read_accessible());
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
            Update { root: id(own), is_whole: true, nodes: vec![node], gone: Vec::new(), focus: None }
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
        scene.set_window(window(&[7]));
        let events = scene.update(7, page.read_accessible());
        assert!(matches!(
            events[..],
            [Event::Added(Key::Window(1), 0, _), Event::Loaded(_), Event::Focused(_)]
        ));

        let run = "l.lastChild.remove(); b.ariaExpanded = true; b.focus(); p.firstChild.data = 'e'; ''";
        page.evaluate(run).unwrap();
        let events = scene.update(7, page.read_accessible());
        let [list, button, text] = [Role::List, Role::Button, Role::Paragraph].map(|role| find(&scene, role));
        assert!(events.iter().any(|event| matches!(event, Event::Removed(from, 1, _) if *from == list)));
        assert!(events.contains(&Event::Switched(button, State::Expanded, true)));
        let changed = Event::Rewritten { key: text, at: 0, old: "d".to_owned(), new: "e".to_owned() };
        assert!(events.contains(&changed));
        assert_eq!(events.last(), Some(&Event::Focused(button)));
        assert_eq!(scene.focus(), Some(button));
        assert!(scene.update(7, page.read_accessible()).is_empty());
    }
}
