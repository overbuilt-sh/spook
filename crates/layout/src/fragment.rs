use crate::boxes::BoxNode;
use crate::breaks::Breaking;
use crate::grid::{GridLines, Stretch, stretch_sizes};
use crate::route::{Around, place};
use crate::table::Segment;
use crate::turn::turn;
use spook_css::decoration::LineStyle;
use spook_css::svg::SvgProperty;
use spook_css::transform::{Matrix, Placed, TransformStyle};
use spook_css::{
    ClipMargin, Color, ComputedStyle, Display, Edges, Float, Overflow, Position, Radii, WritingMode,
};
use spook_dom::NodeId;
use spook_text::ShapedText;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    pub fn translate(self, x: f32, y: f32) -> Self {
        Self { x: self.x + x, y: self.y + y, ..self }
    }
}

/// Decorations placed relative to a text fragment's baseline.
#[derive(Clone, Debug, Default)]
pub struct TextLines {
    pub below: Vec<TextLine>,
    /// Those over the text, which are drawn after all underlines but still
    /// below the letters.
    pub overlines: Vec<TextLine>,
    /// Those that go on top of the text.
    pub above: Vec<TextLine>,
    /// Where the line of text is in its block, to tell it from others.
    pub line: f32,
    pub emphasis: Option<Emphasis>,
}

/// One mark shared by the letters of a fragment.
#[derive(Clone, Debug)]
pub struct Emphasis {
    pub shaped: Arc<ShapedText>,
    pub size: f32,
    /// The mark's baseline relative to that of the text, in line coordinates.
    pub y: f32,
    /// How far it goes above and below that baseline.
    pub extent: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct TextLine {
    /// Where its top is, from the baseline of the text.
    pub y: f32,
    pub thickness: f32,
    pub style: LineStyle,
    pub color: Color,
    /// Whether it stops around letters that it would cross.
    pub skips_ink: bool,
    /// Which of the decorations of the text it is, if its ends are moved. How
    /// far depends on all of the text that has it.
    pub inset: Option<usize>,
}

/// Where text starts in a node of the document, in bytes. For a line break that is
/// the element that makes it, as it is for the fragment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub node: NodeId,
    pub at: u32,
}

#[derive(Clone, Debug)]
pub enum FragmentContent {
    Box,
    /// A picture, in an area relative to the border box. It is the element's
    /// own if there is no address.
    Replaced {
        area: Rect,
        address: Option<Rc<str>>,
    },
    Text {
        /// After white space was collapsed.
        text: Rc<str>,
        shaped: Arc<ShapedText>,
        /// How far the baseline is below the top.
        ascent: f32,
        lines: Option<Rc<TextLines>>,
        /// Whether it runs from right to left.
        rtl: bool,
        /// Missing for text that is not in the document.
        origin: Option<Origin>,
    },
    /// Part of a table that is only seen in these places, those of its cells.
    Track(Rc<[Rect]>),
    /// The collapsed borders of a table.
    Lines(Rc<[Segment]>),
    /// Marks where an absolutely positioned box would go by itself. Layout
    /// replaces all of these before it is done.
    OutOfFlow(OutOfFlow),
}

#[derive(Clone)]
pub struct OutOfFlow {
    pub(crate) node: Rc<BoxNode>,
    /// Which part of the box lines up with the same part of the rectangle: 0
    /// is the start and 1 the end.
    pub(crate) align: [f32; 2],
    /// The same for a box that is larger than the rectangle, if it asks to be
    /// aligned safely.
    pub(crate) safe: [Option<f32>; 2],
    /// The edges of a grid area that is the containing block, each as start and
    /// end from the rectangle's origin. A missing one is that of the grid.
    pub(crate) area: Option<Box<[[Option<f32>; 2]; 2]>>,
}

impl std::fmt::Debug for OutOfFlow {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "OutOfFlow({:?})", self.node.node)
    }
}

