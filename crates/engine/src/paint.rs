//! Turns fragments into a display list, back to front.
//!
//! Painting order: <https://drafts.csswg.org/css2/zindex.html>. Boxes with
//! `z-index` and the like are painted as a unit. Within one, the blocks of a
//! page come first, then their text, then whatever is positioned.

use crate::backgrounds::{self, Areas};
use crate::border_images;
use crate::controls::{self, Editing};
use crate::deck::Decks;
use crate::find::{self, Finds};
use crate::first_paint::{self, Seen};
use crate::geometry::invert;
use crate::hits::{HitMap, Link, LinkKind, MarkerHit, Space, SpaceKind};
use crate::images::Image;
use crate::insets::{self, Spans};
use crate::scroll::{Tree, address as address_of};
use crate::selecting::{Mark, OwnLines, SELECTION, Selected, leads_to};
use crate::shapes;
use crate::turning::{Group, Groups, Turning, on_page};
use crate::view::resizing::Grip;
use spook_css::background::{Attachment, BackgroundStyle, BoxArea, Composite, MaskMode, Shadow};
use spook_css::filter::{BlendMode, Filter, colored};
use spook_css::hash::FastMap;
use spook_css::image;
use spook_css::scheme::{ColorScheme, canvas};
use spook_css::svg::SvgProperty;
use spook_css::{
    BorderStyle, Color, ComputedStyle, Display, Gauge, PARTS, PointerEvents, Position, PseudoElement,
    Viewport, WritingMode,
};
use spook_dom::{Document, NodeId};
use spook_graphics::{
    Brush, DisplayItem, DisplayList, Live, LookPart, MaskLayer, Radii, Rasterizer, Stroke, StrokeShape,
    TextRun,
};
use spook_layout::{
    Fragment, FragmentContent, LayoutTree, Painted, Picture, Rect, Segment, TextLine, TextLines,
};
use spook_svg::{Scene, Source as Origin};
use spook_text::{Clustered, Fonts, GlyphRun, ShapedText, takes_emphasis};
use std::cell::{Cell, OnceCell};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use crate::kept_parts::{Parts, Pass, Places, Setting, Touched};
use crate::laid::around;
use crate::responsive;

/// Finds a picture, if it has loaded.
pub type Pictures<'a> = &'a dyn Fn(Picture) -> Option<Image>;

pub struct Painting {
    /// What shows where nothing is painted.
    pub background: Color,
    /// Whether the page has no background, so that what is around it shows.
    pub is_clear: bool,
    pub list: Arc<DisplayList>,
    pub hits: Arc<HitMap>,
    /// What can look different without another list.
    pub groups: Groups,
    drawings: Vec<Drawing>,
    /// The controls in a `<fieldset>`, and whether each was disabled.
    fields: Vec<(NodeId, bool)>,
    named: Vec<Named>,
    parts: Parts,
    /// The elements that something shows because of their `id`.
    pub referred: HashSet<NodeId>,
}

/// Where an element with a name for view transitions is in the list. They come in
/// painting order, so those inside of others are after them.
pub struct Named {
    pub node: NodeId,
    /// The border box, where it would be without transforms.
    pub rect: [f32; 4],
    /// Whether it is fixed to the window.
    pub is_pinned: bool,
    items: Range<usize>,
    /// What only says where it goes and what it does to the page behind it, from
    /// the start of its items. Pictures of it do without.
    left_out: Vec<usize>,
}

// Keep the containing frame's viewport for caption-only redraws.
type DeckDrawing = (Rc<ComputedStyle>, Option<crate::deck::Film>);

/// Where the drawing of an outermost `<svg>` is in the list, or the controls of a
/// film or sound.
struct Drawing {
    node: NodeId,
    /// Media style and, only when the decoded film is visible, its clip
    /// radii. A redraw over a poster must not reveal the active captions.
    deck: Option<DeckDrawing>,
    area: [f32; 4],
    items: Range<usize>,
    /// What an `<svg>` shows of others.
    sources: Vec<Origin>,
    /// The address of its fragment, or 0 if this has to be drawn again each time.
    place: usize,
}

/// Whether something in there blends with what is below.
fn blends(items: &[DisplayItem]) -> bool {
    items.iter().any(|item| matches!(item, DisplayItem::PushBlend(mode) if *mode != BlendMode::Normal))
}

impl Painting {
    pub fn named(&self) -> &[Named] {
        &self.named
    }

    /// The items of one of these elements by itself, or of all the page, but
    /// without those elements in there that `is_apart` is true for.
    pub fn apart(&self, own: Option<usize>, is_apart: &dyn Fn(NodeId) -> bool) -> Vec<DisplayItem> {
        let named = own.and_then(|own| self.named.get(own));
        let all = named.map_or(0..self.list.items.len(), |named| named.items.clone());
        let left_out: &[usize] = match named {
            Some(named) => &named.left_out,
            None => &[],
        };
        let first = own.map_or(0, |own| own + 1);
        let mut inside = self.named[first..].iter().filter(|named| is_apart(named.node)).peekable();
        let (mut items, mut open) = (Vec::new(), Vec::new());
        let mut next = all.start;
        while next < all.end {
            while inside.next_if(|named| named.items.start < next || named.items.is_empty()).is_some() {}
            if let Some(other) = inside.next_if(|named| named.items.start == next) {
                next = other.items.end;
                continue;
            }
            let item = &self.list.items[next];
            let is_out = left_out.contains(&(next - all.start));
            let shows = match item {
                DisplayItem::Pop => open.pop().unwrap_or(true),
                _ => !is_out,
            };
            if item.is_push() {
                open.push(shows);
            }
            items.extend(shows.then(|| item.clone()));
            next += 1;
        }
        items
    }

    /// What a user sees of this.
    pub fn seen(&self) -> Seen {
        let drawings: Vec<_> = self.drawings.iter().map(|drawing| drawing.items.clone()).collect();
        let seen = first_paint::seen(&self.list.items, &drawings);
        if self.is_clear { seen } else { seen.max(Seen::Something) }
    }

    #[cfg(test)]
    pub fn kept_items(&self) -> usize {
        self.parts.copied
    }

    #[cfg(test)]
    pub fn count_drawings(&self) -> usize {
        self.drawings.len()
    }

    /// Whether this looks the same as another one, to check one that has parts of
    /// an older one.
    pub fn is_like(&self, other: &Self) -> bool {
        let scene = |one: &Self| spook_graphics::Scene::new(one.list.clone(), Color::WHITE, [0.0; 2]);
        let (own, mut others) = (scene(self), scene(other));
        // A film can go on between the two.
        others.moment.see_as(&own.moment);
        self.list.items.len() == other.list.items.len()
            && self.hits.is_like(&other.hits)
            && Rasterizer::default().is_same(&own, &others, [4096, 1 << 15], 1.0)
    }

    /// Which drawings show something of others that is not like that anymore, and
    /// which fields were disabled since or are not anymore.
    fn stale(
        &self,
        document: &Document,
        scene: &Scene,
        touched: Option<&Touched>,
        now: &Parts,
    ) -> [Vec<usize>; 2] {
        let is_other = |source: &Origin| match source {
            Origin::Id(from, id, found) => {
                scene.look_up(*from, id) != *found
                    || touched.is_none_or(|all| all.all || found.is_some_and(|it| all.has(document, it)))
            }
            Origin::Loaded => self.parts.loaded != now.loaded,
            Origin::Text => scene.has_highlights() || touched.is_none_or(|touched| touched.all),
        };
        let all = self.drawings.iter().enumerate();
        let drawings = all.filter(|(_, drawing)| drawing.sources.iter().any(is_other));
        let fields = self.fields.iter().enumerate();
        let fields = fields.filter(|(_, (node, was_off))| document.is_disabled(*node) != *was_off);
        [drawings.map(|(index, _)| index).collect(), fields.map(|(index, _)| index).collect()]
    }

    /// The drawings that can stay as they are wherever they are in the list, by the
    /// address of their fragment. The layout of this still has those, so none of `now`
    /// can have the address of another one.
    fn places(&self, stale: &[usize], now: &Parts) -> FastMap<usize, u32> {
        if self.parts.animated != now.animated {
            return FastMap::default();
        }
        let all = self.drawings.iter().enumerate();
        let same = all.filter(|(index, old)| old.place != 0 && stale.binary_search(index).is_err());
        same.map(|(index, old)| (old.place, index as u32)).collect()
    }

    /// Draws some `<svg>` elements again, or all, and the controls of films. Returns whether that could be
    /// done without the rest of the page.
    pub fn redraw(&mut self, scene: &Scene, nodes: Option<&[NodeId]>, decks: &Decks, fonts: &Fonts) -> bool {
        self.parts.animated = scene.document.animation_version();
        // Another thread can still be drawing the old list.
        let list = Arc::make_mut(&mut self.list);
        let mut moved = 0;
        let mut is_moved = false;
        for drawing in &mut self.drawings {
            let old =
                drawing.items.start.wrapping_add_signed(moved)..drawing.items.end.wrapping_add_signed(moved);
            drawing.items = old.clone();
            if drawing.deck.is_none() && nodes.is_some_and(|nodes| !nodes.contains(&drawing.node)) {
                continue;
            }
            let mut items = Vec::with_capacity(old.len());
            match &drawing.deck {
                Some((style, film)) => {
                    decks.draw(drawing.node, drawing.area, style, *film, fonts, &mut items);
                }
                None => {
                    scene.sources();
                    spook_svg::draw(scene, drawing.node, drawing.area, [spook_svg::IDENTITY; 2], &mut items);
                    match scene.sources() {
                        Some(sources) => drawing.sources = sources,
                        None => {
                            drawing.place = 0;
                            self.parts.clear();
                        }
                    }
                }
            }
            if blends(&items) != blends(&list.items[old.clone()]) {
                return false;
            }
            let grown = items.len() as isize - old.len() as isize;
            for named in &mut self.named {
                let Range { start, end } = named.items;
                let follow = |at: usize| if at >= old.end { at.wrapping_add_signed(grown) } else { at };
                named.items = follow(start)..follow(end);
            }
            moved += grown;
            is_moved |= items.len() != old.len();
            drawing.items = old.start..old.start + items.len();
            list.items.splice(old, items);
        }
        self.referred.extend(scene.referred());
        list.finish();
        if is_moved {
            self.parts.clear();
        }
        true
    }
}

/// What there is to paint.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub tree: &'a LayoutTree,
    pub movers: &'a Tree,
    /// What a search has found.
    pub finds: Option<&'a Finds>,
    pub selected: Option<&'a Selected>,
    /// What has changed a moment ago.
    pub turning: Option<&'a Turning>,
    pub paper: Option<Paper<'a>>,
    /// The controls of films.
    pub decks: &'a Decks,
    /// How many pictures have loaded, and how many pixels of the screen are in
    /// one of the page.
    pub loaded: (u64, f32),
    /// The one before this, some of which may stay.
    pub old: Option<&'a Painting>,
    /// What is different since then.
    pub touched: Option<&'a Touched>,
}

/// What is special about printed pages.
#[derive(Clone, Copy)]
pub struct Paper<'a> {
    /// Whose background covers the canvas if nothing on this page says so.
    pub canvas: Option<&'a Fragment>,
    /// Where the canvas is.
    pub area: Rect,
}

/// The canvas takes its background from <html>, or else from <body>:
/// <https://drafts.csswg.org/css-backgrounds/#body-background>
pub fn canvas_source<'a>(document: &Document, root: &'a Fragment) -> Option<&'a Fragment> {
    let is_body = |f: &&Fragment| f.node.and_then(|n| document.element(n)).is_some_and(|e| e.name == "body");
    let has_background = |f: &&Fragment| f.style.background_color.a > 0 || f.style.background.is_visible();
    let can_share = |body: &&Fragment| !body.style.is_contained() && !root.style.is_contained();
    let is_page = root.node.and_then(|n| document.element(n)).is_none_or(|e| e.name != "foreignObject");
    Some(root).filter(has_background).or_else(|| {
        root.children.iter().find(is_body).filter(has_background).filter(can_share).filter(|_| is_page)
    })
}

