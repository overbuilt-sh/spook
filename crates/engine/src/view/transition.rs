//! View transitions within a document and between two. Old states are kept as pixels, and new
//! ones are drawn live in the tree above the page:
//! <https://drafts.csswg.org/css-view-transitions-1/>
//!
//! Known gap: the tree does not find filters, masks and clip paths that its
//! styles refer to by the id of an element of the page.

use super::*;
use crate::geometry::invert;
use spook_animation::PlayState;
use spook_css::filter::BlendMode;
use spook_css::scheme::canvas;
use spook_css::{Color, Overflow, PseudoElement, ViewBox, ViewGroup};
use spook_graphics::{Rasterizer, Snapshot};

/// How many pixels the old pictures of all elements have at most, which is 64
/// MiB. The viewport as it was, which goes away sooner, has the same limit.
const MOST_PIXELS: usize = 16 << 20;
/// More elements than this do not take part.
const MOST_NAMES: usize = 1024;

/// How long the old state of another document waits for the new one:
/// <https://drafts.csswg.org/css-view-transitions-2/#setup-cross-document-view-transition>
const LONGEST_WAIT: Duration = Duration::from_secs(4);

type Parts = Vec<(PseudoElement, Rc<ComputedStyle>)>;

pub(super) struct Transition {
    root: NodeId,
    viewport: Viewport,
    /// What shows until the new state is there.
    held: Option<Snapshot>,
    is_active: bool,
    /// Whether something of another site is in any of the pictures.
    has_foreign: bool,
    /// Whether a new element has no box any more, so that this cannot go on.
    is_lost: bool,
    named: Vec<Captured>,
    /// The tree above the page as rules have it, without what animations do.
    parts: Parts,
}

/// The old state on its way from one document to the next.
pub(super) struct Captives {
    since: Instant,
    transition: Box<Transition>,
}

/// What takes part under one name.
struct Captured {
    index: u16,
    name: Rc<str>,
    classes: Rc<[Rc<str>]>,
    old: Option<Old>,
    new: Option<NodeId>,
}

struct Old {
    /// `None` if nothing of it shows.
    picture: Option<Snapshot>,
    /// Whether something of another site is in it.
    is_foreign: bool,
    size: [f32; 2],
    place: ViewBox,
}

/// An element with a name, as it is now.
struct Found {
    node: NodeId,
    name: Rc<str>,
    classes: Rc<[Rc<str>]>,
    size: [f32; 2],
    matrix: [f32; 6],
    place: ViewBox,
}

/// What an old or new picture in the tree shows.
enum Content<'a> {
    Old(&'a Snapshot),
    New(Vec<DisplayItem>),
}

/// The tree above the page as it is painted, and what its pictures show: by the
/// number of their element, with the size of that and whether it is cut there.
struct PictureTree<'a> {
    painting: paint::Painting,
    contents: HashMap<u64, (Option<Content<'a>>, [f32; 2], bool)>,
    has_foreign: bool,
}

pub(super) fn moved([x, y]: [f32; 2]) -> DisplayItem {
    DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, x, y])
}

fn list_of(items: Vec<DisplayItem>) -> Arc<DisplayList> {
    let mut list = DisplayList::default();
    list.items = items;
    list.finish();
    list.into()
}

impl Transition {
    /// Whether an element is only drawn in the tree above the page.
    fn is_shown_above(&self, node: NodeId) -> bool {
        self.named.iter().any(|captured| captured.new == Some(node))
    }
}

impl View {
    fn with_transition<T>(&self, run: impl FnOnce(&mut Transition) -> T) -> Option<T> {
        let mut transition = self.transition.take()?;
        let result = run(&mut transition);
        self.transition.set(Some(transition));
        Some(result)
    }