/// What a box lets its content show through, relative to the same point as the
/// box's own rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub rect: Rect,
    pub radii: Radii,
}

/// When a fragment is painted, among those in the same stacking context:
/// <https://drafts.csswg.org/css2/zindex.html#painting-order>
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Painted {
    Block,
    /// Text and inline boxes.
    Inline,
    /// Painted as a unit, at the time of the text around it.
    Atomic,
    /// The same, but before any text.
    Float,
    /// Painted after everything else, or before it.
    Layer,
}

/// The fragments in another one. Copies share them until one is changed. Most
/// fragments are text and have none, which takes no memory.
#[derive(Clone, Debug, Default)]
pub struct Fragments(Option<Rc<Inside>>);

#[derive(Clone, Debug)]
struct Inside {
    list: Vec<Fragment>,
    summary: Summary,
    grid: Option<Rc<[UsedTracks; 2]>>,
    reading: Option<Rc<Vec<spook_dom::NodeId>>>,
    lines: Option<PlacedLines>,
    settled: Settled,
    reached: Reached,
}

/// How far what is inside reaches, from the corner of the box, as far as that
/// does not depend on anything around it. The layouts after this one share it.
#[derive(Default)]
struct Reached(Cell<Option<Box<(u8, [[f32; 4]; 3])>>>);