pub fn paint(
    document: &Document,
    Source { tree, movers, finds, selected, turning, paper, decks, loaded, old, touched }: Source,
    viewport: Viewport,
    pictures: Pictures,
    fonts: &Fonts,
    scene: &Scene,
) -> Painting {
    let list = DisplayList::default();
    let Some(root) = &tree.root else {
        return Painting {
            background: Color::WHITE,
            is_clear: true,
            list: list.into(),
            hits: Arc::default(),
            groups: Groups::default(),
            drawings: Vec::new(),
            fields: Vec::new(),
            named: Vec::new(),
            parts: Parts::default(),
            referred: HashSet::new(),
        };
    };
    let is_body = |f: &&Fragment| f.node.and_then(|n| document.element(n)).is_some_and(|e| e.name == "body");
    let source = canvas_source(document, root).or(paper.and_then(|paper| paper.canvas));
    let [canvas_color, _] = canvas(root.style.dark);
    let own = source.map_or(Color::TRANSPARENT, |source| source.style.background_paint());
    // On paper, there can be something behind it.
    let page_color = if paper.is_some() && source.is_some() { own } else { own.over(canvas_color) };
    let is_empty = root.style.color_scheme == ColorScheme::default()
        && root
            .children
            .iter()
            .filter(is_body)
            .filter_map(|body| body.node)
            .all(|body| document.children(body).next().is_none());
    let tops = on_top(document, root, movers);
    let editing = controls::editing(document, root, fonts);
    // Only pages that somebody looks at get painted again.
    let keeps = turning.is_some() && finds.is_none() && paper.is_none();
    let setting = Setting { viewport, scale: loaded.1, canvas: source.and_then(|source| source.node) };
    let parts = Parts::new(keeps.then_some(setting), [loaded.0, document.animation_version()]);
    let old = old.filter(|old| keeps && old.parts.setting == parts.setting);
    let stale = old.map_or_else(Default::default, |old| old.stale(document, scene, touched, &parts));
    let drawn = old.map_or_else(Default::default, |old| old.places(&stale[0], &parts));
    let (odd, waiting) = (Cell::new(0), Cell::new(0));
    let pictures = |picture: Picture| {
        let image = pictures(picture);
        let count = match &image {
            None | Some(Image::Awaited(_)) => &waiting,
            Some(image) if image.changes() => &odd,
            _ => return image,
        };
        count.set(count.get() + 1);
        image
    };
    let mut hits = HitMap::default();
    let mut list = list;
    if let Some(old) = old {
        list.items.reserve(old.list.items.len());
        hits.reserve(&old.hits);
    }
    let mut marked = selected
        .map(|selected| holders(root, &selected.shown(), selected.around.as_ref()))
        .unwrap_or_default();
    if let Some(editing) = &editing {
        // Its text moves with the caret, and was maybe not the one that the user is
        // in before.
        hold(root, &around(document, editing.node), editing.node, &mut marked);
    }
    let mut painter = Painter {
        document,
        scene,
        movers,
        turning,
        groups: Groups::default(),
        pictures: &pictures,
        viewport,
        finds,
        selected,
        canvas: source,
        canvas_area: paper.map_or(EVERYTHING, |paper| paper.area),
        shows_all: paper.is_some(),
        list,
        hits,
        parts,
        old: old.map(|old| (old, old.parts.places())),
        drawn,
        stale,
        marked,
        odd: &odd,
        waiting: &waiting,
        linked: 0,
        link_of: FastMap::default(),
        pushed: Vec::new(),
        used: None,
        kept: 0,
        space: None,
        is_turned: false,
        blends: false,
        backdrops: false,
        page_color,
        filled: false,
        outlines: Vec::new(),
        piece: None,
        drawings: Vec::new(),
        fields: Vec::new(),
        named: Vec::new(),
        decks,
        fonts,
        editing,
        insets: OnceCell::new(),
        root,
        tops: tops.iter().map(|top| std::ptr::from_ref(top.fragment)).collect(),
        gap: None,
    };
    // This is only about what is painted.
    scene.referred();
    if root.style.is_transformed() {
        // Transforms do not move the background of the page.
        painter.canvas_background();
    }
    painter.stacking_context(Placed { fragment: root, x: 0.0, y: 0.0, around: Around::default() }, &[]);
    for top in tops {
        painter.stacking_context(top, &[]);
    }
    let Painter {
        mut list, mut hits, mut parts, groups, page_color, drawings, fields, named, filled, ..
    } = painter;
    list.finish();
    hits.finish();
    parts.finish();
    let mut referred = scene.referred();
    // Those that stayed did not ask again.
    referred.extend(drawings.iter().flat_map(|drawing| &drawing.sources).filter_map(|source| match source {
        Origin::Id(_, _, found) => *found,
        _ => None,
    }));
    Painting {
        background: page_color,
        // A page of another kind would not fit to what is around it, unless there
        // is nothing in it yet.
        is_clear: (source.is_none() || filled) && (root.style.dark == viewport.dark || is_empty),
        list: list.into(),
        hits: hits.into(),
        groups,
        drawings,
        fields,
        named,
        parts,
        referred,
    }
}

/// The addresses of all fragments that have some others in them, however deep.
/// These are only in boxes of the elements in `around`, if that is known.
fn holders(
    root: &Fragment,
    others: &HashSet<*const Fragment>,
    around: Option<&HashSet<NodeId>>,
) -> HashSet<usize> {
    fn walk(
        fragment: &Fragment,
        others: &HashSet<*const Fragment>,
        around: Option<&HashSet<NodeId>>,
        found: &mut HashSet<usize>,
    ) -> bool {
        let mut has_any = false;
        let leads = |child: &&Fragment| around.is_none_or(|around| leads_to(child, around));
        for child in fragment.children.iter().filter(leads) {
            has_any |= walk(child, others, around, found) || others.contains(&std::ptr::from_ref(child));
        }
        if has_any {
            found.extend(fragment.children.address());
        }
        has_any
    }
    let mut found = HashSet::new();
    if !others.is_empty() {
        walk(root, others, around, &mut found);
    }
    found
}

/// Adds the addresses of the fragments with the boxes of a node, and of those in
/// them. `around` has the node and all that it is in.
fn hold(fragment: &Fragment, around: &HashSet<NodeId>, node: NodeId, found: &mut HashSet<usize>) -> bool {
    let mut has_any = fragment.node == Some(node);
    for child in fragment.children.iter().filter(|child| leads_to(child, around)) {
        has_any |= hold(child, around, node, found);
    }
    if has_any {
        found.extend(fragment.children.address());
    }
    has_any
}

/// Larger than any window.
const FAR: f32 = 1e5;
const EVERYTHING: Rect = Rect { x: -FAR, y: -FAR, width: 2.0 * FAR, height: 2.0 * FAR };

/// The boxes of the elements on top of the page, in the order to paint them,
/// each after its backdrop:
/// <https://drafts.csswg.org/css-position-4/#painting-top-layer>
fn on_top<'a>(document: &Document, root: &'a Fragment, movers: &Tree) -> Vec<Placed<'a>> {
    let top_layer = document.top_layer();
    let mut found: Vec<(usize, Placed<'a>)> = Vec::new();
    let mut open = if top_layer.is_empty() { Vec::new() } else { vec![(root, 0.0, 0.0, None)] };
    while let Some((fragment, x, y, mut inside)) = open.pop() {
        if movers.hides(fragment) {
            continue;
        }
        if fragment.painted() == Painted::Layer
            // Not the button of a `<select>` with its picker there.
            && fragment.style.is_on_top
            && let Some(at) = top_layer.iter().position(|top| fragment.node == Some(*top))
            // Generated content belongs to the same element.
            && inside != Some(at)
        {
            found.push((at, Placed { fragment, x, y, around: Around::default() }));
            inside = Some(at);
        }
        #[cfg(test)]
        crate::kept_parts::tests::LOOKED.set(crate::kept_parts::tests::LOOKED.get() + 1);
        // Most of a long page has none of these.
        let children = Some(&fragment.children).filter(|children| children.summary().has_layers);
        let Rect { x, y, .. } = fragment.rect.translate(x, y);
        let children = children.into_iter().flat_map(|children| children.iter().rev());
        open.extend(children.map(|child| (child, x, y, inside)));
    }
    // The sort is stable, so backdrops stay first.
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, placed)| placed).collect()
}

/// The clips and shifts that apply to content, by how it is positioned.
#[derive(Clone, Copy, Default)]
struct Around {
    flow: Option<u32>,
    absolute: Option<u32>,
    fixed: Option<u32>,
    /// Whether something other than the window contains fixed boxes.
    holds_fixed: bool,
}

impl Around {
    /// The same for what a box contains, if the clips and shifts in `flow` are
    /// those of its content.
    fn held_by(mut self, fragment: &Fragment) -> Self {
        if fragment.is_box() && fragment.style.contains_absolute() {
            self.absolute = self.flow;
            if fragment.style.contains_fixed() {
                (self.fixed, self.holds_fixed) = (self.flow, true);
            }
        }
        self
    }
}

/// The link of what is in a box, and the least and greatest offsets that it
/// scrolls by, across and down.
type Attached = (Option<u32>, [[f32; 2]; 2]);

/// A fragment and where its parent is.
#[derive(Clone, Copy)]
struct Placed<'a> {
    fragment: &'a Fragment,
    x: f32,
    y: f32,
    around: Around,
}

/// What a link is for.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    /// All of a fragment.
    Whole,
    /// The whole box as well, for what is fixed to the window in it.
    Fixed,
    Content,
    Scrolled,
    Stuck,
}

#[derive(Clone, Copy, PartialEq)]
enum Pushed {
    Link(u32),
    /// A shift that does not apply, although one around the group does it.
    Undone(u32),
}