    /// Where the box of an element is in the window: its size, and the way there
    /// from its corner. `None` if it has no box, or several.
    fn whole_place(&self, laid: &Laid, root: NodeId, node: NodeId) -> Option<([f32; 2], [f32; 6])> {
        if node == root {
            let Viewport { width, height, .. } = self.current_viewport();
            return Some(([width, height], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        }
        let document = self.document.borrow();
        if laid.places(&document, node).len() != 1 {
            return None;
        }
        let (fragment, [a, b, c, d, e, f], link) = laid.locate(&document, node)?;
        let [x, y] = laid.movers.on_window(link, self.page_scroll());
        Some(([fragment.rect.width, fragment.rect.height], [a, b, c, d, e + x, f + y]))
    }

    /// The elements that have a name, in painting order. `None` if two of them
    /// have the same.
    fn named_elements(&self, frame: &Frame, root: NodeId) -> Option<Vec<Found>> {
        let styles = self.styles.borrow();
        let mut names = HashSet::new();
        let mut all = Vec::new();
        let named = frame.painting.named();
        let mut counts = HashMap::new();
        named.iter().for_each(|named| *counts.entry(named.node).or_insert(0) += 1);
        for node in named.iter().map(|named| named.node).filter(|node| counts[node] == 1) {
            let Some(style) = styles.map().get(&node) else { continue };
            let Some(name) = style.generated.view_name.clone() else { continue };
            let name = self.own_name(node, &name).unwrap_or(name);
            let Some((size, matrix)) = self.whole_place(&frame.laid, root, node) else { continue };
            if !names.insert(name.clone()) {
                return None;
            }
            if all.len() == MOST_NAMES {
                break;
            }
            let classes = style.generated.view_classes.clone().unwrap_or_else(|| Rc::from([]));
            let place = ViewBox::new(size, matrix, style);
            all.push(Found { node, name, classes, size, matrix, place });
        }
        Some(all)
    }

    /// The name of an element that leaves it to the browser. It is the same in both
    /// states: <https://drafts.csswg.org/css-view-transitions-2/#auto-vt-name>
    fn own_name(&self, node: NodeId, name: &str) -> Option<Rc<str>> {
        let is_auto = name.eq_ignore_ascii_case("auto");
        if !is_auto && !name.eq_ignore_ascii_case("match-element") {
            return None;
        }
        let document = self.document.borrow();
        // An id in a shadow tree only means something there.
        let is_in_page = || document.ancestors(node).last() == Some(self.root);
        let id = document.element(node).and_then(|element| element.attr("id"));
        let id = id.filter(|id| is_auto && !id.is_empty() && is_in_page());
        let name = match id {
            Some(id) => format!("-ua-id-{id}"),
            None => format!("-ua-element-{}", node.to_bits()),
        };
        Some(name.into())
    }

    /// Draws an element by itself, from the corner of its box, or all of the page
    /// as the window shows it. Those that `is_apart` is true for are not in it.
    fn alone(
        &self,
        frame: &Frame,
        root: NodeId,
        node: NodeId,
        is_apart: &dyn Fn(NodeId) -> bool,
    ) -> Vec<DisplayItem> {
        let painting = &frame.painting;
        let is_apart = |other: NodeId| other != root && other != node && is_apart(other);
        let page = self.page_scroll();
        let (inside, corner, scroll) = if node == root {
            (painting.apart(None, &is_apart), page, page)
        } else {
            let own = painting.named().iter().position(|named| named.node == node);
            let Some(own) = own else { return Vec::new() };
            let named = &painting.named()[own];
            let [x, y, ..] = named.rect;
            let scroll = if named.is_pinned { [0.0; 2] } else { page };
            (painting.apart(Some(own), &is_apart), [x, y], scroll)
        };
        let mut items = Vec::with_capacity(inside.len() + 3);
        if node == root && !painting.is_clear {
            let Viewport { width, height, .. } = self.current_viewport();
            let (rect, color) = ([0.0, 0.0, width, height], painting.background);
            items.push(DisplayItem::Rect { rect, radii: Default::default(), color });
        }
        items.push(moved(corner.map(|side| -side)));
        // The window is no longer around what is fixed to it.
        items.extend(inside.into_iter().map(|item| match item {
            DisplayItem::PushFixed => moved(scroll),
            item => item,
        }));
        items.push(DisplayItem::Pop);
        items
    }

    /// Puts what documents inside of this one show in their places.
    fn with_documents(&self, items: Vec<DisplayItem>) -> Vec<DisplayItem> {
        if !self.has_embedded() {
            return items;
        }
        let mut list = DisplayList::default();
        list.items = items;
        let mut whole = Vec::new();
        self.draw_list(&list, None, &mut whole, &mut Vec::new());
        whole
    }

    /// The pixels of something that is drawn from the corner of its box, as far as
    /// they are in or near the window.
    fn pixels_of(
        &self,
        items: &[DisplayItem],
        ([width, height], matrix): ([f32; 2], [f32; 6]),
        is_window: bool,
        rasterizer: &mut Rasterizer,
        most: usize,
    ) -> Option<Snapshot> {
        let window = self.current_viewport();
        let whole = [0.0, 0.0, width, height];
        let near = invert(matrix).filter(|_| !is_window).map(|[a, b, c, d, e, f]| {
            let [x, y] = [window.width / 2.0, window.height / 2.0];
            let corners = [[-x, -y], [3.0 * x, -y], [-x, 3.0 * y], [3.0 * x, 3.0 * y]];
            let corners = corners.map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
            let side = |axis: usize, pick: fn(f32, f32) -> f32| {
                corners.iter().map(|corner| corner[axis]).reduce(pick).unwrap_or(0.0)
            };
            [side(0, f32::min), side(1, f32::min), side(0, f32::max), side(1, f32::max)]
        });
        let scale = self.scale.get();
        // The same pixels then show the same in both states.
        let [a, b, c, d, x, y] = matrix;
        let is_moved = [a, b, c, d] == [1.0, 0.0, 0.0, 1.0];
        let phase = [x, y].map(|side| if is_moved { (side * scale).rem_euclid(1.0) } else { 0.0 });
        // Whatever is too large gets coarser. What is far away may still come
        // into view, along with its box.
        near.into_iter().chain([whole]).find_map(|area| {
            [1.0, 0.5, 0.25, 0.125].into_iter().find_map(|quality| {
                let phase = if quality == 1.0 { phase } else { [0.0; 2] };
                Snapshot::piece(items, rasterizer, area, (scale * quality, phase), most)
            })
        })
    }

    /// Keeps the old state. Returns whether a transition can go on from that.
    pub fn capture_transition(&self) -> bool {
        self.end_transition();
        let root = {
            let document = self.document.borrow();
            document.children(self.root).find(|id| document.element(*id).is_some())
        };
        let Some(root) = root else { return false };
        let frame = self.frame();
        let viewport = self.current_viewport();
        let Some(found) = self.named_elements(&frame, root) else { return false };
        let (list, background) = (&frame.painting.list, frame.painting.background);
        let list = if self.has_embedded() { self.drawing() } else { list.clone() };
        let is_mark = |item: &DisplayItem| matches!(item, DisplayItem::Embedded(..));
        let mut has_foreign = list.items.iter().any(is_mark);
        let mut rasterizer = Rasterizer::new(self.fonts.glyphs());
        let size = [viewport.width, viewport.height];
        let scene = spook_graphics::Scene::new(list, background, self.page_scroll());
        let held = Snapshot::capture(&scene, &mut rasterizer, size, self.scale.get());
        let Some(held) = held else { return false };
        // A page that shows what is around it would hide that.
        let is_clear = self.around.is_some() && frame.painting.is_clear;
        let nodes: HashSet<NodeId> = found.iter().map(|found| found.node).collect();
        let mut left = MOST_PIXELS;
        let mut named = Vec::with_capacity(found.len());
        for Found { node, name, classes, size, matrix, place } in found {
            let is_whole = node == root && !is_clear && nodes.len() == 1;
            let items = self.with_documents(self.alone(&frame, root, node, &|node| nodes.contains(&node)));
            let is_foreign = items.iter().any(is_mark);
            has_foreign |= is_foreign;
            let picture = if is_whole {
                Some(held.clone())
            } else {
                self.pixels_of(&items, (size, matrix), node == root, &mut rasterizer, left)
            };
            left -= picture.as_ref().map_or(0, Snapshot::pixels).min(left);
            let old = Some(Old { picture, is_foreign, size, place });
            named.push(Captured { index: 0, name, classes, old, new: None });
        }
        let held = (!is_clear).then_some(held);
        let transition = Transition {
            root,
            viewport,
            held,
            is_active: false,
            has_foreign,
            is_lost: false,
            named,
            parts: Vec::new(),
        };
        self.transition.set(Some(Box::new(transition)));
        self.surface_changed();
        true
    }

    /// Captures the old state for the document that comes next, unless that took
    /// too long already.
    pub fn capture_for_next(&self, since: Instant) -> bool {
        if since.elapsed() >= LONGEST_WAIT || !self.capture_transition() {
            return false;
        }
        let Some(mut transition) = self.transition.take() else { return false };
        for captured in &mut transition.named {
            // Another document may have an element with the same number.
            let number = captured.name.strip_prefix("-ua-element-").map(str::to_owned);
            if let Some(number) = number {
                captured.name = format!("-ua-old-element-{number}").into();
            }
        }
        self.captured.set(Some(Captives { since, transition }.into()));
        self.surface_changed();
        true
    }

    /// Goes on from what the document before this one captured.
    pub fn use_captured(&self) -> bool {
        let Some(captives) = self.captured.take() else { return false };
        let Captives { since, mut transition } = *captives;
        let root = {
            let document = self.document.borrow();
            document.children(self.root).find(|id| document.element(*id).is_some())
        };
        let Some(root) = root.filter(|_| since.elapsed() < LONGEST_WAIT) else { return false };
        self.end_transition();
        transition.root = root;
        self.transition.set(Some(transition));
        self.surface_changed();
        true
    }

    #[cfg(test)]
    pub fn activate_transition(&self) -> bool {
        let mut last = 0;
        self.show_transition(&mut |name| {
            last += u16::from(name != "root");
            Some(if name == "root" { 0 } else { last })
        })
    }

    /// Takes in the new state, and starts to go there. `index` numbers names in
    /// the way that animations know them by.
    pub fn show_transition(&self, index: &mut dyn FnMut(&str) -> Option<u16>) -> bool {
        if self.with_transition(|transition| self.take_new_state(transition, index)) != Some(true) {
            self.end_transition();
            return false;
        }
        self.surface_changed();
        self.wake_for_frame();
        true
    }

    fn take_new_state(
        &self,
        transition: &mut Transition,
        index: &mut dyn FnMut(&str) -> Option<u16>,
    ) -> bool {
        let frame = self.frame();
        if self.current_viewport() != transition.viewport {
            return false;
        }
        let Some(found) = self.named_elements(&frame, transition.root) else { return false };
        for Found { node, name, classes, .. } in found {
            match transition.named.iter_mut().find(|captured| captured.name == name) {
                Some(captured) => (captured.new, captured.classes) = (Some(node), classes),
                None => {
                    let new = Some(node);
                    transition.named.push(Captured { index: 0, name, classes, old: None, new });
                }
            }
        }
        for captured in &mut transition.named {
            let Some(index) = index(&captured.name) else { return false };
            captured.index = index;
        }
        (transition.held, transition.is_active) = (None, true);
        self.restyle_transition(&frame.laid, transition);
        !transition.is_lost
    }

    /// The styles of the tree above the page for one name, from the outside in.
    /// `None` if its new element does not show any more.
    fn group_parts(
        &self,
        laid: &Laid,
        transition: &Transition,
        captured: &Captured,
        animated: bool,
    ) -> Option<(ViewGroup, Parts)> {
        let styles = self.styles.borrow();
        let new = match captured.new {
            Some(node) => {
                let (size, matrix) = self.whole_place(laid, transition.root, node)?;
                Some(ViewBox::new(size, matrix, styles.map().get(&node)?))
            }
            None => None,
        };
        let mut group = ViewGroup::new(captured.index, &captured.name, &captured.classes);
        group.alone = transition.named.len() == 1;
        group.place_boxes(captured.old.as_ref().map(|old| &old.place), new.as_ref());
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let parts = styles.view_group(&self.document.borrow(), &group, &units, animated)?;
        Some((group, parts))
    }

    /// The style of what is around all groups, which is there without any too.
    fn layer_style(&self, animated: bool) -> Option<Rc<ComputedStyle>> {
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let group = ViewGroup::new(0, "", &[]);
        let parts = self.styles.borrow().view_group(&self.document.borrow(), &group, &units, animated)?;
        parts.into_iter().next().map(|(_, style)| style)
    }

    /// Starts, changes and ends the animations that rules ask for by now.
    fn restyle_transition(&self, laid: &Laid, transition: &mut Transition) {
        let root = transition.root;
        let engine = self.sheets.borrow_mut().engine(self.root);
        let old = std::mem::take(&mut transition.parts);
        let mut parts = Parts::new();
        let mut restyle =
            |part: PseudoElement, style: &Rc<ComputedStyle>, is_shown: bool, group: Option<&ViewGroup>| {
                let is_same =
                    |(other, known): &(PseudoElement, Rc<ComputedStyle>)| *other == part && known == style;
                if is_shown && !old.iter().any(is_same) {
                    let document = self.document.borrow();
                    let find = |name: &str| {
                        let own = group.and_then(|group| group.keyframes(name));
                        own.or_else(|| engine.view_keyframes(&document, root, name, transition.viewport))
                    };
                    let mut animations = self.motion.animations.borrow_mut();
                    animations.restyle_one((root, Some(part)), None, Some(style), false, &find);
                }
                if is_shown {
                    parts.push((part, style.clone()));
                }
            };
        let is_shown = |style: &Rc<ComputedStyle>| style.display != Display::None;
        let layer = self.layer_style(false);
        let is_root_shown = self.styles.borrow().map().get(&root).is_some_and(is_shown);
        let is_layer_shown = is_root_shown && layer.as_ref().is_some_and(is_shown);
        if let Some(layer) = &layer {
            restyle(PseudoElement::ViewTransition, layer, is_layer_shown, None);
        }
        let mut is_lost = false;
        for captured in &transition.named {
            let Some((group, own)) = self.group_parts(laid, transition, captured, false) else {
                is_lost = true;
                continue;
            };
            if !is_layer_shown {
                continue;
            }
            let mut is_around_shown = true;
            for (part, style) in own.iter().skip(1) {
                let is_shown = is_around_shown && style.display != Display::None;
                restyle(*part, style, is_shown, Some(&group));
                if matches!(part, PseudoElement::ViewGroup(_) | PseudoElement::ViewPair(_)) {
                    is_around_shown = is_shown;
                }
            }
        }
        let mut animations = self.motion.animations.borrow_mut();
        for (part, _) in old.iter().filter(|(part, _)| !parts.iter().any(|(other, _)| other == part)) {
            animations.restyle_one((root, Some(*part)), None, None, true, &|_| None);
        }
        drop(animations);
        (transition.parts, transition.is_lost) = (parts, is_lost);
    }

    /// Has the tree above the page follow style sheets and the elements in it.
    pub(super) fn follow_transition(&self) {
        let is_active = self.with_transition(|transition| transition.is_active);
        if is_active != Some(true) {
            return;
        }
        let laid = self.laid();
        self.with_transition(|transition| self.restyle_transition(&laid, transition));
    }

    /// Whether the window and the new elements still are what a transition needs.
    pub fn transition_holds(&self) -> bool {
        let viewport = self.current_viewport();
        self.with_transition(|transition| !transition.is_lost && transition.viewport == viewport)
            .unwrap_or(true)
    }

    /// What a transition has at a point of the window: the root element, which
    /// stands for all that is above the page.
    pub(super) fn transition_hit(&self, point: [f32; 2]) -> Option<NodeId> {
        let frame = self.frame();
        let is_hit = |transition: &mut Transition| {
            // Until the new state is there, all that shows is a picture.
            if !transition.is_active {
                return Some(transition.root);
            }
            let tree = self.tree(&frame, transition)?;
            let there = |_: u32, shift: &Shift| shift.get();
            let hits = &tree.painting.hits;
            hits.find(point, [0.0; 2], there, |live| live.get().transform, |_, _, _, _| Some(transition.root))
        };
        self.with_transition(is_hit)?
    }

    #[cfg(test)]
    pub fn keeps_pictures(&self) -> bool {
        self.with_transition(|_| ()).is_some()
    }

    /// Whether pictures of a transition show something of another site, which
    /// nothing in them tells any more.
    pub(super) fn keeps_foreign(&self) -> bool {
        self.with_transition(|transition| transition.has_foreign).unwrap_or(false)
    }

    /// The elements that only show in the tree above the page.
    pub(super) fn shown_above(&self) -> Vec<NodeId> {
        let above = |transition: &mut Transition| {
            let new = transition.named.iter().filter_map(|captured| captured.new);
            if transition.is_active { new.collect() } else { Vec::new() }
        };
        self.with_transition(above).unwrap_or_default()
    }

    pub fn transition_running(&self) -> bool {
        self.follow_transition();
        self.with_transition(|transition| {
            let animations = self.motion.animations.borrow();
            animations.of(transition.root).iter().any(|handle| {
                let animation = handle.borrow();
                let part = animation.target.and_then(|(_, part)| part);
                transition.parts.iter().any(|(known, _)| Some(*known) == part)
                    && matches!(
                        animation.play_state(animations.now()),
                        PlayState::Running | PlayState::Paused
                    )
            })
        })
        .unwrap_or(false)
    }

    pub fn end_transition(&self) {
        let Some(transition) = self.transition.take() else { return };
        let mut animations = self.motion.animations.borrow_mut();
        for (part, _) in &transition.parts {
            animations.restyle_one((transition.root, Some(*part)), None, None, true, &|_| None);
        }
        drop(animations);
        // Old pictures are not to stay in drawings that nobody asks for again.
        self.drawing.take();
        let mut around = self.around.as_ref().and_then(|(around, _)| around.upgrade());
        while let Some(view) = around {
            view.drawing.take();
            around = view.around.as_ref().and_then(|(around, _)| around.upgrade());
        }
        self.surface_changed();
    }

    /// The style of something in the tree above the page without its animations.
    pub(super) fn still_style(&self, node: NodeId, part: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let find = |transition: &mut Transition| {
            let mut parts = transition.parts.iter().filter(|_| transition.root == node);
            parts.find(|(other, _)| *other == part).map(|(_, style)| style.clone())
        };
        self.with_transition(find)?
    }

    pub(super) fn transition_style(&self, node: NodeId, pseudo: &str) -> Option<Rc<ComputedStyle>> {
        let is_root = {
            let document = self.document.borrow();
            document.children(self.root).find(|id| document.element(*id).is_some()) == Some(node)
        };
        if !is_root {
            return None;
        }
        // Rules may be others since the last frame.
        self.follow_transition();
        let laid = self.laid();
        if pseudo == "view-transition" {
            return self.layer_style(true);
        }
        let (kind, name) = spook_css::named_view_pseudo(&format!("::{pseudo}"))?;
        let pick = |index: u16, parts: Parts| {
            let part = match kind.as_str() {
                "view-transition-group" => PseudoElement::ViewGroup(index),
                "view-transition-image-pair" => PseudoElement::ViewPair(index),
                "view-transition-old" => PseudoElement::ViewOld(index),
                "view-transition-new" => PseudoElement::ViewNew(index),
                _ => return None,
            };
            parts.into_iter().find(|(other, _)| *other == part).map(|(_, style)| style)
        };
        let mut is_there = false;
        let shown = self.with_transition(|transition| {
            let captured = transition.named.iter().find(|captured| *captured.name == *name);
            let captured = captured.filter(|_| transition.is_active)?;
            is_there = true;
            let (_, parts) = self.group_parts(&laid, transition, captured, true)?;
            pick(captured.index, parts)
        });
        // Rules can be about it even if it is not there.
        shown.flatten().or_else(|| {
            let mut group = ViewGroup::new(0, &name, &[]);
            (group.alone, group.lacks) = (false, is_there);
            let units = |font: &_, unit| self.fonts.unit(font, unit);
            let styles = self.styles.borrow();
            pick(0, styles.view_group(&self.document.borrow(), &group, &units, false)?)
        })
    }

    /// What to draw, and the color behind that. It is the page, unless a view
    /// transition shows something else.
    pub fn shown(&self) -> (Arc<DisplayList>, Color) {
        let frame = self.frame();
        let shown = self.with_transition(|transition| {
            if transition.is_active {
                return Some(self.with_tree(&frame, transition));
            }
            let mut list = DisplayList::default();
            list.items.push(DisplayItem::PushFixed);
            transition.held.as_ref()?.draw(&mut list, 1.0);
            list.items.push(DisplayItem::Pop);
            list.finish();
            Some((list.into(), frame.painting.background))
        });
        shown.flatten().unwrap_or_else(|| (frame.painting.list.clone(), frame.painting.background))
    }

    /// The page without what takes part, and the tree of pictures above it.
    fn with_tree(&self, frame: &Frame, transition: &Transition) -> (Arc<DisplayList>, Color) {
        let root = transition.root;
        let is_above = |node| transition.is_shown_above(node);
        let (mut items, background) = if is_above(root) {
            let dark = self.styles.borrow().map().get(&root).is_some_and(|style| style.dark);
            (Vec::new(), canvas(dark)[0])
        } else {
            (frame.painting.apart(None, &is_above), frame.painting.background)
        };
        items.push(DisplayItem::PushFixed);
        self.draw_tree(frame, transition, &mut items);
        items.push(DisplayItem::Pop);
        (list_of(items), background)
    }

    /// Lays out the tree above the page like any other document. Its units are
    /// those of the window.
    fn tree<'a>(&self, frame: &Frame, transition: &'a Transition) -> Option<PictureTree<'a>> {
        let mut document = Document::new();
        let top = document.root();
        let mut add = |parent: NodeId, name: &str| {
            let node = document.create_element(name, Vec::new());
            document.append(parent, node);
            node
        };
        let page = add(top, "div");
        let mut page_style = ComputedStyle::inheriting(&ComputedStyle::default());
        page_style.display = Display::Block;
        let mut styles = vec![(page, Rc::new(page_style))];
        let layer_style = self.layer_style(true)?;
        let layer = add(page, "div");
        styles.push((layer, layer_style));
        let mut contents = HashMap::new();
        let mut has_foreign = false;
        for captured in &transition.named {
            let own = self.group_parts(&frame.laid, transition, captured, true);
            let Some((_, parts)) = own else { continue };
            let mut parent = layer;
            for (part, style) in parts.into_iter().skip(1) {
                let is_cut = style.overflow_x != Overflow::Visible;
                let (content, size, is_cut) = match (part, &captured.old, captured.new) {
                    (PseudoElement::ViewOld(_), Some(old), _) => {
                        has_foreign |= old.is_foreign;
                        (old.picture.as_ref().map(Content::Old), old.size, is_cut)
                    }
                    (PseudoElement::ViewNew(_), _, Some(node)) => {
                        let place = self.whole_place(&frame.laid, transition.root, node);
                        let Some((size, _)) = place else { continue };
                        let is_above = |node| transition.is_shown_above(node);
                        let items = self.alone(frame, transition.root, node, &is_above);
                        // The rest of the page is not part of its picture.
                        (Some(Content::New(items)), size, is_cut || node == transition.root)
                    }
                    _ => {
                        parent = add(parent, "div");
                        styles.push((parent, style));
                        continue;
                    }
                };
                let node = add(parent, "img");
                styles.push((node, style));
                contents.insert(node.to_bits(), (content, size, is_cut));
            }
        }
        let painting = self.painted_tree(&document, &StyleMap::of(styles), &|node| {
            contents.get(&node.to_bits()).map(|(_, size, _)| *size)
        });
        Some(PictureTree { painting, contents, has_foreign })
    }