/// It only is about the fragments that it was made from.
impl Clone for Reached {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for Reached {
    fn fmt(&self, _: &mut std::fmt::Formatter) -> std::fmt::Result {
        Ok(())
    }
}

/// What became of placeholders in fragments that a layout kept, so that the next
/// one gets the very same fragments again.
#[derive(Default)]
struct Settled(RefCell<Option<Box<(Holder, Fragments, usize)>>>);

/// It only is about the fragments that it was made from.
impl Clone for Settled {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for Settled {
    fn fmt(&self, _: &mut std::fmt::Formatter) -> std::fmt::Result {
        Ok(())
    }
}

/// All about a containing block that its positioned boxes depend on, apart from
/// what is in it.
pub(crate) struct Holder {
    pub style: Rc<ComputedStyle>,
    /// Its border box and the area for positioned boxes, on the page.
    pub rect: Rect,
    pub area: Rect,
    pub ends: [bool; 2],
    /// The writing mode around it.
    pub writing: WritingMode,
    pub window: [f32; 2],
    pub room: [f32; 2],
    pub retries: u32,
}

impl Holder {
    fn is_same(&self, other: &Self) -> bool {
        let all = |own: &Self| (own.rect, own.area, own.ends, own.writing, own.window, own.room, own.retries);
        Rc::ptr_eq(&self.style, &other.style) && all(self) == all(other)
    }
}

/// The lines of a grid with positioned boxes deeper inside, and where its
/// content starts.
pub(crate) type PlacedLines = (Rc<GridLines>, [f32; 2]);

#[derive(Clone, Debug, Default)]
pub(crate) struct UsedTracks {
    /// Of each entry in `stretches`, or of each track if there are none.
    pub sizes: Vec<f32>,
    pub stretches: Rc<[Stretch]>,
    pub before: usize,
    pub repeats: usize,
    pub inherited: bool,
}

/// What is known about fragments without looking at each.
#[derive(Clone, Debug)]
pub struct Summary {
    /// Whether there are placeholders anywhere inside.
    pub(crate) is_open: bool,
    /// Whether everything inside is where it seems, without any clips,
    /// transforms, positioned boxes or places where scrolling should end.
    pub is_simple: bool,
    /// The left, upper, right and lower edges of all inside, if that is simple.
    pub reach: [f32; 4],
    /// Whether that has boxes in it that nobody scrolls to, see
    /// [`Fragment::is_piece`] and [`Fragment::is_empty_line`].
    pub has_hollow: bool,
    /// Whether any of these is painted with the other blocks.
    pub has_blocks: bool,
    /// Whether any float is inside, however deep.
    pub has_floats: bool,
    /// The same for what is positioned, or painted as a unit.
    pub has_layers: bool,
    /// Whether any box inside has lines that are not horizontal.
    pub(crate) has_turned: bool,
    /// Whether any box inside goes along a path.
    pub(crate) has_routes: bool,
    /// Whether any has its children somewhere in 3D.
    pub(crate) has_spaces: bool,
}

static NOTHING: Summary = Summary {
    is_open: false,
    is_simple: true,
    // Edges around nothing.
    reach: [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
    has_hollow: false,
    has_blocks: false,
    has_floats: false,
    has_layers: false,
    has_turned: false,
    has_routes: false,
    has_spaces: false,
};

impl Fragments {
    pub(crate) fn used_grid(&self) -> Option<Rc<[UsedTracks; 2]>> {
        self.0.as_ref()?.grid.clone()
    }

    pub(crate) fn grid_lines(&self) -> Option<PlacedLines> {
        self.0.as_ref()?.lines.clone()
    }

    /// In-flow items in logical reading order, before reading-order groups.
    pub fn reading_items(&self) -> Option<Rc<Vec<spook_dom::NodeId>>> {
        self.0.as_ref()?.reading.clone()
    }

    pub(crate) fn with_grid(
        list: Vec<Fragment>,
        grid: Option<Rc<[UsedTracks; 2]>>,
        reading: Option<Rc<Vec<spook_dom::NodeId>>>,
        lines: Option<PlacedLines>,
    ) -> Self {
        if grid.is_none() && reading.is_none() && lines.is_none() {
            return list.into();
        }
        let summary = Summary::of(&list);
        let (settled, reached) = Default::default();
        Self(Some(Rc::new(Inside { list, summary, grid, reading, lines, settled, reached })))
    }

    /// Used sizes, implicit tracks before the template, and auto-repeat count.
    pub fn grid_tracks(&self, rows: bool) -> Option<(Vec<f32>, usize, usize, bool)> {
        let axis = &self.0.as_ref()?.grid.as_ref()?[usize::from(!rows)];
        Some((stretch_sizes(&axis.sizes, &axis.stretches), axis.before, axis.repeats, axis.inherited))
    }

    pub fn summary(&self) -> &Summary {
        self.0.as_ref().map_or(&NOTHING, |inside| &inside.summary)
    }

    /// Where they are in memory, if there are any. As long as somebody shares
    /// them, no others are there.
    pub fn address(&self) -> Option<usize> {
        self.0.as_ref().map(|inside| Rc::as_ptr(inside).addr())
    }

    /// Changes them. All of them get copied if they are shared.
    pub(crate) fn edit<T>(&mut self, edit: impl FnOnce(&mut Vec<Fragment>) -> T) -> T {
        let Some(inside) = &mut self.0 else {
            let mut list = Vec::new();
            let result = edit(&mut list);
            *self = list.into();
            return result;
        };
        let inside = Rc::make_mut(inside);
        (inside.settled, inside.reached) = Default::default();
        let result = edit(&mut inside.list);
        if inside.list.is_empty() && inside.grid.is_none() {
            self.0 = None;
        } else {
            inside.list.shrink_to_fit();
            inside.summary = Summary::of(&inside.list);
        }
        result
    }

    /// What came out the last time that the placeholders in here were replaced for
    /// such a holder, and how many there were.
    pub(crate) fn settled(&self, holder: &Holder) -> Option<(Self, usize)> {
        let settled = self.0.as_ref()?.settled.0.borrow();
        let (last, result, count) = settled.as_deref()?;
        last.is_same(holder).then(|| (result.clone(), *count))
    }

    pub(crate) fn keep_settled(&self, holder: Holder, result: Self, count: usize) {
        if let Some(inside) = &self.0 {
            inside.settled.0.replace(Some(Box::new((holder, result, count))));
        }
    }

    /// What [`Self::keep_reached`] got last, if it was for the same case.
    pub fn reached(&self, case: u8) -> Option<[[f32; 4]; 3]> {
        let inside = self.0.as_ref()?;
        let known = inside.reached.0.take();
        let result = known.as_deref().filter(|(of, _)| *of == case).map(|(_, reach)| *reach);
        inside.reached.0.set(known);
        result
    }

    pub fn keep_reached(&self, case: u8, reach: [[f32; 4]; 3]) {
        if let Some(inside) = &self.0 {
            inside.reached.0.set(Some(Box::new((case, reach))));
        }
    }

    pub(crate) fn into_vec(self) -> Vec<Fragment> {
        let Some(inside) = self.0 else { return Vec::new() };
        Rc::try_unwrap(inside).map_or_else(|inside| inside.list.clone(), |inside| inside.list)
    }
}

impl Summary {
    fn of(list: &[Fragment]) -> Self {
        let mut all = NOTHING.clone();
        for child in list {
            let (rect, inside) = (child.rect, child.children.summary());
            all.is_open |= inside.is_open || matches!(child.content, FragmentContent::OutOfFlow(_));
            all.is_simple &= inside.is_simple && child.is_simple();
            all.has_hollow |= inside.has_hollow || child.is_piece() || child.is_empty_line();
            let painted = child.painted();
            all.has_blocks |= painted == Painted::Block;
            all.has_floats |= inside.has_floats || painted == Painted::Float;
            all.has_layers |= inside.has_layers || painted == Painted::Layer;
            all.has_turned |= inside.has_turned || child.is_turned();
            all.has_routes |= inside.has_routes || child.style.route().is_some();
            all.has_spaces |= inside.has_spaces || child.style.holds_space();
            let [left, top, right, bottom] = inside.reach;
            // Pieces of inline boxes only stand for the blocks in them, which can
            // be somewhere else.
            let own = if child.is_piece() { NOTHING.reach } else { [0.0, 0.0, rect.width, rect.height] };
            all.reach = [
                all.reach[0].min(rect.x + left.min(own[0])),
                all.reach[1].min(rect.y + top.min(own[1])),
                all.reach[2].max(rect.x + right.max(own[2])),
                all.reach[3].max(rect.y + bottom.max(own[3])),
            ];
        }
        all
    }
}

impl From<Vec<Fragment>> for Fragments {
    fn from(mut list: Vec<Fragment>) -> Self {
        if list.is_empty() {
            return Self::default();
        }
        // These stay for as long as the page, and most are alone in a list that
        // has room for four.
        list.shrink_to_fit();
        let summary = Summary::of(&list);
        let (settled, reached) = Default::default();
        Self(Some(Rc::new(Inside {
            list,
            summary,
            grid: None,
            reading: None,
            lines: None,
            settled,
            reached,
        })))
    }
}

impl std::ops::Deref for Fragments {
    type Target = [Fragment];

    fn deref(&self) -> &[Fragment] {
        self.0.as_ref().map_or(&[], |inside| &inside.list)
    }
}

impl<'a> IntoIterator for &'a Fragments {
    type Item = &'a Fragment;
    type IntoIter = std::slice::Iter<'a, Fragment>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A positioned piece of a box. An inline box has one fragment per line.
#[derive(Clone, Debug)]
pub struct Fragment {
    /// The element that generated this, for hit testing. Anonymous boxes have
    /// none; text has its parent element.
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    /// The border box, relative to the parent fragment's border box.
    pub rect: Rect,
    /// Borders actually present: a box split across lines loses its inner ones.
    pub border: Edges<f32>,
    /// Whether this holds the start and the end of its box. The corners of a
    /// box that goes on in another line are square there.
    pub ends: [bool; 2],
    pub content: FragmentContent,
    pub children: Fragments,
    /// Set if this is just a piece of a box, or the box goes on elsewhere.
    pub cut: Option<Box<Cut>>,
    pub(crate) breaking: Option<Box<Breaking>>,
    /// Set for boxes that scroll, and for some of those that stick.
    pub scrolling: Option<Box<Scrolling>>,
}

/// What layout knows about a box that scrolling needs.
#[derive(Clone, Debug, Default)]
pub struct Scrolling {
    /// Column box relative to this child, and number of siblings in the piece
    /// (including this one). Recorded on the first child of each column.
    pub column: Option<(Rect, usize)>,
    /// What shows of lines that end in an ellipsis, unless they are scrolled or
    /// edited. The actual children always have all of the text, for scrolling,
    /// caret positions and the size of the boxes.
    pub abbreviated: Option<Fragments>,
    /// A point where the content ends that is in the flow, with margins and
    /// padding, from the corner of the box.
    pub end: [f32; 2],
    /// The length that percentages in its margins and padding refer to, for
    /// one that has any and is in a grid area.
    pub basis: Option<f32>,
    /// Set for boxes that are placed next to another one.
    pub anchored: Option<Anchored>,
    /// What the path is in that the box goes along.
    pub(crate) route: Option<Box<Around>>,
    /// Where the box is if others share a 3D space with it.
    pub(crate) in_space: Option<InSpace>,
}

/// A box in a 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InSpace {
    /// What the transform comes to as seen from the front, if it has one.
    pub flat: Option<[f32; 6]>,
    /// How close to the viewer the middle of it is.
    pub depth: f32,
    /// Whether only what is inside shows, as this one is seen from behind.
    pub is_away: bool,
}

/// How a box was placed next to another one.
#[derive(Clone, Debug)]
pub struct Anchored {
    /// Index in the declared fallback list, absent for the base placement.
    pub fallback: Option<usize>,
    /// What it moves along with when that scrolls.
    pub anchor: Option<NodeId>,
    /// Whether it does so across and down.
    pub axes: [bool; 2],
    /// How far that had already moved for this layout.
    pub moved: [f32; 2],
    /// Its style with lengths in place of all that is about anchors.
    pub style: Rc<ComputedStyle>,
    /// The size of what it was placed in, on the page.
    pub around: [f32; 2],
    /// How much room there is above, right, below and left, if it would go
    /// somewhere else or not show without that.
    pub room: Option<[f32; 4]>,
    /// Whether it does not show without room.
    pub needs_room: bool,
    /// The anchor that it does not show without.
    pub needs: Option<NodeId>,
    /// Whether it does not show as there is no anchor.
    pub is_lost: bool,
}

/// The box that a fragment is a piece of.
#[derive(Clone, Debug)]
pub struct Cut {
    /// All of it, without its children.
    pub whole: Rc<Fragment>,
    /// Where this piece starts in it.
    pub at: [f32; 2],
    /// Set for a fieldset with a legend over its border. That has more room than
    /// the box with the border, and starts further up.
    pub legend: Option<OverBorder>,
}

/// The legend over the border of a fieldset.
#[derive(Clone, Copy, Debug)]
pub struct OverBorder {
    pub node: Option<NodeId>,
    /// Where the border does not show behind it, from the corner of the whole
    /// box.
    pub gap: Rect,
}

impl Fragment {
    /// A box with nothing in it.
    pub(crate) fn plain(style: Rc<ComputedStyle>, rect: Rect) -> Self {
        Self {
            node: None,
            style,
            rect,
            border: Edges::default(),
            ends: [true; 2],
            content: FragmentContent::Box,
            children: Fragments::default(),
            cut: None,
            breaking: None,
            scrolling: None,
        }
    }

    /// Whether this is a block that stands for a piece of the inline box that it
    /// splits.
    pub fn is_piece(&self) -> bool {
        self.ends == [false; 2] && self.style.display == Display::Block
    }

    /// Whether this is only there for the boxes of empty elements next to a block.
    /// It has no line, so nobody sees it or scrolls there.
    /// Positioned boxes can still be in those elements.
    pub fn is_empty_line(&self) -> bool {
        self.node.is_none()
            && self.is_box()
            && self.style.display == Display::Block
            && self.rect.height <= 0.0
            && self.children.iter().all(Self::is_empty_inline)
    }

    /// Whether this is an inline box without any size, as on such a line.
    pub fn is_empty_inline(&self) -> bool {
        self.is_box()
            && self.style.display == Display::Inline
            && self.rect.width <= 0.0
            && self.rect.height <= 0.0
    }

    /// The same box without anything in it.
    pub fn shell(&self) -> Self {
        let mut shell = Self { content: self.content.clone(), ..Self::plain(self.style.clone(), self.rect) };
        (shell.node, shell.border, shell.ends) = (self.node, self.border, self.ends);
        if let Some(route) = self.scrolling.as_ref().and_then(|scrolling| scrolling.route.clone()) {
            shell.scrolling.get_or_insert_default().route = Some(route);
        }
        if let Some(in_space) = self.in_space() {
            shell.scrolling.get_or_insert_default().in_space = Some(in_space);
        }
        shell
    }

    /// The legend that this shows over its border, if this is a fieldset with one.
    pub fn legend(&self) -> Option<&OverBorder> {
        self.cut.as_deref()?.legend.as_ref()
    }

    /// Whether a child is that legend. It is outside of what this clips and
    /// scrolls.
    pub fn is_legend(&self, child: &Self) -> bool {
        child.node.is_some() && self.legend().is_some_and(|legend| legend.node == child.node)
    }

    /// Whether other pieces of the box are somewhere else, as layout sees it.
    pub(crate) fn is_split(&self) -> bool {
        self.cut.as_deref().is_some_and(|Cut { whole, at: [_, y], legend }| {
            legend.is_none() || *y > 0.0 || y + self.rect.height < whole.rect.height - 0.01
        })
    }

    /// Changes how high this is, along with the box that has the border of a
    /// fieldset.
    pub(crate) fn set_height(&mut self, height: f32) {
        let more = height - self.rect.height;
        self.rect.height = height;
        if let Some(cut) = self.cut.as_deref_mut().filter(|cut| cut.legend.is_some() && more != 0.0) {
            Rc::make_mut(&mut cut.whole).rect.height += more;
        }
    }

    pub(crate) fn shift(&mut self, [x, y]: [f32; 2]) {
        self.rect = self.rect.translate(x, y);
    }

    /// Moves a relatively positioned box. One that is yet to be cut only moves
    /// after that.
    pub(crate) fn relate(&mut self, by: [f32; 2]) {
        match &mut self.breaking {
            Some(breaking) => breaking.moved = by,
            None => self.shift(by),
        }
    }

    /// Whether what is right inside sees the page turned.
    pub(crate) fn is_turned(&self) -> bool {
        self.style.writing.is_vertical() || self.style.upright.is_some()
    }

    /// Whether this is a positioned box without any size. Nobody has to scroll to
    /// one, only to what is in it.
    pub fn is_empty_place(&self) -> bool {
        self.style.position != Position::Static
            && self.is_box()
            && self.rect.width == 0.0
            && self.rect.height == 0.0
    }

    /// Whether its content is where it seems, and it goes along with what is
    /// around it.
    pub fn is_simple(&self) -> bool {
        let style = &self.style;
        !style.position.leaves_flow()
            && style.position != Position::Sticky
            && !self.is_empty_place()
            && style.transform.is_none()
            && (!style.clips_overflow() || self.is_picture() || self.hides_nothing())
            && !style.containment(self.is_replaced()).paint
            && !style.is_layout_contained()
            && style.scroll.snap_align == [None; 2]
    }

    /// Whether this has nothing in it that it could cut off, now or once somebody
    /// scrolls. That is so for most controls.
    pub fn hides_nothing(&self) -> bool {
        let style = &self.style;
        self.children.is_empty() && !style.overflow_x.scrolls() && !style.overflow_y.scrolls()
    }

    pub fn painted(&self) -> Painted {
        let style = &self.style;
        match (&self.content, style.display) {
            (FragmentContent::Text { .. }, _) => Painted::Inline,
            _ if style.position != Position::Static || self.is_stacking_context() => Painted::Layer,
            _ if style.is_item => Painted::Atomic,
            _ if style.float != Float::None => Painted::Float,
            (_, Display::Inline) => Painted::Inline,
            (
                _,
                Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineGridLanes
                | Display::InlineGridLanesPair
                | Display::InlineTable
                | Display::InlineMath,
            ) => Painted::Atomic,
            _ => Painted::Block,
        }
    }

    /// Whether this is a whole box, which others can be positioned in.
    /// How it was placed, if that was next to another box.
    pub fn anchored(&self) -> Option<&Anchored> {
        self.scrolling.as_ref()?.anchored.as_ref()
    }

    pub fn is_box(&self) -> bool {
        matches!(self.content, FragmentContent::Box | FragmentContent::Track(_))
    }

    pub fn is_replaced(&self) -> bool {
        matches!(self.content, FragmentContent::Replaced { .. })
    }

    /// Whether this is replaced and has no boxes in it.
    pub fn is_picture(&self) -> bool {
        self.is_replaced() && self.children.is_empty()
    }

    /// Whether this is painted as a unit, with its own order of layers.
    pub fn is_stacking_context(&self) -> bool {
        self.style.is_stacking_context() || (self.is_replaced() && self.style.is_transformed())
    }

    /// The transform of the box and what is in it, around its top left corner.
    pub fn transform(&self) -> Option<[f32; 6]> {
        if let Some(flat) = self.in_space().and_then(|own| own.flat) {
            return Some(flat);
        }
        let (transform, area, placed) = self.own_transform()?;
        Some(transform.matrix_along(area, placed.as_ref()))
    }

    /// The same with its depth, and without what a 3D space around it does.
    pub(crate) fn deep_transform(&self) -> Option<Matrix> {
        let (transform, area, placed) = self.own_transform()?;
        Some(transform.deep_along(area, placed.as_ref()))
    }

    fn in_space(&self) -> Option<InSpace> {
        self.scrolling.as_ref()?.in_space
    }

    /// How close to the viewer the box is, if others share a 3D space with it.
    pub fn depth(&self) -> Option<f32> {
        self.in_space().map(|own| own.depth)
    }

    /// Whether only the boxes inside show that are in the same 3D space.
    pub fn is_away(&self) -> bool {
        self.in_space().is_some_and(|own| own.is_away)
    }

    /// The transform with the area that it goes by, and the place on a path.
    fn own_transform(&self) -> Option<(&TransformStyle, [f32; 4], Option<Placed>)> {
        let transform = self.style.transform.as_ref()?;
        let is_box = self.is_box() && self.style.display != Display::Inline;
        if !is_box && !self.is_replaced() {
            return None;
        }
        let Rect { width, height, .. } = self.rect;
        let around = self.scrolling.as_ref().and_then(|scrolling| scrolling.route.as_deref());
        let placed = self
            .style
            .route()
            .zip(around)
            .map(|((route, origins), around)| place(route, origins, around, [width, height]));
        let area = match self.style.svg.word(SvgProperty::TransformBox) {
            "content-box" | "fill-box" => self.content_area(),
            _ => [0.0, 0.0, width, height],
        };
        Some((transform, area, placed))
    }

    /// The content box, `[x, y, width, height]`, from the corner of this one.
    // Known gap: percentages in the padding are of this box, not of the one around it.
    pub fn content_area(&self) -> [f32; 4] {
        let Rect { width, height, .. } = self.rect;
        let (border, padding) = (self.border, &self.style.padding);
        let left = border.left + padding.left.resolve_size(width);
        let top = border.top + padding.top.resolve_size(width);
        let right = border.right + padding.right.resolve_size(width);
        let bottom = border.bottom + padding.bottom.resolve_size(width);
        [left, top, (width - left - right).max(0.0), (height - top - bottom).max(0.0)]
    }

    /// The sides of the box that this has, and not another piece of it.
    pub fn own_sides(&self) -> Edges<bool> {
        let [left, right] = self.ends;
        let mut sides = Edges { top: true, right, bottom: true, left };
        if self.style.writing.is_vertical() {
            sides = turn(sides, self.style.writing, WritingMode::HorizontalTb);
        }
        if let Some(Cut { whole, at: [x, y], .. }) = self.cut.as_deref() {
            sides.left &= *x <= 0.0;
            sides.top &= *y <= 0.0;
            sides.right &= x + self.rect.width >= whole.rect.width - 0.01;
            sides.bottom &= y + self.rect.height >= whole.rect.height - 0.01;
        }
        sides
    }

    pub fn corner_radii(&self) -> Radii {
        let whole = self.cut.as_ref().map_or(self.rect, |cut| cut.whole.rect);
        let Edges { top, right, bottom, left } = self.own_sides();
        let corners = [top && left, top && right, bottom && right, bottom && left];
        self.style.radii_of(corners, whole.width, whole.height)
    }

    /// How this box clips its content, if it does:
    /// <https://drafts.csswg.org/css-overflow/#overflow-properties>
    pub fn clip(&self) -> Option<Clip> {
        let style = &self.style;
        let is_box = matches!(self.content, FragmentContent::Box | FragmentContent::Replaced { .. })
            && (style.display != Display::Inline || self.is_replaced());
        let all = style.containment(self.is_replaced()).paint;
        if !is_box || !(all || style.clips_overflow()) {
            return None;
        }
        let mut edge = self.border;
        if style.clip_margin != ClipMargin::default() {
            let insets = style.clip_insets(edge, self.rect.width, self.is_replaced());
            // The rest of the box goes on beyond where it is cut.
            let own = self.own_sides();
            let pick = |own, inset, border| if own { inset } else { border };
            edge = Edges {
                top: pick(own.top, insets.top, edge.top),
                right: pick(own.right, insets.right, edge.right),
                bottom: pick(own.bottom, insets.bottom, edge.bottom),
                left: pick(own.left, insets.left, edge.left),
            };
        }
        let Edges { top, right, bottom, left } = edge;
        let mut rect = Rect {
            x: self.rect.x + left,
            y: self.rect.y + top,
            width: (self.rect.width - left - right).max(0.0),
            height: (self.rect.height - top - bottom).max(0.0),
        };
        let sides = [top, right, bottom, left];
        let mut radii = match sides.iter().all(|side| *side >= 0.0) {
            true => self.corner_radii().inset(sides),
            false => self.corner_radii().grown(sides.map(|side| -side), [self.rect.width, self.rect.height]),
        };
        // `clip` can leave the other axis open.
        const FAR: f32 = 1e6;
        if self.is_piece() {
            // This is where a clamped box ends, see `crate::clamp`. The lower edge
            // stays exact if the upper one is not too far away.
            (rect.y, rect.height) = (rect.y - 1e4, rect.height + 1e4);
        }
        if style.overflow_x == Overflow::Visible && !all {
            (rect.x, rect.width, radii) = (rect.x - FAR, rect.width + 2.0 * FAR, Default::default());
        }
        if style.overflow_y == Overflow::Visible && !all {
            (rect.y, rect.height, radii) = (rect.y - FAR, rect.height + 2.0 * FAR, Default::default());
        }
        Some(Clip { rect, radii })
    }
}