struct Painter<'a, 's> {
    document: &'a Document,
    finds: Option<&'a Finds>,
    selected: Option<&'a Selected>,
    /// For SVG elements.
    scene: &'a Scene<'s>,
    movers: &'a Tree,
    turning: Option<&'a Turning>,
    groups: Groups,
    pictures: Pictures<'a>,
    root: &'a Fragment,
    /// The element whose background covers the whole canvas instead.
    canvas: Option<&'a Fragment>,
    canvas_area: Rect,
    /// Whether text shows that would wait for its font, as paper stays as it is.
    shows_all: bool,
    viewport: Viewport,
    list: DisplayList,
    hits: HitMap,
    parts: Parts,
    /// What was there before, and where its parts are.
    old: Option<(&'a Painting, Places)>,
    /// Which of its drawings look the same, by the address of their fragment.
    drawn: FastMap<usize, u32>,
    /// Which of its drawings and fields are out of date although their own boxes are
    /// not.
    stale: [Vec<usize>; 2],
    /// The addresses of fragments with parts of the selection or the caret.
    marked: HashSet<usize>,
    /// Counts what cannot be copied from one painting to the next.
    odd: &'a Cell<u32>,
    /// Counts pictures that are missing, or may become others once more load.
    waiting: &'a Cell<u32>,
    /// How many items there were after the last change of the links in effect.
    linked: usize,
    /// Links made so far, by the address of their fragment.
    link_of: FastMap<(*const Fragment, Part), u32>,
    /// What is in effect at the end of the display list. The first `kept` are
    /// outside of the current group and cannot be undone within it.
    pushed: Vec<Pushed>,
    kept: usize,
    /// The link that `pushed` is for.
    used: Option<u32>,
    space: Option<u32>,
    /// Whether what is painted has a transform, or is in something with one.
    is_turned: bool,
    /// Whether anything in the current group blends with it, or shows what is
    /// behind it with a filter.
    blends: bool,
    backdrops: bool,
    /// What the page is filled with at first.
    page_color: Color,
    /// Whether that is in the list instead, as part of a group.
    filled: bool,
    /// These go on top of the group they are found in, each with its clip.
    outlines: Vec<(Option<u32>, DisplayItem)>,
    /// The box that was cut last, and the piece of it that is painted.
    piece: Option<(*const Fragment, Placed<'a>)>,
    drawings: Vec<Drawing>,
    fields: Vec<(NodeId, bool)>,
    /// Elements that view transitions can take a picture of.
    named: Vec<Named>,
    decks: &'a Decks,
    fonts: &'a Fonts,
    editing: Option<Editing>,
    /// Where lines on text go whose ends are moved, once there are any.
    insets: OnceCell<Spans>,
    /// These are painted on their own, after the page.
    tops: Vec<*const Fragment>,
    /// Where the border of the next box does not show, as its legend is there.
    gap: Option<Rect>,
}

/// The box that clips and masks are placed in, when this is a part of it. Clips
/// start from the first line of a box, and masks go on from line to line:
/// <https://drafts.csswg.org/css-break/#break-decoration>
fn whole_box<'a>(placed: &Placed<'a>, pieces: &[Placed<'a>], goes_on: bool) -> Areas<'a> {
    let fragment = placed.fragment;
    let border_box = fragment.rect.translate(placed.x, placed.y);
    if let Some(cut) = &fragment.cut {
        let [x, y] = cut.at;
        let Rect { width, height, .. } = cut.whole.rect;
        let border_box = Rect { x: border_box.x - x, y: border_box.y - y, width, height };
        return Areas { fragment: &cut.whole, border_box };
    }
    let Some(first) = pieces.first() else { return Areas { fragment, border_box } };
    if !goes_on {
        return Areas { fragment, border_box: first.fragment.rect.translate(first.x, first.y) };
    }
    let is_vertical = fragment.style.writing.is_vertical();
    let length =
        |piece: &Placed| if is_vertical { piece.fragment.rect.height } else { piece.fragment.rect.width };
    let before = pieces.iter().take_while(|piece| !std::ptr::eq(piece.fragment, fragment)).map(length);
    let (before, all) = (before.sum::<f32>(), pieces.iter().map(length).sum());
    let border_box = if is_vertical {
        Rect { y: border_box.y - before, height: all, ..border_box }
    } else {
        Rect { x: border_box.x - before, width: all, ..border_box }
    };
    Areas { fragment, border_box }
}

/// The part of a positioned box that the old `clip` property leaves.
fn cut(fragment: &Fragment, x: f32, y: f32) -> Option<Rect> {
    let [top, right, bottom, left] = **fragment.style.clip.as_ref()?;
    let rect = fragment.rect.translate(x, y);
    let (left, top) = (left.unwrap_or(0.0), top.unwrap_or(0.0));
    Some(Rect {
        x: rect.x + left,
        y: rect.y + top,
        width: (right.unwrap_or(rect.width) - left).max(0.0),
        height: (bottom.unwrap_or(rect.height) - top).max(0.0),
    })
}

impl<'a> Painter<'a, '_> {
    /// The children of a fragment, ready to paint.
    /// The boxes in a box, but not those in an `<svg>`, which have their place
    /// in its drawing.
    fn children(&mut self, parent: Placed<'a>) -> impl Iterator<Item = Placed<'a>> + use<'a> {
        let is_svg = parent.fragment.is_replaced() && !parent.fragment.children.is_empty();
        (!is_svg).then(|| self.content(parent)).into_iter().flatten()
    }

    fn content(&mut self, parent: Placed<'a>) -> impl Iterator<Item = Placed<'a>> + use<'a> {
        let ([x, y], around) = self.inside(parent);
        let fragment = parent.fragment;
        let mut children = &fragment.children;
        if let Some(short) = fragment.scrolling.as_ref().and_then(|s| s.abbreviated.as_ref()) {
            self.note_odd();
            let at_start = self
                .movers
                .scroller(fragment)
                .is_none_or(|index| self.movers.movers[index as usize].shift.get()[0] == 0.0);
            // Other elements that have the focus look the same.
            let is_edited = fragment.node.is_some_and(|node| {
                self.document.interaction().focused == Some(node)
                    && self.document.element(node).is_some_and(|element| {
                        let editable = element.attr("contenteditable");
                        element.is_text_control()
                            || editable.is_some_and(|value| !value.eq_ignore_ascii_case("false"))
                    })
            });
            if at_start && !is_edited {
                children = short;
            }
        }
        // A fieldset neither clips nor scrolls its legend.
        let outer = parent.around.held_by(fragment);
        children.iter().map(move |child| {
            let around = if fragment.is_legend(child) { outer } else { around };
            Placed { fragment: child, x, y, around }
        })
    }

    /// Where the children of a fragment are placed from, and what applies to them.
    fn inside(&mut self, parent: Placed<'a>) -> ([f32; 2], Around) {
        let Placed { fragment, x, y, mut around } = parent;
        if !fragment.is_picture()
            && !fragment.hides_nothing()
            && let Some(clip) = fragment.clip()
        {
            let rect = controls::text_clip(self.document, fragment, clip.rect);
            around.flow =
                Some(self.clip(fragment, Part::Content, around.flow, rect.translate(x, y), clip.radii));
        }
        // The editor positions the value and caret together.
        if let Some(scroller) = self.movers.scroller(fragment)
            && self.editing.as_ref().is_none_or(|edit| Some(edit.node) != fragment.node)
        {
            around.flow = Some(self.shift(fragment, Part::Scrolled, around.flow, scroller));
        }
        let Rect { x, y, .. } = fragment.rect.translate(x, y);
        ([x, y], around.held_by(fragment))
    }

    /// Notes that something was painted that depends on more than its fragment,
    /// such as on a picture that may not have loaded, or that goes elsewhere.
    fn note_odd(&mut self) {
        self.odd.set(self.odd.get() + 1);
    }

    /// Paints the children of a box with `run`, or copies what that made the last
    /// time.
    fn part(&mut self, parent: Placed<'a>, pass: Pass, run: impl FnOnce(&mut Self)) {
        let children = &parent.fragment.children;
        let address = children.address().filter(|_| {
            // Then all that is inside has the same links.
            self.parts.setting.is_some()
                && children.summary().is_simple
                && !parent.fragment.is_replaced()
                && parent.fragment.legend().is_none()
        });
        let Some(address) = address else { return run(self) };
        let (at, Around { flow: link, .. }) = self.inside(parent);
        if let Some((old, places)) = &self.old
            && let Some(index) = places.get(&(address, pass)).copied()
            && let Some([items, areas, drawings, fields]) =
                old.parts.find(index, at, &self.parts, &self.stale)
            && !self.marked.contains(&address)
        {
            let old = *old;
            if !items.is_empty() {
                self.use_link(link);
            }
            let start = self.list.items.len();
            let counts = [start, self.hits.count(), self.drawings.len(), self.fields.len()];
            self.parts.copy(&old.parts, index, counts);
            self.fields.extend_from_slice(&old.fields[fields]);
            self.drawings.extend(old.drawings[drawings].iter().map(|old| {
                let moved = |at: usize| at - items.start + start;
                let own = moved(old.items.start)..moved(old.items.end);
                // Films are not kept.
                Drawing {
                    node: old.node,
                    deck: None,
                    area: old.area,
                    items: own,
                    sources: old.sources.clone(),
                    place: old.place,
                }
            }));
            self.list.items.extend_from_slice(&old.list.items[items]);
            self.hits.copy(&old.hits, areas, link, self.space);
            return;
        }
        #[cfg(test)]
        if let Some((old, places)) = &self.old {
            let index = places.get(&(address, pass)).copied();
            let why = old.parts.obstacle(index, at, &self.parts, &self.stale);
            crate::kept_parts::tests::OBSTACLES.with_borrow_mut(|all| *all.entry(why).or_default() += 1);
        }
        let open = self.parts.open(
            at,
            [self.list.items.len(), self.hits.count(), self.drawings.len(), self.fields.len()],
            [self.odd.get(), self.waiting.get()],
        );
        let is_linked = self.used == link;
        run(self);
        if self.odd.get() == open.odd {
            let end = self.list.items.len();
            // The links that the first item needed are not part of this.
            let start = if is_linked || end == open.items { open.items } else { self.linked };
            let counts = [self.hits.count(), self.drawings.len(), self.fields.len()];
            self.parts.close(&open, (children, pass), start..end, counts, self.waiting.get());
        }
    }

    /// Works out which links apply to a positioned box.
    fn position(&mut self, placed: &mut Placed<'a>) {
        let Placed { fragment, x, y, around } = placed;
        around.flow = match fragment.style.position {
            Position::Absolute => around.absolute,
            Position::Fixed => around.fixed,
            Position::Sticky => {
                if let Some(sticky) = self.movers.single(fragment) {
                    around.flow = Some(self.shift(fragment, Part::Stuck, around.flow, sticky));
                }
                return;
            }
            _ => return,
        };
        if let Some(mover) = self.movers.single(fragment) {
            around.flow = Some(self.shift(fragment, Part::Stuck, around.flow, mover));
        }
        // What is transformed takes its clip along.
        if fragment.style.is_transformed() {
            return;
        }
        let Some(area) = cut(fragment, *x, *y) else { return };
        let (flow, fixed) = (around.flow, around.fixed);
        around.flow = Some(self.clip(fragment, Part::Whole, flow, area, Default::default()));
        // Unlike other clips, these also apply to what is fixed to the window.
        around.fixed = match fixed == flow {
            true => around.flow,
            false => Some(self.clip(fragment, Part::Fixed, fixed, area, Default::default())),
        };
    }

    /// Makes a clip for the content of a fragment, or for all of it. The same
    /// fragment always gets the same one.
    fn clip(
        &mut self,
        fragment: &Fragment,
        part: Part,
        parent: Option<u32>,
        rect: Rect,
        radii: Radii,
    ) -> u32 {
        self.link(fragment, part, parent, || LinkKind::Clip { rect: sides(rect), radii })
    }

    fn shift(&mut self, fragment: &Fragment, part: Part, parent: Option<u32>, mover: u32) -> u32 {
        let shift = &self.movers.movers[mover as usize].shift;
        self.link(fragment, part, parent, || LinkKind::Shift(mover, shift.clone()))
    }

    fn link(
        &mut self,
        fragment: &Fragment,
        part: Part,
        parent: Option<u32>,
        kind: impl FnOnce() -> LinkKind,
    ) -> u32 {
        let (links, space) = (&mut self.hits.links, self.space);
        *self.link_of.entry((std::ptr::from_ref(fragment), part)).or_insert_with(|| {
            links.push(Link { parent, space, kind: kind() });
            links.len() as u32 - 1
        })
    }

    /// Everything positioned that belongs to the stacking context of `placed`.
    /// `corners` gets the boxes that have some of these inside and a corner to
    /// resize them with, and which those are.
    fn layers(
        &mut self,
        placed: Placed<'a>,
        out: &mut Vec<Placed<'a>>,
        corners: &mut Vec<(Placed<'a>, Vec<*const Fragment>)>,
    ) {
        for mut child in self.children(placed) {
            let layer = child.fragment.painted() == Painted::Layer;
            if layer
                && (self.movers.hides(child.fragment)
                    || self.tops.contains(&std::ptr::from_ref(child.fragment)))
            {
                continue;
            }
            if layer {
                self.position(&mut child);
                out.push(child);
            }
            let inside = &child.fragment.children;
            if inside.summary().has_layers && !(layer && child.fragment.is_stacking_context()) {
                let first = out.len();
                self.layers(child, out, corners);
                if child.fragment.style.resizes() != [false; 2] {
                    corners.push((
                        child,
                        out[first..].iter().map(|one| std::ptr::from_ref(one.fragment)).collect(),
                    ));
                }
            }
        }
    }

    fn enter(&mut self, kind: SpaceKind, link: Option<u32>) {
        self.hits.spaces.push(Space { kind, link });
        self.space = Some(self.hits.spaces.len() as u32 - 1);
    }

    /// The link around what moves a box to its anchor, if something does.
    fn outside(&self, placed: &Placed<'a>) -> Option<u32> {
        let flow = placed.around.flow;
        let Some(own) = self.movers.single(placed.fragment) else { return flow };
        let mut next = flow;
        while let Some(link) = next.map(|index| &self.hits.links[index as usize]) {
            if matches!(link.kind, LinkKind::Shift(mover, _) if mover == own) {
                return link.parent;
            }
            next = link.parent;
        }
        flow
    }

    /// `pieces` has all the parts of the same box, if it is in several lines.
    fn stacking_context(&mut self, placed: Placed<'a>, pieces: &[Placed<'a>]) {
        let style = &placed.fragment.style;
        let is_pinned = style.position == Position::Fixed && !placed.around.holds_fixed;
        let outer = if is_pinned { self.outside(&placed) } else { placed.around.flow };
        self.use_link(outer);
        let pushed = self.pushed.len();
        let start = self.list.items.len();
        let space = self.space;
        let mut backdrop = None;
        let first_named = self.named.len();
        let named = self.name(&placed, start, is_pinned);
        let mut left_out = Vec::new();
        if is_pinned {
            self.enter(SpaceKind::Fixed, outer);
            self.list.items.push(DisplayItem::PushFixed);
            // That undoes all that is around it.
            self.use_link(placed.around.flow);
            left_out.extend(0..self.list.items.len() - start);
        }
        // This one is part of the group around it.
        if style.blend_mode != BlendMode::Normal {
            self.blends = true;
            left_out.push(self.list.items.len() - start);
            self.list.items.push(DisplayItem::PushBlend(style.blend_mode));
        }
        let rect = placed.fragment.rect.translate(placed.x, placed.y);
        let transform = self.movers.transform(placed.fragment);
        let live = self.live(placed.fragment, rect, transform);
        // It may well be turned later without another list.
        let transform = transform
            .filter(|_| style.is_transformed() || live.is_some() || placed.fragment.depth().is_some());
        if let Some(live) = &live {
            self.list.items.push(DisplayItem::PushLive(LookPart::Opacity, live.clone()));
        } else if style.opacity < 1.0 {
            self.list.items.push(DisplayItem::PushOpacity(style.opacity));
        }
        if let Some(transform) = transform {
            let transform = on_page(transform, [rect.x, rect.y]);
            let around = self.space;
            left_out.push(self.list.items.len() - start);
            if let Some(live) = &live {
                self.enter(SpaceKind::Live { around, live: live.clone() }, placed.around.flow);
                self.list.items.push(DisplayItem::PushLive(LookPart::Transform, live.clone()));
            } else if let Some(inverse) = invert(transform) {
                self.enter(SpaceKind::Transformed { around, inverse }, placed.around.flow);
                self.list.items.push(DisplayItem::PushTransform(transform));
            } else {
                self.list.items.truncate(start);
                self.drawings.retain(|drawing| drawing.items.end <= start);
                self.named.truncate(first_named + usize::from(named.is_some()));
                self.space = space;
                self.pushed.truncate(pushed);
                self.used = outer;
                return;
            }
            if matches!(style.position, Position::Absolute | Position::Fixed)
                && let Some(area) = cut(placed.fragment, placed.x, placed.y)
            {
                let rect = sides(area);
                let region = crate::hits::Region::Rect(rect, Default::default());
                self.enter(SpaceKind::Clipped { around: self.space, region }, placed.around.flow);
                self.list.items.push(DisplayItem::PushClip { rect, radii: Default::default() });
            }
        }
        let is_turned = self.is_turned;
        self.is_turned |= transform.is_some() && style.is_transformed();
        // Where references to other elements are from.
        let origin = placed.fragment.node.unwrap_or(self.scene.document.root());
        if let Some(clip) = &style.clip_path {
            let areas = whole_box(&placed, pieces, false);
            if let Some((items, region)) = shapes::clip(self.scene, origin, clip, &areas) {
                self.enter(SpaceKind::Clipped { around: self.space, region }, placed.around.flow);
                self.list.items.extend(items);
            }
        }
        if let Some(mask) = style.mask.as_ref().filter(|mask| mask.is_visible()) {
            let layers = self.masks(origin, mask, whole_box(&placed, pieces, true));
            self.list.items.push(DisplayItem::PushMask(layers.into()));
        }
        let usable = |filters: &Arc<[Filter<f32>]>| {
            // Those made of elements need more than a list.
            !filters.iter().any(|filter| matches!(filter, Filter::Reference(_)))
        };
        if let Some(filters) = &style.backdrop_filters
            && style.visible
            && !std::ptr::eq(placed.fragment, self.root)
        {
            let border_box = placed.fragment.rect.translate(placed.x, placed.y);
            let radii = Areas { fragment: placed.fragment, border_box }.radii(BoxArea::Border);
            self.backdrops = true;
            let own = self.list.items.len() - start;
            let rect = sides(border_box);
            let mut groups = Vec::new();
            if !usable(filters) {
                spook_svg::push_filters(self.scene, origin, filters, style.color, (rect, false), &mut groups);
            }
            let filters = colored(filters, style.color);
            if usable(&filters) || !groups.is_empty() {
                let groups = groups.into();
                backdrop = Some(DisplayItem::Backdrop { rect, radii, filters, groups, own });
            }
        }
        let groups = self.list.items.len() - start;
        let filtered = style.filters.as_ref().map_or(0, |filters| {
            if usable(filters) {
                self.list.items.push(match &live {
                    Some(live) => DisplayItem::PushLive(LookPart::Filters, live.clone()),
                    None => DisplayItem::PushFilters(colored(filters, style.color)),
                });
                return 1;
            }
            let rect = sides(placed.fragment.rect.translate(placed.x, placed.y));
            spook_svg::push_filters(
                self.scene,
                origin,
                filters,
                style.color,
                (rect, false),
                &mut self.list.items,
            )
        });
        if backdrop.is_some() {
            left_out.push(self.list.items.len() - start);
        }
        self.list.items.extend(backdrop);
        let groups = groups + filtered;
        let inside = self.list.items.len();
        let blends = std::mem::take(&mut self.blends);
        let backdrops = std::mem::take(&mut self.backdrops);
        // Whatever happens to the page happens to its background too.
        let is_page = std::ptr::eq(placed.fragment, self.root) && !style.is_transformed();
        if is_page {
            if groups > 0 {
                let color = self.fill_page();
                self.list.items.extend(color);
            }
            self.canvas_background();
        }
        let outlines = std::mem::take(&mut self.outlines);
        let kept = std::mem::replace(&mut self.kept, self.pushed.len());

        let (mut layers, mut corners) = (Vec::new(), Vec::new());
        self.layers(placed, &mut layers, &mut corners);
        let z = |placed: &Placed| placed.fragment.style.z_index.unwrap_or(0);
        // The sort is stable, so equals stay in tree order.
        layers.sort_by_key(z);
        let is_away = placed.fragment.is_away();
        let mut behind = 0;
        if style.keeps_depth() {
            // How close something is comes first. Tiny differences are errors.
            let steps = |depth: f32| (depth * 64.0).round() as i64;
            let own = placed.fragment.depth().map_or(0, steps);
            let of = |layer: &Placed| layer.fragment.depth().map_or(own, steps);
            layers.sort_by_key(of);
            behind = layers.partition_point(|layer| of(layer) < own);
            self.paint_layers(&layers[..behind], &[]);
        }
        let layers = &layers[behind..];
        let below = layers.iter().take_while(|layer| z(layer) < 0).count();
        if !is_away {
            self.decorate(placed);
        }
        self.paint_layers(&layers[..below], &[]);
        if !is_away {
            self.blocks(placed);
            self.floats(placed);
            self.inlines(placed);
            self.paint_outlines();
        }
        // Each corner comes right after the last of what may cover it.
        let layers = &layers[below..];
        let corners: Vec<_> = (corners.into_iter().filter(|_| !is_away))
            .map(|(corner, inside)| {
                let last =
                    layers.iter().rposition(|layer| inside.contains(&std::ptr::from_ref(layer.fragment)));
                (last.map_or(0, |last| last + 1), corner)
            })
            .collect();
        self.corners_at(0, &corners);
        self.paint_layers(layers, &corners);
        if !is_away {
            self.grip(placed);
        }
        self.outlines = outlines;

        self.pop_links(self.kept);
        self.pushed.truncate(pushed);
        self.used = outer;
        self.kept = kept;
        // Blending only sees what is in the same group.
        let mut isolates = std::mem::replace(&mut self.blends, blends);
        if style.is_backdrop_root() {
            isolates |= std::mem::replace(&mut self.backdrops, backdrops);
        } else {
            self.backdrops |= backdrops;
        }
        if isolates {
            let color = (is_page && groups == 0).then(|| self.fill_page()).flatten();
            let push = std::iter::once(DisplayItem::PushBlend(BlendMode::Normal));
            let before = self.list.items.len();
            self.list.items.splice(inside..inside, push.chain(color));
            let added = self.list.items.len() - before;
            self.parts.shift(inside, added);
            for Drawing { items, .. } in
                self.drawings.iter_mut().rev().take_while(|d| d.items.start >= inside)
            {
                *items = items.start + added..items.end + added;
            }
            for Named { items, .. } in &mut self.named[first_named + usize::from(named.is_some())..] {
                *items = items.start + added..items.end + added;
            }
            self.list.items.push(DisplayItem::Pop);
        }
        (self.space, self.is_turned) = (space, is_turned);
        self.list.items.extend((0..groups).map(|_| DisplayItem::Pop));
        if let Some(named) = named.and_then(|index| self.named.get_mut(index)) {
            (named.items, named.left_out) = (start..self.list.items.len(), left_out);
        }
    }

    /// Notes an element that view transitions can take a picture of, before any
    /// that are inside of it. Returns which one it is.
    fn name(&mut self, placed: &Placed<'a>, start: usize, is_pinned: bool) -> Option<usize> {
        let Placed { fragment, x, y, .. } = placed;
        let style = &fragment.style;
        // Generated content belongs to the same element.
        let node = fragment.node.filter(|_| style.generated.view_name.is_some() && !style.is_part)?;
        let rect = sides(fragment.rect.translate(*x, *y));
        self.named.push(Named { node, rect, is_pinned, items: start..start, left_out: Vec::new() });
        Some(self.named.len() - 1)
    }

    /// The look of a box, if that changes often.
    fn live(&mut self, fragment: &Fragment, rect: Rect, transform: Option<[f32; 6]>) -> Option<Arc<Live>> {
        let (turning, node) = (self.turning?, fragment.node?);
        let own = self.scene.styles.get(&node).filter(|_| !std::ptr::eq(fragment, self.root))?;
        // Generated content belongs to the same element.
        let is_it = |style: &Rc<ComputedStyle>| Rc::ptr_eq(style, &fragment.style);
        let part = |part: &&PseudoElement| own.parts.as_deref()?.get(**part).filter(|style| is_it(style));
        let part = if is_it(own) { None } else { Some(*PARTS.iter().find(|name| part(name).is_some())?) };
        let target = (node, part);
        if !turning.is_live(target) {
            return None;
        }
        let group = Group::new(fragment, rect, transform);
        let live = group.live.clone();
        self.groups.entry(target).or_default().push(group);
        Some(live)
    }

    /// Paints the corners that come after so many layers.
    fn corners_at(&mut self, count: usize, corners: &[(usize, Placed<'a>)]) {
        for (_, corner) in corners.iter().filter(|(after, _)| *after == count) {
            self.grip(*corner);
        }
    }

    fn paint_layers(&mut self, layers: &[Placed<'a>], corners: &[(usize, Placed<'a>)]) {
        for (index, layer) in layers.iter().enumerate() {
            if layer.fragment.is_stacking_context() {
                let is_split = layer.fragment.ends != [true; 2] && layer.fragment.cut.is_none();
                let mut pieces = Vec::new();
                if is_split
                    && (layer.fragment.style.clip_path.is_some() || layer.fragment.style.mask.is_some())
                {
                    let is_same = |other: &&Placed| other.fragment.node == layer.fragment.node;
                    pieces.extend(layers.iter().filter(is_same));
                }
                self.stacking_context(*layer, &pieces);
            } else {
                self.unit(*layer);
                self.paint_outlines();
            }
            self.corners_at(index + 1, corners);
        }
    }

    fn paint_outlines(&mut self) {
        for (clip, outline) in std::mem::take(&mut self.outlines) {
            self.use_link(clip);
            self.list.items.push(outline);
        }
    }

    /// Paints a box like a stacking context, without the layers it leaves to
    /// the real one around it.
    fn unit(&mut self, placed: Placed<'a>) {
        self.decorate(placed);
        self.blocks(placed);
        self.floats(placed);
        self.inlines(placed);
        self.low_grip(placed);
    }

    /// The same as [`Self::grip`] unless layers inside may cover that. Then it is
    /// painted with those.
    fn low_grip(&mut self, placed: Placed<'a>) {
        if !placed.fragment.children.summary().has_layers {
            self.grip(placed);
        }
    }

    /// The corner that the user can resize a box with, above what is in it.
    fn grip(&mut self, placed: Placed<'a>) {
        let Placed { fragment, x, y, around } = placed;
        // There is nothing to drag on paper.
        if self.shows_all {
            return;
        }
        let (Some(node), Some(grip)) = (fragment.node, Grip::of(self.document, fragment)) else { return };
        let (rect, style) = (fragment.rect.translate(x, y), &fragment.style);
        self.use_link(around.flow);
        self.list.items.push(grip.drawing(style, [rect.x, rect.y]));
        if !style.is_inert() && style.pointer_events != PointerEvents::None {
            let [left, top, width, height] = grip.area;
            let area = [rect.x + left, rect.y + top, width, height];
            let corner = Some(MarkerHit::Corner);
            self.hits.add(area, Radii::default(), node, corner, around.flow, self.space);
        }
    }

    /// The backgrounds and borders of blocks.
    fn blocks(&mut self, parent: Placed<'a>) {
        if !parent.fragment.children.summary().has_blocks {
            return;
        }
        self.part(parent, Pass::Blocks, |painter| {
            for child in painter.children(parent) {
                if child.fragment.painted() == Painted::Block {
                    painter.decorate(child);
                    painter.blocks(child);
                }
            }
        });
    }

    fn floats(&mut self, parent: Placed<'a>) {
        if !parent.fragment.children.summary().has_floats {
            return;
        }
        self.part(parent, Pass::Floats, |painter| {
            for child in painter.children(parent) {
                match child.fragment.painted() {
                    Painted::Block => painter.floats(child),
                    Painted::Float => painter.unit(child),
                    _ => {}
                }
            }
        });
    }

    /// The text inside blocks, and what flows with it.
    fn inlines(&mut self, parent: Placed<'a>) {
        if parent.fragment.children.is_empty() {
            return;
        }
        self.part(parent, Pass::Inlines, |painter| {
            for child in painter.children(parent) {
                match child.fragment.painted() {
                    Painted::Block => {
                        painter.inlines(child);
                        painter.low_grip(child);
                    }
                    Painted::Inline => {
                        painter.decorate(child);
                        painter.inlines(child);
                    }
                    Painted::Atomic => painter.unit(child),
                    Painted::Float | Painted::Layer => {}
                }
            }
        });
    }

    /// Fills the page with its color, if it has one, as part of what is drawn.
    fn fill_page(&mut self) -> Option<DisplayItem> {
        self.canvas?;
        let color = std::mem::replace(&mut self.page_color, Color::WHITE);
        self.filled = true;
        Some(DisplayItem::Rect { rect: sides(self.canvas_area), radii: Radii::default(), color })
    }

    /// The background of the whole page, which is placed in the root's box.
    fn canvas_background(&mut self) {
        let Some(source) = self.canvas else { return };
        // On later pages, this goes on from the first one.
        let root = Placed { fragment: self.root, x: 0.0, y: 0.0, around: Around::default() };
        let areas = whole_box(&root, &[], false);
        // Text only clips the box that it is in.
        let source = Placed { fragment: source, x: 0.0, y: 0.0, around: Around::default() };
        self.layers_of(source, &areas, Some(self.canvas_area));
    }

    /// The color and pictures behind a box.
    fn background(&mut self, placed: Placed<'a>, rect: Rect) {
        let Placed { fragment, around, .. } = placed;
        let style = &fragment.style;
        let (color, visible) = (style.background_paint(), style.background.is_visible());
        if color.a == 0 && !visible {
            return;
        }
        self.use_link(around.flow);
        let areas = Areas { fragment, border_box: rect };
        let clip = style.background.color_clip();
        let blends = visible && style.background.blends.iter().any(|mode| *mode != BlendMode::Normal);
        self.list.items.extend(blends.then_some(DisplayItem::PushBlend(BlendMode::Normal)));
        if color.a > 0 {
            let local = self.attached(placed, style.background.color_attachment());
            if let Some((link, _)) = local {
                self.use_link(link);
            }
            // A border in one solid color looks the same as that color cut to
            // the border, and needs no layer. Some styles change the color.
            let styles = style.border_style;
            let is_even = [styles.top, styles.right, styles.bottom, styles.left].iter().all(|style| {
                use BorderStyle::{Groove, Inset, Outset, Ridge};
                !matches!(style, Inset | Outset | Groove | Ridge)
            });
            let is_drawn = clip.has_border() && color.a == 255 && local.is_none() && is_even;
            if is_drawn {
                self.list.items.push(border_of(&areas, color));
            }
            let clip = match clip {
                BoxArea::BorderAreaText if is_drawn => BoxArea::Text,
                clip => clip,
            };
            if !is_drawn || clip == BoxArea::Text {
                let shaped = self.push_shape(placed, &areas, clip);
                // The edges of the border are only drawn once.
                let is_plain = local.is_some() || clip.has_border();
                let clip = if shaped { BoxArea::Border } else { clip };
                let rect = local.map_or(areas.rect(clip), |(_, range)| scrolled(areas.rect(clip), range));
                let radii = if is_plain { Radii::default() } else { areas.radii(clip) };
                let rect = sides(rect);
                self.list.items.push(DisplayItem::Rect { rect, radii, color });
                self.list.items.extend(shaped.then_some(DisplayItem::Pop));
            }
        }
        if visible {
            self.layers_of(placed, &areas, None);
        }
        self.use_link(around.flow);
        self.list.items.extend(blends.then_some(DisplayItem::Pop));
    }

    /// The link of a background that moves along with what is in its box, and
    /// how far that scrolls: <https://drafts.csswg.org/css-backgrounds/#local0>
    fn attached(&mut self, placed: Placed<'a>, attachment: Attachment) -> Option<Attached> {
        let style = &placed.fragment.style;
        if attachment != Attachment::Local || !(style.overflow_x.scrolls() || style.overflow_y.scrolls()) {
            return None;
        }
        let scroller = self.movers.scroller(placed.fragment);
        let range = scroller.and_then(|index| Some(self.movers.scroller_at(index)?.range));
        Some((self.inside(placed).1.flow, range.unwrap_or_default()))
    }

    /// Shows what follows only through the letters inside a box, the border
    /// around it or both, if that is what `clip` says.
    fn push_shape(&mut self, placed: Placed<'a>, areas: &Areas, clip: BoxArea) -> bool {
        let letters = clip.has_letters().then(|| DisplayItem::PushClipText(self.letters(placed)));
        if !clip.has_border() {
            self.list.items.extend(letters);
            return clip.has_letters();
        }
        let mut items = vec![border_of(areas, Color::BLACK)];
        if let Some(letters) = letters {
            let rect = sides(areas.border_box);
            let inside = DisplayItem::Rect { rect, radii: Radii::default(), color: Color::BLACK };
            items.extend([letters, inside, DisplayItem::Pop]);
        }
        let mask = MaskLayer { items, luminance: false, composite: Composite::Add };
        self.list.items.push(DisplayItem::PushMask([mask].into()));
        true
    }

    fn letters(&self, placed: Placed<'a>) -> Arc<[TextRun]> {
        let mut runs = Vec::new();
        // A box that is cut has its text in the pieces.
        let piece = self.piece.filter(|(whole, _)| std::ptr::eq(*whole, placed.fragment));
        let Placed { fragment, x, y, .. } = piece.map_or(placed, |(_, piece)| piece);
        gather_text(fragment, x, y, self.shows_all, &mut runs);
        runs.into()
    }

    /// Draws the pictures in the background of `source`.
    fn layers_of(&mut self, source: Placed<'a>, areas: &Areas, whole: Option<Rect>) {
        let background = &source.fragment.style.background;
        for index in (0..background.images.len()).rev() {
            let Some(mut layer) = background.layer(index) else { continue };
            if layer.attachment == Attachment::Fixed {
                // This depends on transforms further out.
                self.note_odd();
            }
            let local = self.attached(source, layer.attachment).filter(|_| whole.is_none());
            if whole.is_none() {
                self.use_link(local.map_or(source.around.flow, |(link, _)| link));
            }
            let is_plain = whole.is_some() || local.is_some() || layer.clip.has_border();
            let shaped = whole.is_none() && self.push_shape(source, areas, layer.clip);
            if shaped {
                layer.clip = BoxArea::Border;
            }
            let items = &mut self.list.items;
            let blend = Some(layer.blend).filter(|mode| *mode != BlendMode::Normal);
            items.extend(blend.map(DisplayItem::PushBlend));
            let mut clip = whole.unwrap_or_else(|| areas.rect(layer.clip));
            let radii = if is_plain { Radii::default() } else { areas.radii(layer.clip) };
            // With a transform, those that are fixed scroll:
            // https://drafts.csswg.org/css-transforms-1/#transform-rendering
            let asks_for_fixed = layer.attachment == Attachment::Fixed;
            let is_fixed = asks_for_fixed && (whole.is_some() || !self.is_turned);
            let clipped = is_fixed || radii != Radii::default();
            let mut origin = areas.rect(layer.origin);
            if let Some((_, range)) = local {
                (origin, clip) = (scrolled(origin, range), scrolled(clip, range));
            }
            if clipped {
                items.push(DisplayItem::PushClip { rect: sides(clip), radii });
            }
            if is_fixed {
                let Viewport { width, height, .. } = self.viewport;
                (origin, clip) =
                    (Rect { x: 0.0, y: 0.0, width, height }, Rect { x: 0.0, y: 0.0, width, height });
                items.push(DisplayItem::PushFixed);
            }
            // What is behind the page or belongs to a part is not in the box of an element.
            let node = source
                .fragment
                .node
                .filter(|_| whole.is_none() && !is_fixed && !source.fragment.style.is_part);
            let style = &source.fragment.style;
            // That of the page follows the root, even if it comes from the `<body>`.
            let mover = whole.map_or(style, |_| &self.root.style);
            let pictures = |picture: Picture| {
                (self.pictures)(picture).map(|image| played(image, source.fragment, mover))
            };
            backgrounds::layer(&layer, style, [origin, clip], node, &pictures, items);
            items.extend(
                (0..usize::from(clipped)
                    + usize::from(is_fixed)
                    + usize::from(shaped)
                    + usize::from(blend.is_some()))
                    .map(|_| DisplayItem::Pop),
            );
        }
    }

    /// The masks of a box: <https://drafts.fxtf.org/css-masking/#masks>
    fn masks(&mut self, node: NodeId, mask: &BackgroundStyle, areas: Areas) -> Vec<MaskLayer> {
        let layers = (0..mask.images.len()).filter_map(|index| mask.layer(index));
        layers
            .map(|layer| {
                let mut items = Vec::new();
                let origin = areas.rect(layer.origin);
                let address = match layer.image {
                    image::Image::Url(address) if address.contains('#') => Some(address),
                    _ => None,
                };
                let mut luminance = layer.mode == MaskMode::Luminance;
                let is_off = address.is_some_and(|address| self.scene.is_mask_off(node, address));
                let brightness = address.filter(|_| !is_off).and_then(|address| {
                    spook_svg::mask_element(self.scene, node, address, sides(origin), &mut items)
                });
                if let Some(brightness) = brightness {
                    luminance |= brightness && layer.mode == MaskMode::MatchSource;
                } else if let Some(address) = address.filter(|address| address.starts_with('#')) {
                    // One that is missing has no effect, but nothing is left
                    // with an element that is not a mask.
                    if !is_off && self.scene.target(node, address).is_some() {
                        return MaskLayer { items, luminance, composite: layer.composite };
                    }
                    let (rect, radii) = (sides(EVERYTHING), Radii::default());
                    items.push(DisplayItem::Rect { rect, radii, color: Color::BLACK });
                } else {
                    let radii = areas.radii(layer.clip);
                    let clip = areas.rect(layer.clip);
                    items.push(DisplayItem::PushClip { rect: sides(clip), radii });
                    let style = &areas.fragment.style;
                    backgrounds::mask_layer(&layer, style, [origin, clip], self.pictures, &mut items);
                    items.push(DisplayItem::Pop);
                }
                MaskLayer { items, luminance, composite: layer.composite }
            })
            .collect()
    }

    /// Draws shadows from the lowest to the topmost. For inner shadows,
    /// `border` gives the insets from the border box to the padding edge.
    fn shadows(&mut self, areas: &Areas, radii: Radii, shadows: &[Shadow], border: Option<[f32; 4]>) {
        let current = areas.fragment.style.color;
        let inset = border.is_some();
        let edge = match border {
            Some(widths) => (sides(areas.rect(BoxArea::Padding)), radii.inset(widths)),
            None => (sides(areas.border_box), radii),
        };
        let (rect, edge_radii) = edge;
        for shadow in shadows.iter().rev().filter(|shadow| shadow.inset == inset) {
            let spread = if inset { -shadow.spread } else { shadow.spread };
            let [x, y, width, height] = grow(rect, spread);
            // Spread moves the hole, leaving the clip at the padding edge. Take
            // the full inset from the outer contour, as for a thicker border.
            let corners = match border {
                Some(widths) if shadow.spread > 0.0 => radii.inset(widths.map(|w| w + shadow.spread)),
                _ => edge_radii.grown([spread; 4], [rect[2], rect[3]]),
            };
            let shape = ([x + shadow.offset[0], y + shadow.offset[1], width, height], corners);
            let (color, blur) = (shadow.color.unwrap_or(current), shadow.blur);
            self.list.items.push(DisplayItem::Shadow { shape, edge, color, blur, inset });
        }
    }

    fn pop_links(&mut self, count: usize) {
        while self.pushed.len() > count {
            self.pushed.pop();
            self.list.items.push(DisplayItem::Pop);
        }
    }

    /// Makes sure that exactly `link` and those around it are in effect.
    fn use_link(&mut self, link: Option<u32>) {
        if self.used == link {
            return;
        }
        self.used = link;
        let around = |link: &u32| self.hits.links[*link as usize].parent;
        let mut wanted: Vec<Pushed> = std::iter::successors(link, around).map(Pushed::Link).collect();
        wanted.reverse();
        let kept = &self.pushed[..self.kept];
        if !wanted.starts_with(kept) {
            // Something in the group is not in all of the boxes around it.
            let is_undone = |link: u32| kept.contains(&Pushed::Undone(link));
            let undone = kept.iter().filter_map(|pushed| match pushed {
                Pushed::Link(link) if !wanted.contains(pushed) && !is_undone(*link) => {
                    let is_shift = matches!(self.hits.links[*link as usize].kind, LinkKind::Shift(..));
                    is_shift.then_some(Pushed::Undone(*link))
                }
                _ => None,
            });
            let missing = wanted.iter().filter(|link| !kept.contains(link));
            wanted = kept.iter().copied().chain(undone).chain(missing.copied()).collect();
        }
        let common = self.pushed.iter().zip(&wanted).take_while(|(a, b)| a == b).count();
        self.pop_links(common);
        for pushed in wanted.split_off(common) {
            let (Pushed::Link(link) | Pushed::Undone(link)) = pushed;
            self.list.items.push(match &self.hits.links[link as usize].kind {
                LinkKind::Clip { rect, radii } => DisplayItem::PushClip { rect: *rect, radii: *radii },
                LinkKind::Shift(_, shift) if matches!(pushed, Pushed::Undone(_)) => {
                    DisplayItem::PushUnshift(shift.clone())
                }
                LinkKind::Shift(_, shift) => DisplayItem::PushShift(shift.clone()),
            });
            self.pushed.push(pushed);
        }
        self.linked = self.list.items.len();
    }

    /// Draws what an element shows in place of its children.
    fn picture(&mut self, placed: Placed<'a>, content: Rect, address: Option<&str>) {
        let Placed { fragment, around, .. } = placed;
        let Some(node) = fragment.node.filter(|_| !fragment.style.skips_picture()) else { return };
        let is_svg = address.is_none() && self.scene.svg(node).is_some_and(|element| element.name == "svg");
        if address.is_none() {
            match self.document.element(node) {
                // Drawing it shows whether that can stay.
                _ if is_svg => {}
                Some(element) if element.is_html("img") => {
                    if responsive::has_choice(self.document, node, element) {
                        self.waiting.set(self.waiting.get() + 1);
                    }
                }
                _ => self.note_odd(),
            }
        }
        let area = [content.x, content.y, content.width, content.height];
        let mut film = None;
        self.use_link(around.flow);
        let items = &mut self.list.items;
        let picture = address.map_or(Picture::Element(node), |address| {
            Picture::of_style(address, fragment.style.turns_pictures())
        });
        // Nobody waits for one in there.
        let image = (!is_svg).then(|| (self.pictures)(picture)).flatten();
        let image = image.map(|image| played(image, fragment, &fragment.style));
        if let Some(image) = image {
            let object = {
                let natural = image.natural_size().zoomed(fragment.style.scale);
                backgrounds::object_area(&fragment.style, natural, content)
            };
            // Others that can be pictures only have an `overflow` for when they are not.
            let is_free = address.is_none()
                && !self.document.element(node).is_some_and(|e| e.is_html("object") || e.is_html("embed"));
            let clip = match is_free {
                true => {
                    fragment.clip().map(|clip| (sides(clip.rect.translate(placed.x, placed.y)), clip.radii))
                }
                false => {
                    let areas = Areas { fragment, border_box: fragment.rect.translate(placed.x, placed.y) };
                    Some((area, areas.radii(BoxArea::Content)))
                }
            };
            let clip = clip.filter(|([x, y, width, height], radii)| {
                let is_inside = object.x >= x - 0.01
                    && object.y >= y - 0.01
                    && object.x + object.width <= x + width + 0.01
                    && object.y + object.height <= y + height + 0.01;
                !is_inside || *radii != Radii::default()
            });
            if matches!(image, Image::Film(..)) {
                let picture = match fragment.style.object_fit {
                    // The rest of one that only shows in part is around that.
                    _ if fragment.style.object_view_box.is_some() => area,
                    spook_css::image::ObjectFit::Contain => sides(object),
                    _ => area,
                };
                let radii = clip.map_or_else(Radii::default, |(_, radii)| radii);
                film = Some(crate::deck::Film { picture, radii, viewport: self.viewport });
            }
            items.extend(clip.map(|(rect, radii)| DisplayItem::PushClip { rect, radii }));
            if !fragment.style.is_part {
                image.name_onlooker(node);
            }
            image.draw_zoomed(sides(object), &fragment.style, items);
            items.extend(clip.map(|_| DisplayItem::Pop));
        } else if self
            .document
            .element(node)
            .is_some_and(|e| e.is_html("iframe") || e.is_html("frame") || e.holds_document())
        {
            let radii = Areas { fragment, border_box: fragment.rect.translate(placed.x, placed.y) }
                .radii(BoxArea::Content);
            let clip = DisplayItem::PushClip { rect: area, radii };
            items.extend([clip, DisplayItem::Embedded(node.to_bits(), area), DisplayItem::Pop]);
        } else if self.document.element(node).is_some_and(|e| e.name == "svg") {
            // Nothing shows around one that is a whole document.
            let is_whole = self.scene.is_whole(node);
            let clip = match is_whole {
                true => Some((area, Radii::default())),
                false => {
                    fragment.clip().map(|clip| (sides(clip.rect.translate(placed.x, placed.y)), clip.radii))
                }
            };
            items.extend(clip.map(|(rect, radii)| DisplayItem::PushClip { rect, radii }));
            let start = items.len();
            let place = address_of(fragment);
            if let Some(index) = self.drawn.get(&place)
                && let Some((old, _)) = &self.old
                && let known = &old.drawings[*index as usize]
                && known.area == area
            {
                items.extend_from_slice(&old.list.items[known.items.clone()]);
                let (items_of, sources) = (start..items.len(), known.sources.clone());
                self.drawings.push(Drawing { node, deck: None, area, items: items_of, sources, place });
                items.extend(clip.map(|_| DisplayItem::Pop));
                return;
            }
            #[cfg(test)]
            crate::kept_parts::tests::DRAWN.set(crate::kept_parts::tests::DRAWN.get() + 1);
            self.scene.sources();
            spook_svg::draw(self.scene, node, area, [spook_svg::IDENTITY; 2], items);
            let sources = self.scene.sources().filter(|_| !is_whole && is_svg);
            // Blending reaches out of this unless it is a group by itself.
            let has_blends = blends(&items[start..]);
            let has_backdrops =
                items[start..].iter().any(|item| matches!(item, DisplayItem::Backdrop { .. }));
            self.blends |= has_blends;
            self.backdrops |= has_backdrops;
            let is_odd = sources.is_none() || has_blends || has_backdrops || !fragment.children.is_empty();
            if is_odd {
                self.odd.set(self.odd.get() + 1);
            }
            if fragment.children.is_empty() {
                let sources = sources.unwrap_or_default();
                let (items, place) = (start..items.len(), if is_odd { 0 } else { place });
                self.drawings.push(Drawing { node, deck: None, area, items, sources, place });
            } else {
                self.strangers(placed, start);
            }
            let items = &mut self.list.items;
            items.extend(clip.map(|_| DisplayItem::Pop));
        }
        if self.document.element(node).is_some_and(|e| e.is_html("video") || e.is_html("audio")) {
            let items = &mut self.list.items;
            let start = items.len();
            self.decks.draw(node, area, &fragment.style, film, self.fonts, items);
            // Even without any, as they can come later.
            let deck = Some((fragment.style.clone(), film));
            let (items, sources) = (start..items.len(), Vec::new());
            self.drawings.push(Drawing { node, deck, area, items, sources, place: 0 });
        }
    }

    /// Puts the boxes in an `<svg>` where its drawing has room for them.
    #[inline(never)]
    fn strangers(&mut self, placed: Placed<'a>, start: usize) {
        let drawn = self.list.items.split_off(start);
        let children: Vec<_> = self.content(placed).collect();
        for item in drawn {
            let DisplayItem::Embedded(id, _) = item else {
                self.list.items.push(item);
                continue;
            };
            let is_it = |child: &&Placed| child.fragment.node.is_some_and(|node| node.to_bits() == id);
            if let Some(child) = children.iter().find(is_it) {
                // There may be groups around, so clips have to end in here.
                let kept = std::mem::replace(&mut self.kept, self.pushed.len());
                self.stacking_context(*child, &[]);
                self.pop_links(self.kept);
                self.kept = kept;
            }
        }
    }

    /// Draws what is special about a form control, below its text.
    fn control(&mut self, placed: Placed<'a>, rect: Rect) {
        let Placed { fragment, around, .. } = placed;
        let Some(node) = fragment.node else { return };
        if self.editing.as_ref().is_some_and(|editing| editing.node == node) {
            self.note_odd();
            let clip = fragment.clip().map(|clip| {
                self.clip(
                    fragment,
                    Part::Content,
                    around.flow,
                    controls::text_clip(self.document, fragment, clip.rect).translate(placed.x, placed.y),
                    clip.radii,
                )
            });
            self.use_link(clip.or(around.flow));
            let Some(editing) = &self.editing else { return };
            let moved = |[x, y, width, height]: [f32; 4]| {
                [x + rect.x - editing.shift[0], y + rect.y - editing.shift[1], width, height]
            };
            let radii = Radii::default();
            let marks = editing.selection.iter().map(|area| (area, SELECTION));
            self.list.items.extend(marks.map(|(area, color)| DisplayItem::Rect {
                rect: moved(*area),
                radii,
                color,
            }));
            let color = fragment.style.color;
            let lines = editing.composing.iter();
            self.list.items.extend(lines.map(|area| DisplayItem::Rect { rect: moved(*area), radii, color }));
            if let Some(caret) = editing.caret {
                // On whole pixels, to be sharp.
                let [x, y, width, height] = moved(caret);
                let rect = [x.floor(), y, width, height];
                let color = fragment.style.svg.color(SvgProperty::CaretColor, color);
                self.list.items.push(DisplayItem::Rect { rect, radii, color });
            }
        }
        if fragment.style.appearance || fragment.style.gauge != Gauge::None {
            // Whatever else changes how it looks gives it another box.
            let is_set = |node| self.document.element(node).is_some_and(|e| e.is_html("fieldset"));
            if self.document.ancestors(node).any(is_set) {
                self.fields.push((node, self.document.is_disabled(node)));
            }
            self.use_link(around.flow);
            controls::draw(self.document, node, rect, fragment, &mut self.list.items);
        }
    }

    /// Draws all items from `start` on only around the legend of a fieldset.
    fn leave_out(&mut self, gap: Rect, start: usize) {
        let drawn = self.list.items.split_off(start);
        if drawn.is_empty() {
            return;
        }
        // On whole pixels, so that the parts fit together.
        let [left, top] = [gap.x.round(), gap.y.round()];
        let [right, bottom] = [(gap.x + gap.width).round(), (gap.y + gap.height).round()];
        for rect in [
            [-FAR, -FAR, left + FAR, 2.0 * FAR],
            [right, -FAR, FAR - right, 2.0 * FAR],
            [left, -FAR, right - left, top + FAR],
            [left, bottom, right - left, FAR - bottom],
        ] {
            self.list.items.push(DisplayItem::PushClip { rect, radii: Radii::default() });
            self.list.items.extend_from_slice(&drawn);
            self.list.items.push(DisplayItem::Pop);
        }
    }

    /// Paints a box itself, without its children.
    fn decorate(&mut self, placed: Placed<'a>) {
        let Placed { fragment, mut x, mut y, around } = placed;
        let style = &fragment.style;
        if let (FragmentContent::Text { .. }, Some(editing)) = (&fragment.content, &self.editing)
            && fragment.node == Some(editing.node)
        {
            (x, y) = (x - editing.shift[0], y - editing.shift[1]);
            self.note_odd();
        }
        let rect = fragment.rect.translate(x, y);
        if !style.visible {
            // What is in an SVG element can still show.
            if let FragmentContent::Replaced { area, .. } = &fragment.content
                && fragment.node.is_some_and(|node| self.scene.svg(node).is_some())
            {
                self.picture(placed, area.translate(rect.x, rect.y), None);
            }
            return;
        }
        let area = sides(rect);
        // What is in an SVG element decides for itself.
        let is_svg = |node: &NodeId| fragment.is_replaced() && self.scene.svg(*node).is_some();
        let can_hit = |node: &NodeId| {
            !style.is_inert() && (style.pointer_events != PointerEvents::None || is_svg(node))
        };
        let hit = fragment.node.filter(can_hit);
        // Between the cells of a table is only the table. Those that are only there
        // as something is in a row without a cell belong to the row.
        if style.display == Display::Row || style.display.is_row_group() {
            if let Some(node) = hit {
                let mut cells = Vec::new();
                unnamed_cells(fragment, [rect.x, rect.y], &mut cells);
                for cell in cells {
                    self.hits.add(sides(cell), Radii::default(), node, None, around.flow, self.space);
                }
            }
        } else if let Some(node) = hit {
            let radii = fragment.corner_radii();
            let marker = if style.generated.is_marker_group {
                Some(MarkerHit::Group(node))
            } else if style.generated.is_default_summary {
                Some(MarkerHit::Summary)
            } else {
                style
                    .generated
                    .marker_owner
                    .map(|host| MarkerHit::Marker(host, style.generated.marker_column))
            };
            self.hits.add(area, radii, node, marker, around.flow, self.space);
        }
        match &fragment.content {
            FragmentContent::Box if let Some(cut) = &fragment.cut => {
                // All of the box is there, but only this piece of it shows.
                const FAR: f32 = 1e5;
                let whole = &*cut.whole;
                let own = fragment.own_sides();
                if rect.height <= 0.0 && !(own.top && own.bottom)
                    || rect.width <= 0.0 && !(own.left && own.right)
                {
                    return;
                }
                self.use_link(around.flow);
                self.piece = Some((std::ptr::from_ref(whole), placed));
                let beyond = own.map(|is_own| if *is_own { FAR } else { 0.0 });
                let clip = [
                    rect.x - beyond.left,
                    rect.y - beyond.top,
                    rect.width + beyond.left + beyond.right,
                    rect.height + beyond.top + beyond.bottom,
                ];
                self.list.items.push(DisplayItem::PushClip { rect: clip, radii: Radii::default() });
                let (x, y) = (rect.x - cut.at[0], rect.y - cut.at[1]);
                self.gap = cut.legend.map(|legend| legend.gap.translate(x, y));
                self.decorate(Placed { fragment: whole, x, y, around });
                self.gap = None;
                self.list.items.push(DisplayItem::Pop);
            }
            FragmentContent::Box | FragmentContent::Replaced { .. } => {
                let radii = fragment.corner_radii();
                let is_own = |canvas: &Fragment| {
                    std::ptr::eq(canvas, fragment)
                        || canvas.cut.as_ref().is_some_and(|cut| std::ptr::eq(&*cut.whole, fragment))
                };
                let shown = !self.canvas.is_some_and(is_own);
                // A part of a line without a height, which nobody sees.
                let is_nothing = style.display == Display::Inline
                    && !style.is_item
                    && rect.width <= 0.0
                    && rect.height <= 0.0;
                let shadows = style.shadows.as_deref().filter(|_| !is_nothing).unwrap_or_default();
                let areas = Areas { fragment, border_box: rect };
                if !shadows.is_empty() {
                    self.use_link(around.flow);
                    self.shadows(&areas, radii, shadows, None);
                }
                if shown && rect.width > 0.0 && rect.height > 0.0 {
                    self.background(placed, rect);
                }
                let (widths, colors, styles) = (fragment.border, style.border_color, style.border_style);
                let widths = [widths.top, widths.right, widths.bottom, widths.left];
                if shadows.iter().any(|shadow| shadow.inset) {
                    self.use_link(around.flow);
                    self.shadows(&areas, radii, shadows, Some(widths));
                }
                let gap = self.gap.take().filter(|gap| gap.width > 0.0);
                if gap.is_some() {
                    self.use_link(around.flow);
                }
                let border = self.list.items.len();
                let mut has_picture = false;
                if let Some(image) = &style.border_image
                    && image.source != image::Image::None
                {
                    self.use_link(around.flow);
                    let pictures = |picture: Picture| {
                        (self.pictures)(picture).map(|image| played(image, fragment, style))
                    };
                    let items = &mut self.list.items;
                    let image = (&**image, &**style);
                    has_picture = border_images::draw(image, rect, widths, &pictures, items);
                }
                if !has_picture && !is_nothing && widths.iter().any(|w| *w > 0.0) {
                    self.use_link(around.flow);
                    self.list.items.push(DisplayItem::Border {
                        rect: area,
                        radii,
                        widths,
                        colors: [colors.top, colors.right, colors.bottom, colors.left],
                        styles: [styles.top, styles.right, styles.bottom, styles.left],
                    });
                }
                if let Some(gap) = gap {
                    self.leave_out(gap, border);
                }
                self.control(placed, rect);
                if let Some(outline) =
                    style.outline.as_deref().filter(|o| o.style != BorderStyle::None && !is_nothing)
                {
                    // In each direction, not further in than the middle.
                    let [x, y] =
                        [rect.width, rect.height].map(|size| outline.offset.max(-size / 2.0) + outline.width);
                    // The inner edge goes along the corners of the box.
                    let inner = radii.grown([outline.offset; 4], [rect.width, rect.height]);
                    let radii = inner.inset([-outline.width; 4]);
                    let item = DisplayItem::Border {
                        rect: [area[0] - x, area[1] - y, area[2] + 2.0 * x, area[3] + 2.0 * y],
                        radii,
                        widths: [outline.width; 4],
                        colors: [outline.color.unwrap_or(style.color); 4],
                        styles: [outline.style; 4],
                    };
                    if outline.width > 0.0 {
                        self.note_odd();
                        self.outlines.push((around.flow, item));
                    }
                }
                if let FragmentContent::Replaced { area, address } = &fragment.content {
                    self.picture(placed, area.translate(rect.x, rect.y), address.as_deref());
                }
            }
            FragmentContent::Text { shaped, ascent, lines, text, rtl, .. } => {
                self.use_link(around.flow);
                let turn = text_turn(style.writing, rect);
                let rect = if turn.is_some() {
                    Rect { x: 0.0, y: 0.0, width: rect.height, height: rect.width }
                } else {
                    rect
                };
                self.list.items.extend(turn.map(DisplayItem::PushTransform));
                let baseline = rect.y + ascent;
                // What is known about its letters stays that of all of them.
                let seen = |shaped: &Arc<ShapedText>| {
                    if self.shows_all { shaped.clone() } else { shaped.shown() }
                };
                let run = TextRun { shaped: seen(shaped), origin: [rect.x, baseline], size: style.font_size };
                let across = Across { text: fragment, x: rect.x, width: rect.width };
                let whole = [0.0, rect.width];
                let (below, overlines, above) = match lines.as_deref() {
                    Some(lines) => (&*lines.below, &*lines.overlines, &*lines.above),
                    None => Default::default(),
                };
                let mark = lines.as_ref().and_then(|lines| lines.emphasis.as_ref());
                let shaped_mark = mark.map(|mark| seen(&mark.shaped)).unwrap_or_default();
                let centers = mark
                    .map(|_| emphasis_centers(self.fonts, style, (shaped, &**text), *rtl, rect.width))
                    .unwrap_or_default();
                let draw_marks = |items: &mut Vec<DisplayItem>,
                                  shadow: Option<&Shadow>,
                                  inks: &[InkPart],
                                  [from, to]: [f32; 2]| {
                    let Some(mark) = mark else { return };
                    let [dx, dy] = shadow.map_or([0.0; 2], |shadow| shadow.offset);
                    let color = match shadow {
                        Some(shadow) => shadow.color,
                        None => style.text.emphasis_color,
                    };
                    // A mark belongs to one letter, so it has one color.
                    let ink = |center: f32| {
                        inks.iter()
                            .find(|(from, to, _)| (*from..*to).contains(&center))
                            .and_then(|part| part.2)
                    };
                    let centers = centers.iter().filter(|center| (from..to).contains(*center));
                    items.extend(centers.map(|center| DisplayItem::Text {
                        shaped: shaped_mark.clone(),
                        origin: [rect.x + center - mark.shaped.width / 2.0 + dx, baseline + mark.y + dy],
                        size: mark.size,
                        color: ink(*center).or(color).unwrap_or(style.color),
                        blur: shadow.map(|shadow| shadow.blur),
                    }));
                };
                let everywhere = [f32::NEG_INFINITY, f32::INFINITY];
                for shadow in style.text_shadows.iter().flat_map(|list| list.iter()).rev() {
                    let shadow = &seen_from(style.writing, *shadow);
                    self.text_lines(below, across, whole, &run, Some(shadow));
                    self.text_lines(overlines, across, whole, &run, Some(shadow));
                    self.text_lines(above, across, whole, &run, Some(shadow));
                    draw_marks(&mut self.list.items, Some(shadow), &[], everywhere);
                    self.list.items.push(DisplayItem::Text {
                        shaped: run.shaped.clone(),
                        origin: [rect.x + shadow.offset[0], baseline + shadow.offset[1]],
                        size: style.font_size,
                        color: shadow.color.unwrap_or(style.color),
                        blur: Some(shadow.blur),
                    });
                }
                let marks = self.finds.map_or(&[][..], |finds| finds.marks(fragment));
                let radii = Radii::default();
                let area = |mark: &Mark| {
                    let (top, height) = (rect.y - mark.beyond, rect.height + 2.0 * mark.beyond);
                    [rect.x + mark.from, top, mark.to - mark.from, height]
                };
                let custom = self.selected.map_or(&[][..], |selected| selected.custom(fragment));
                let selected = self.selected.and_then(|selected| selected.mark(fragment));
                // Selection is the topmost of the layers.
                let layers: Vec<Mark> = custom.iter().copied().chain(selected).collect();
                let colors = colors_below(&layers);
                let backdrop = |items: &mut Vec<DisplayItem>, index: usize| {
                    let mark = &layers[index];
                    let parts = colors.get(index).filter(|_| mark.background_follows);
                    let Some(parts) = parts.filter(|parts| !parts.is_empty()) else {
                        items.push(DisplayItem::Rect { rect: area(mark), radii, color: mark.background });
                        return;
                    };
                    items.extend(parts.iter().map(|&(from, to, ink)| DisplayItem::Rect {
                        rect: area(&Mark { from, to, ..*mark }),
                        radii,
                        color: ink.unwrap_or(mark.background),
                    }));
                };
                let decorations = self.selected.map_or(&[][..], |s| s.decorations.as_slice());
                let shadows = self.selected.map_or(&[][..], |s| s.shadows.as_slice());
                // The shadows of one layer fall from its letters and all lines
                // on them, as they do for an element. The next layer covers them.
                let cast = |painter: &mut Self, marks: Range<usize>| {
                    let Some((list, ink)) = layers[marks.start].shadow.map(|id| &shadows[id]) else { return };
                    for shadow in list.iter().rev() {
                        let shadow = seen_from(style.writing, *shadow);
                        for index in marks.clone() {
                            let mark = &layers[index];
                            let whole = [(mark.from, mark.to, None)];
                            let follows = mark.shadow_follows && shadow.color.is_none();
                            let parts = colors.get(index).filter(|parts| follows && !parts.is_empty());
                            for &(from, to, below_it) in parts.map_or(&whole[..], Vec::as_slice) {
                                let color = shadow.color.or(below_it).unwrap_or(*ink);
                                let shadow = Shadow { color: Some(color), ..shadow };
                                let span = [from, to];
                                for lines in [below, overlines, above] {
                                    painter.text_lines(lines, across, span, &run, Some(&shadow));
                                }
                                if let Some(id) = mark.decoration {
                                    let TextLines { below, overlines, above, .. } = &decorations[id];
                                    for lines in [below, overlines, above] {
                                        painter.text_lines(lines, across, span, &run, Some(&shadow));
                                    }
                                }
                                let items = &mut painter.list.items;
                                draw_marks(items, Some(&shadow), &[], [from, to]);
                                let covers_all = from <= 0.0 && to >= rect.width;
                                let clusters = (!covers_all)
                                    .then(|| painter.fonts.clusters_of(&style.font(), shaped, text, *rtl));
                                letters_shadow(items, &run, clusters.as_deref(), [from, to], &shadow, color);
                            }
                        }
                    }
                };
                let mut first = 0;
                for layer in custom.chunk_by(|a, b| a.shadow.is_some() && a.shadow == b.shadow) {
                    for (index, mark) in (first..).zip(layer) {
                        if mark.background.a != 0 || mark.background_follows {
                            backdrop(&mut self.list.items, index);
                        }
                    }
                    cast(self, first..first + layer.len());
                    first += layer.len();
                }
                let marked =
                    |mark: &find::Mark| [rect.x + mark.from, rect.y, mark.to - mark.from, rect.height];
                self.list.items.extend(marks.iter().map(|mark| DisplayItem::Rect {
                    rect: marked(mark),
                    radii,
                    color: if mark.is_active { find::ACTIVE } else { find::MARK },
                }));
                if selected.is_some() {
                    backdrop(&mut self.list.items, custom.len());
                    cast(self, custom.len()..layers.len());
                }
                let selected = selected.map(|mark| (area(&mark), mark));
                let recolored = own_line_colors(&layers, rect.width);
                // The lines of the text itself have the ink of the top layer.
                let own_lines = |painter: &mut Self, lines: &[TextLine]| {
                    if recolored.is_empty() {
                        painter.text_lines(lines, across, whole, &run, None);
                        return;
                    }
                    for &line in lines {
                        let color = |ink: Option<Color>| ink.unwrap_or(line.color);
                        // Do not cut a line where its color stays the same.
                        for parts in recolored.chunk_by(|a, b| color(a.2) == color(b.2)) {
                            let (from, to, ink) = (parts[0].0, parts[parts.len() - 1].1, parts[0].2);
                            let line = TextLine { color: color(ink), ..line };
                            painter.text_lines(&[line], across, [from, to], &run, None);
                        }
                    }
                };
                // Order by line first, then by highlight priority within each line.
                let decorate = |painter: &mut Self, group: fn(&TextLines) -> &[TextLine]| {
                    for (index, mark) in layers.iter().enumerate() {
                        let Some(id) = mark.decoration else { continue };
                        let span = [mark.from, mark.to];
                        let lines = group(&decorations[id]);
                        let Some(parts) =
                            colors.get(index).filter(|parts| mark.follows_ink && !parts.is_empty())
                        else {
                            painter.text_lines(lines, across, span, &run, None);
                            continue;
                        };
                        // Dashes and waves go by their place on the page, so
                        // these parts fit together where currentColor changes.
                        for &line in lines {
                            for &(from, to, ink) in parts {
                                let color = ink.unwrap_or(line.color);
                                let line = TextLine { color, ..line };
                                painter.text_lines(&[line], across, [from, to], &run, None);
                            }
                        }
                    }
                };
                own_lines(self, below);
                decorate(self, |lines| &lines.below);
                own_lines(self, overlines);
                decorate(self, |lines| &lines.overlines);
                let mut stroke = self.text_stroke(style, &run);
                if stroke.is_some() {
                    let parts = spook_svg::order(style).into_iter();
                    let is_first = parts
                        .take_while(|part| *part != spook_svg::Part::Fill)
                        .any(|p| p == spook_svg::Part::Stroke);
                    if is_first {
                        self.list.items.extend(stroke.take());
                    }
                }
                let color = style.svg.color(SvgProperty::TextFillColor, style.text_paint());
                // Selection ink replaces what is below, including when translucent.
                // Keep the separate selection pass above find results.
                let combined = marks.is_empty();
                let top = selected.filter(|_| combined).map(|(_, mark)| mark);
                text_fill(&mut self.list.items, &run, rect, color, custom, top);
                self.list.items.extend(stroke);
                let caret = self.selected.and_then(|selected| selected.caret(fragment));
                // On whole pixels, to be sharp.
                let caret = caret.map(|along| [(rect.x + along).floor(), rect.y, 1.0, rect.height]);
                let composing = self.selected.and_then(|selected| selected.composing(fragment));
                if !custom.is_empty() || selected.is_some() || caret.is_some() || composing.is_some() {
                    self.note_odd();
                }
                let composing =
                    composing.map(|[from, to]| [rect.x + from, rect.y + rect.height - 1.0, to - from, 1.0]);
                let caret = caret.map(|rect| (rect, style.svg.color(SvgProperty::CaretColor, style.color)));
                let composing = composing.map(|rect| (rect, style.color));
                let extra = caret.into_iter().chain(composing);
                self.list.items.extend(extra.map(|(rect, color)| DisplayItem::Rect { rect, radii, color }));
                // The colors of the page may not be readable on a mark.
                for mark in marks {
                    self.list.items.extend([
                        DisplayItem::PushClip { rect: marked(mark), radii },
                        DisplayItem::Text {
                            shaped: run.shaped.clone(),
                            origin: [rect.x, baseline],
                            size: style.font_size,
                            color: find::INK,
                            blur: None,
                        },
                        DisplayItem::Pop,
                    ]);
                }
                if !combined && let Some((rect, Mark { ink: Some(color), .. })) = selected {
                    self.list.items.extend([
                        DisplayItem::PushClip { rect, radii },
                        DisplayItem::Text {
                            shaped: run.shaped.clone(),
                            origin: [run.origin[0], baseline],
                            size: style.font_size,
                            color,
                            blur: None,
                        },
                        DisplayItem::Pop,
                    ]);
                }
                draw_marks(&mut self.list.items, None, &recolored, everywhere);
                own_lines(self, above);
                decorate(self, |lines| &lines.above);
                self.list.items.extend(turn.map(|_| DisplayItem::Pop));
            }
            FragmentContent::Track(cells) => {
                let visible = style.background.is_visible();
                // <https://drafts.csswg.org/css-backgrounds-3/#box-shadow>
                let is_column = matches!(style.display, Display::Column | Display::ColumnGroup);
                let has_shadows = !is_column && !style.table.collapse;
                let shadows = style.shadows.as_deref().filter(|_| has_shadows).unwrap_or_default();
                if style.background_color.a == 0 && !visible && shadows.is_empty() {
                    return;
                }
                self.use_link(around.flow);
                let own = Areas { fragment, border_box: rect };
                self.shadows(&own, fragment.corner_radii(), shadows, None);
                let (radii, color) = (Radii::default(), style.background_paint());
                let areas = whole_box(&placed, &[], false);
                for cell in cells.iter() {
                    let cell = sides(cell.translate(rect.x, rect.y));
                    self.list.items.push(DisplayItem::Rect { rect: cell, radii, color });
                    if visible {
                        self.list.items.push(DisplayItem::PushClip { rect: cell, radii });
                        self.layers_of(placed, &areas, None);
                        self.list.items.push(DisplayItem::Pop);
                    }
                }
                self.shadows(&own, fragment.corner_radii(), shadows, Some([0.0; 4]));
            }
            FragmentContent::Lines(segments) => {
                self.use_link(around.flow);
                for Segment { rect: line, horizontal, border } in segments.iter() {
                    let area = sides(line.translate(rect.x, rect.y));
                    let width = border.width;
                    let style = match border.style {
                        BorderStyle::Inset => BorderStyle::Ridge,
                        BorderStyle::Outset => BorderStyle::Groove,
                        style => style,
                    };
                    self.list.items.push(DisplayItem::Border {
                        rect: area,
                        radii: Radii::default(),
                        widths: if *horizontal { [width, 0.0, 0.0, 0.0] } else { [0.0, 0.0, 0.0, width] },
                        colors: [border.color; 4],
                        styles: [style; 4],
                    });
                }
            }
            FragmentContent::OutOfFlow(_) => {}
        }
    }

    /// The lines around letters: <https://compat.spec.whatwg.org/#text-stroke>
    fn text_stroke(&self, style: &ComputedStyle, run: &TextRun) -> Option<DisplayItem> {
        let width = style.svg.length(SvgProperty::TextStrokeWidth, 0.0).filter(|width| *width > 0.0)?;
        let color = style.svg.color(SvgProperty::TextStrokeColor, style.color);
        let path = spook_svg::outlines(&run.shaped, run.size, self.scene.fonts).into();
        let [x, y] = run.origin;
        Some(DisplayItem::Path {
            path,
            transform: [1.0, 0.0, 0.0, 1.0, x, y],
            fill: None,
            even_odd: false,
            stroke: Some(Stroke { brush: Brush::Color(color), shape: StrokeShape::plain(width) }),
        })
    }

    /// Draws underlines and the like, or their shadow.
    /// `part` is where it starts and ends on the text.
    fn text_lines(
        &mut self,
        lines: &[TextLine],
        across: Across,
        part: [f32; 2],
        run: &TextRun,
        shadow: Option<&Shadow>,
    ) {
        for line in lines {
            let [mut from, mut to] = part;
            if let Some(index) = line.inset {
                // The rest of the box may change without this text.
                self.note_odd();
                let spans = self.insets.get_or_init(|| insets::spans(self.root));
                let span = spans.get(&(std::ptr::from_ref(across.text), index));
                let [start, end] = span.copied().unwrap_or([0.0, across.width]);
                from = if from <= 0.0 { start } else { from.max(start) };
                to = if to >= across.width { end } else { to.min(end) };
                if from >= to {
                    continue;
                }
            }
            let mut rect = [across.x + from, run.origin[1] + line.y, to - from, line.thickness];
            let Some(shadow) = shadow else {
                let skip = line.skips_ink.then(|| run.clone());
                let (style, color) = (line.style, line.color);
                self.list.items.push(DisplayItem::Line { rect, style, color, skip });
                continue;
            };
            rect[0] += shadow.offset[0];
            rect[1] += shadow.offset[1];
            let color = shadow.color.unwrap_or(line.color);
            self.list.items.push(match shadow.blur > 0.0 {
                true => DisplayItem::Shadow {
                    shape: (rect, Radii::default()),
                    edge: ([0.0; 4], Radii::default()),
                    color,
                    blur: shadow.blur,
                    inset: false,
                },
                false => DisplayItem::Line { rect, style: line.style, color, skip: None },
            });
        }
    }
}

/// A text, and where it is along its line.
#[derive(Clone, Copy)]
struct Across<'a> {
    text: &'a Fragment,
    x: f32,
    width: f32,
}

/// Cluster advances include ligatures, fallback fonts and changes of direction.
/// A grapheme spanning several code points still takes only one mark.
fn emphasis_centers(
    fonts: &Fonts,
    style: &ComputedStyle,
    (shaped, text): (&Arc<ShapedText>, &str),
    rtl: bool,
    width: f32,
) -> Vec<f32> {
    let spacing = style.text.letter_spacing.resolve(style.font_size);
    let center = |from, to| {
        let at = (from + to - spacing) / 2.0;
        if rtl { width - at } else { at }
    };
    // CJK line breaking often leaves just one letter in a fragment. Layout
    // has already excluded fragments with no marks.
    if text.graphemes(true).nth(1).is_none() {
        return vec![center(0.0, width)];
    }
    let mut ends = crate::selecting::ends(fonts, style, Some(shaped), text, rtl).into_iter();
    let mut from = 0.0;
    let mut positions = Vec::new();
    for unit in text.graphemes(true) {
        let Some(to) = ends.nth(unit.chars().count() - 1) else { break };
        if takes_emphasis(unit) {
            positions.push(center(from, to));
        }
        from = to;
    }
    positions
}

/// A highlight's currentColor sees only ink below that layer. For each layer
/// that follows it, the parts of its span with the ink there, if any. Nothing
/// for the others, whose background, lines and shadows have one color each.
fn colors_below(custom: &[Mark]) -> Vec<Vec<InkPart>> {
    let follows = |mark: &Mark| mark.follows_ink || mark.background_follows || mark.shadow_follows;
    if !custom.iter().any(follows) || !custom.iter().any(|mark| mark.ink.is_some()) {
        return Vec::new();
    }
    let mut colors = vec![Vec::new(); custom.len()];
    let mut edges = Vec::new();
    for (index, mark) in custom.iter().enumerate() {
        if mark.from < mark.to && (mark.ink.is_some() || follows(mark)) {
            edges.extend([(mark.from, index, true), (mark.to, index, false)]);
        }
    }
    edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut inks = BTreeSet::<usize>::new();
    let mut followers = BTreeSet::<usize>::new();
    let mut from = 0.0;
    for (at, index, starts) in edges {
        if at > from {
            for &layer in &followers {
                let ink = inks.range(..layer).next_back().and_then(|&lower| custom[lower].ink);
                let parts = &mut colors[layer];
                match parts.last_mut() {
                    Some((_, end, last)) if *last == ink => *end = at,
                    _ => parts.push((from, at, ink)),
                }
            }
        }
        if starts {
            if custom[index].ink.is_some() {
                inks.insert(index);
            }
            if follows(&custom[index]) {
                followers.insert(index);
            }
        } else {
            inks.remove(&index);
            followers.remove(&index);
        }
        from = at;
    }
    colors
}

/// From where to where along a text a highlight gives it an ink, if one does.
type InkPart = (f32, f32, Option<Color>);

/// The parts of a text whose own lines and emphasis marks have the ink of a
/// highlight, and those between them, where they keep their colors. Nothing
/// if all do.
fn own_line_colors(layers: &[Mark], width: f32) -> Vec<InkPart> {
    if !layers.iter().any(|mark| matches!(mark.own_lines, OwnLines::Ink(_)) && mark.from < mark.to) {
        return Vec::new();
    }
    let mut edges = Vec::new();
    for (index, mark) in layers.iter().enumerate() {
        let (from, to) = (mark.from.max(0.0), mark.to.min(width));
        if mark.own_lines != OwnLines::Below && from < to {
            edges.extend([(from, index, true), (to, index, false)]);
        }
    }
    edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut parts = Vec::new();
    let mut active = BTreeSet::<usize>::new();
    let mut from = 0.0;
    for (at, index, starts) in edges {
        if at > from {
            let ink = active.last().and_then(|&top| match layers[top].own_lines {
                OwnLines::Ink(ink) => Some(ink),
                _ => None,
            });
            parts.push((from, at, ink));
        }
        if starts {
            active.insert(index);
        } else {
            active.remove(&index);
        }
        from = at;
    }
    if from < width {
        parts.push((from, width, None));
    }
    parts
}

/// Use the ink of the highest layer that specifies it. Clip the original
/// shaped run into disjoint spans so translucent ink replaces the normal ink
/// and ligatures keep their positions.
fn text_fill(
    items: &mut Vec<DisplayItem>,
    run: &TextRun,
    rect: Rect,
    color: Color,
    custom: &[Mark],
    selection: Option<Mark>,
) {
    let text = |color| DisplayItem::Text {
        shaped: run.shaped.clone(),
        origin: run.origin,
        size: run.size,
        color,
        blur: None,
    };
    // Splitting a glyph at a fractional clip boundary can change its edge
    // coverage. Keep the original run intact when every layer uses its ink.
    // Otherwise a top layer matching the base color can still cover another
    // highlight, so keep all of the edges in that case.
    let layers = || custom.iter().chain(selection.iter());
    if !layers().any(|mark| mark.ink.is_some_and(|ink| ink != color) && mark.from < mark.to) {
        items.push(text(color));
        return;
    }
    let mut edges = Vec::new();
    for (layer, mark) in layers().enumerate() {
        if mark.ink.is_some() && mark.from < mark.to {
            edges.extend([(mark.from, layer, true), (mark.to, layer, false)]);
        }
    }
    edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut span = |from: f32, to: f32, ink: Color| {
        if from >= to || ink.a == 0 {
            return;
        }
        if from <= 0.0 && to >= rect.width {
            items.push(text(ink));
            return;
        }
        // Allow letters to overhang the ends of the run.
        let left = if from <= 0.0 { -run.size } else { from };
        let right = if to >= rect.width { rect.width + run.size } else { to };
        let rect = [rect.x + left, rect.y - run.size, right - left, rect.height + 2.0 * run.size];
        items.extend([DisplayItem::PushClip { rect, radii: Radii::default() }, text(ink), DisplayItem::Pop]);
    };
    let mut active = BTreeSet::<usize>::new();
    let mut from = 0.0;
    for (at, layer, starts) in edges {
        let top = active.last().and_then(|&index| custom.get(index).or(selection.as_ref()));
        let ink = top.and_then(|mark| mark.ink).unwrap_or(color);
        span(from, at, ink);
        if starts {
            active.insert(layer);
        } else {
            active.remove(&layer);
        }
        from = at;
    }
    span(from, rect.width, color);
}

/// The shadow of the letters between two places along a text, or of all without
/// `clusters`. Only their own glyphs are blurred, so that the soft edges are
/// whole and nothing comes from the letters around them.
fn letters_shadow(
    items: &mut Vec<DisplayItem>,
    run: &TextRun,
    clusters: Option<&Clustered>,
    [from, to]: [f32; 2],
    shadow: &Shadow,
    color: Color,
) {
    let [dx, dy] = shadow.offset;
    let text = |shaped| DisplayItem::Text {
        shaped,
        origin: [run.origin[0] + dx, run.origin[1] + dy],
        size: run.size,
        color,
        blur: Some(shadow.blur),
    };
    let Some((shaped, clusters)) = clusters else {
        items.push(text(run.shaped.clone()));
        return;
    };
    // Places come from sums that can differ in the last bits.
    const NEAR: f32 = 0.01;
    let first = clusters.partition_point(|own| own.right <= from + NEAR);
    let last = clusters.partition_point(|own| own.left < to - NEAR);
    let (Some(start), Some(end)) = (clusters.get(first), clusters[..last].last()) else { return };
    // There is a cluster for each glyph, in the same order.
    let mut index = 0;
    let runs = shaped.runs.iter().filter_map(|run| {
        let begin = index;
        index += run.glyphs.len();
        let range = first.clamp(begin, index) - begin..last.clamp(begin, index) - begin;
        let glyphs = run.glyphs.get(range).filter(|_| !run.hidden)?.to_vec();
        (!glyphs.is_empty()).then_some(GlyphRun { glyphs, held: run.held.clone(), ..*run })
    });
    let runs: Vec<_> = runs.collect();
    if runs.is_empty() {
        return;
    }
    let part = ShapedText {
        text: shaped.text.clone(),
        is_thin: shaped.is_thin,
        width: shaped.width,
        fallback: shaped.fallback,
        tall: shaped.tall,
        runs,
        ..ShapedText::default()
    };
    // Only a part of a ligature has to be cut out.
    let (cuts_start, cuts_end) = (start.left < from - NEAR, end.right > to + NEAR);
    let is_cut = cuts_start || cuts_end;
    if is_cut {
        let reach = shaped.tall.max(2.0 * run.size) + 2.0 * shadow.blur;
        let left = if cuts_start { from } else { from - reach };
        let right = if cuts_end { to } else { to + reach };
        let [x, y] = [run.origin[0] + dx, run.origin[1] + dy];
        let rect = [x + left, y - reach, right - left, 2.0 * reach];
        items.push(DisplayItem::PushClip { rect, radii: Radii::default() });
    }
    items.push(text(Arc::new(part)));
    items.extend(is_cut.then_some(DisplayItem::Pop));
}

/// The way from a line to the page, if it is vertical. The rectangle is that of
/// some text on it.
fn text_turn(writing: WritingMode, rect: Rect) -> Option<[f32; 6]> {
    match writing {
        WritingMode::HorizontalTb => None,
        WritingMode::SidewaysLr => Some([0.0, -1.0, 1.0, 0.0, rect.x, rect.y + rect.height]),
        _ => Some([0.0, 1.0, -1.0, 0.0, rect.x + rect.width, rect.y]),
    }
}

/// A shadow that falls to the same side of the page, seen from a line.
fn seen_from(writing: WritingMode, shadow: Shadow) -> Shadow {
    let [x, y] = shadow.offset;
    let offset = match writing {
        WritingMode::HorizontalTb => [x, y],
        WritingMode::SidewaysLr => [-y, x],
        _ => [y, -x],
    };
    Shadow { offset, ..shadow }
}

/// All text in a box, other than that of positioned boxes in it.
fn gather_text(fragment: &Fragment, x: f32, y: f32, shows_all: bool, out: &mut Vec<TextRun>) {
    let Rect { x, y, .. } = fragment.rect.translate(x, y);
    if let FragmentContent::Text { shaped, ascent, .. } = &fragment.content
        && fragment.style.visible
    {
        let origin = [x, y + ascent];
        let shaped = if shows_all { shaped.clone() } else { shaped.shown() };
        out.push(TextRun { shaped, origin, size: fragment.style.font_size });
    }
    for child in &fragment.children {
        let is_text = matches!(child.content, FragmentContent::Text { .. });
        if is_text || !child.style.position.leaves_flow() {
            gather_text(child, x, y, shows_all, out);
        }
    }
}

/// An area with all that is reached by scrolling in it.
fn scrolled(area: Rect, [across, down]: [[f32; 2]; 2]) -> Rect {
    Rect {
        x: area.x + across[0],
        y: area.y + down[0],
        width: area.width + across[1] - across[0],
        height: area.height + down[1] - down[0],
    }
}

/// The border of a box, all in one color.
fn border_of(areas: &Areas, color: Color) -> DisplayItem {
    let (widths, styles) = (areas.fragment.border, areas.fragment.style.border_style);
    DisplayItem::Border {
        rect: sides(areas.border_box),
        radii: areas.fragment.corner_radii(),
        widths: [widths.top, widths.right, widths.bottom, widths.left],
        colors: [color; 4],
        styles: [styles.top, styles.right, styles.bottom, styles.left],
    }
}

/// Finds the cells without an element that are in a row, or in a group of rows
/// that have none either. `x` and `y` are where that is.
fn unnamed_cells(fragment: &Fragment, [x, y]: [f32; 2], found: &mut Vec<Rect>) {
    for child in fragment.children.iter().filter(|child| child.node.is_none()) {
        let rect = child.rect.translate(x, y);
        match child.style.display {
            Display::Cell => found.push(rect),
            Display::Row => unnamed_cells(child, [rect.x, rect.y], found),
            _ => {}
        }
    }
}

/// A picture as the box of `fragment` shows it, which moves as `style` says.
fn played(image: Image, fragment: &Fragment, style: &ComputedStyle) -> Image {
    image.played((fragment.node, fragment.style.is_part), style.picture_motion())
}

fn sides(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height]
}

fn grow([x, y, width, height]: [f32; 4], by: f32) -> [f32; 4] {
    [x - by, y - by, (width + 2.0 * by).max(0.0), (height + 2.0 * by).max(0.0)]
}