    /// Draws that tree with the pictures in it.
    fn draw_tree(&self, frame: &Frame, transition: &Transition, items: &mut Vec<DisplayItem>) {
        let Some(tree) = self.tree(frame, transition) else { return };
        let has_foreign = tree.has_foreign;
        for item in &tree.painting.list.items {
            match item {
                DisplayItem::Embedded(id, area) => {
                    let Some((Some(content), size, is_cut)) = tree.contents.get(id) else { continue };
                    draw_content(content, *size, (*area, *is_cut), items);
                }
                DisplayItem::PushFixed => items.push(moved([0.0; 2])),
                // These could mislead about what other sites show, or measure it.
                DisplayItem::PushEffects(_) if has_foreign => {
                    items.push(DisplayItem::PushBlend(BlendMode::Normal));
                }
                DisplayItem::Backdrop { groups, .. } if has_foreign && !groups.is_empty() => {}
                item => items.push(item.clone()),
            }
        }
    }

    /// Draws a small document whose pictures have these sizes. Those are left as
    /// [`DisplayItem::Embedded`], with the number of their element.
    fn painted_tree(
        &self,
        document: &Document,
        styles: &StyleMap,
        size_of: &dyn Fn(NodeId) -> Option<[f32; 2]>,
    ) -> paint::Painting {
        let viewport = self.current_viewport();
        let loaded = (self.images.borrow().generation, self.scale.get());
        let painting = self.with_styles(document, Some(styles), |scene, find| {
            let find = |picture: Picture| match picture {
                Picture::Element(node) => Some(Image::Held(node.to_bits(), size_of(node)?)),
                picture => find(picture),
            };
            let sizes = |picture: Picture| find(picture).as_ref().map(Image::natural_size);
            let foreign = |node, size| scene.foreign(node, size);
            let draw = |picture: &FlowPicture| backgrounds::opacity(picture, &find, &self.fonts);
            let tree = layout(&LayoutInput {
                document,
                root: document.root(),
                styles,
                counter_styles: &self.counter_styles.borrow(),
                viewport,
                sources: Sources { shaper: &*self.fonts, pictures: &sizes, foreign: &foreign, draw: &draw },
                scrolls: None,
            });
            let movers = Tree::new(document, &tree, viewport);
            movers.place([0.0; 2], &mut Default::default());
            let decks = Decks::default();
            let source = paint::Source {
                decks: &decks,
                tree: &tree,
                movers: &movers,
                finds: None,
                selected: None,
                turning: None,
                paper: None,
                loaded,
                old: None,
                touched: None,
            };
            paint::paint(document, source, viewport, &find, &self.fonts, scene)
        });
        self.web_fonts.borrow_mut().start();
        painting
    }
}

/// Draws a picture so that a box of `size` in it fills an area.
fn draw_content(
    content: &Content,
    [across, down]: [f32; 2],
    (area, is_cut): ([f32; 4], bool),
    items: &mut Vec<DisplayItem>,
) {
    let [x, y, width, height] = area;
    if across <= 0.0 || down <= 0.0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    if is_cut {
        items.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
    }
    items.push(DisplayItem::PushTransform([width / across, 0.0, 0.0, height / down, x, y]));
    match content {
        Content::Old(picture) => items.push(picture.item()),
        Content::New(own) => items.extend_from_slice(own),
    }
    items.push(DisplayItem::Pop);
    items.extend(is_cut.then_some(DisplayItem::Pop));
}
