//! Box generation: <https://drafts.csswg.org/css-display/#box-generation>

use crate::block::Cache;
use crate::controls::{ControlText, EMPTY, FILE_BUTTON, columns, control_text};
use crate::generated::{Counters, first_letter};
use crate::math;
use crate::math::Formula;
use crate::replaced::{Natural, embedded_size};
use crate::reuse::{Boxes, Made};
use crate::ruby;
use crate::table::{self, Captioned, Table};
use crate::turn::{change, combined, inner_style, outer_style};
use crate::{Input, Origin, Picture, Pictures};
use spook_css::align::Alignment;
use spook_css::content::{Content, ContentItem};
use spook_css::image::Image;
use spook_css::math::italic;
use spook_css::ruby::Role;
use spook_css::text::{TextIndent, TextTransform};
use spook_css::writing::Combine;
use spook_css::{
    ClipMargin, Color, ComputedStyle, CounterStyles, Display, Edges, FlexStyle, Float, Gauge,
    LengthPercentage, ListStyle, Overflow, Parts, Position, Size, StyleMap, TextAlign, UnicodeBidi,
    WhiteSpace, WritingMode,
};
use spook_dom::forms::range::Slider;
use spook_dom::{Document, Element, Namespace, NodeId};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Elements in more others than this have no boxes, as laying them out would need
/// more stack than there is. The HTML parser does not nest them deeper either.
pub const MAX_DEPTH: usize = 512;

pub struct BoxNode {
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    pub content: BoxContent,
    /// The natural size of an element drawn as a picture.
    pub replaced: Option<Natural>,
    /// The address of that picture, if it is not the element's own.
    pub picture: Option<Rc<str>>,
    /// The marker of a list item, if it hangs beside it.
    pub marker: Option<Marker>,
    /// What is different on the first line of the inline content.
    pub first_line: Option<Box<FirstLine>>,
    /// The legend that goes over the border of a fieldset.
    pub legend: Option<Rc<Self>>,
    /// How many letters a text control has room for by itself, whatever is in
    /// it.
    pub columns: Option<u32>,
    /// Range controls have intrinsic dimensions but can stretch on either axis.
    pub control: Option<[f32; 2]>,
    /// Buttons are never wider than what is in them by themselves.
    pub is_button: bool,
    /// Whether the content is centered vertically.
    pub is_centered: bool,
    /// Whether this is text in the place of one letter.
    pub is_combined: bool,
    /// Whether this is a first letter that is several lines high.
    pub is_letter: bool,
    /// Whether this block is a piece of the inline box that it splits, or in one.
    pub is_piece: bool,
    pub is_in_inline: Cell<bool>,
    pub cache: Cache,
}

/// The first line of one or more blocks in each other that have a `::first-line`.
#[derive(Clone)]
pub struct FirstLine {
    /// That of the block with the line, as far as the line is concerned.
    pub style: Rc<ComputedStyle>,
    /// All of the content the way it looks on that line, in the same order. The
    /// boxes of the blocks go around it if they show.
    pub items: Vec<InlineItem>,
    /// How many blocks this is the first line of.
    blocks: usize,
}

/// What hangs beside a list item.
#[derive(Clone)]
pub struct Marker {
    pub style: Rc<ComputedStyle>,
    pub content: Vec<InlineItem>,
}

/// A block container holds either blocks or inline content, never both. A flex or
/// grid container only holds items.
#[derive(Clone)]
pub enum BoxContent {
    Blocks(Vec<Rc<BoxNode>>),
    Inlines(Vec<InlineItem>),
    Flex(Vec<Rc<BoxNode>>),
    Grid(Vec<Rc<BoxNode>>),
    Table(Box<Table>),
    Captioned(Box<Captioned>),
    /// The content of a box whose writing mode is not the one around it, which
    /// comes second.
    Turned(Rc<BoxNode>, WritingMode),
    /// What is in a part of a table, until it moves to the table itself.
    Parts(Vec<Rc<BoxNode>>),
    Math(Box<Formula>),
    /// A part of a text with its notes.
    Ruby(Box<ruby::Column>),
    /// The `<foreignObject>` elements in an `<svg>`.
    Foreign(Vec<Rc<BoxNode>>),
}

#[derive(Clone)]
pub enum InlineItem {
    Text {
        text: String,
        node: Option<NodeId>,
        style: Rc<ComputedStyle>,
        origin: Option<Origin>,
    },
    /// `node` is what makes it.
    LineBreak {
        node: NodeId,
        style: Rc<ComputedStyle>,
    },
    /// `start` and `end` are unset where a block inside cuts the box in two.
    Open {
        node: NodeId,
        style: Rc<ComputedStyle>,
        start: bool,
    },
    Close {
        end: bool,
    },
    Atomic(Rc<BoxNode>),
    /// Absolutely positioned. Its place here only matters if it has no other.
    OutOfFlow(Rc<BoxNode>),
    Float(Rc<BoxNode>),
}

impl Clone for BoxNode {
    /// The copy knows nothing about earlier layouts.
    fn clone(&self) -> Self {
        self.with_style(self.style.clone())
    }
}

impl BoxNode {
    /// Whether it is a control with a size of its own that is not from any text.
    pub fn is_sized_control(&self) -> bool {
        self.control.is_some() || self.columns.is_some()
    }

    /// Whether it gets as narrow as it has to if it follows the width around it:
    /// <https://drafts.csswg.org/css-sizing-3/#compressible-replaced-elements>
    pub fn is_compressible(&self) -> bool {
        self.replaced.is_some() || self.is_sized_control()
    }

    /// The content of a box whose lines go across those around it.
    pub fn across(&self) -> Option<&Self> {
        match &self.content {
            BoxContent::Turned(inner, around)
                if inner.style.writing.is_vertical() != around.is_vertical() =>
            {
                Some(inner)
            }
            _ => None,
        }
    }

    /// How many boxes in each other there are from here on whose lines go across
    /// those around them, this one included.
    #[inline(never)]
    pub fn turns(&self) -> u8 {
        if let Some(known) = self.cache.turns.get() {
            return known;
        }
        let most = |boxes: &[Rc<BoxNode>]| boxes.iter().map(|node| node.turns()).max().unwrap_or(0);
        let inside = match &self.content {
            BoxContent::Blocks(boxes)
            | BoxContent::Flex(boxes)
            | BoxContent::Grid(boxes)
            | BoxContent::Parts(boxes) => most(boxes),
            BoxContent::Inlines(items) => {
                let boxes = items.iter().filter_map(|item| match item {
                    InlineItem::Atomic(node) | InlineItem::Float(node) => Some(node.turns()),
                    _ => None,
                });
                boxes.max().unwrap_or(0)
            }
            BoxContent::Table(table) => table.cells.iter().map(|cell| cell.node.turns()).max().unwrap_or(0),
            BoxContent::Captioned(parts) => {
                parts.table.turns().max(most(&parts.top)).max(most(&parts.bottom))
            }
            BoxContent::Turned(inner, _) => inner.turns(),
            BoxContent::Math(_) | BoxContent::Ruby(_) | BoxContent::Foreign(_) => 0,
        };
        let turns = inside.saturating_add(u8::from(self.across().is_some()));
        self.cache.turns.set(Some(turns));
        turns
    }

    /// Whether this has so many of those in each other that how wide it is does
    /// not go by the height of what is around it. Each could have a width for
    /// every height, and ask for as many again of the next.
    pub fn turns_too_often(&self) -> bool {
        const MOST: u8 = 3;
        self.across().is_some() && self.turns() > MOST
    }

    pub fn formula(&self) -> Option<&Formula> {
        match &self.content {
            BoxContent::Math(formula) => Some(formula),
            _ => None,
        }
    }

    /// Whether this only has text or blocks in it.
    pub fn is_plain(&self) -> bool {
        matches!(self.content, BoxContent::Inlines(_) | BoxContent::Blocks(_))
    }
}

impl InlineItem {
    /// Whether blocks could hold this just as well.
    fn is_aside(&self) -> bool {
        matches!(self, Self::OutOfFlow(_) | Self::Float(_))
    }
}

pub enum Item {
    Inline(InlineItem),
    Block(Rc<BoxNode>),
    /// A part of a table.
    Part(Rc<BoxNode>),
    /// A part of ruby, until the element with all of them puts them together.
    Ruby(Box<ruby::Part>),
}

/// Makes the box of the root element and all in it. Also returns whether any
/// text is vertical.
pub fn build(
    document: &Document,
    root: NodeId,
    styles: &StyleMap,
    counter_styles: &CounterStyles,
    pictures: Pictures,
    boxes: &mut Boxes,
) -> Option<(BoxNode, bool, bool, [Overflow; 2])> {
    let own;
    let (root, style) = if is_foreign(document, root) {
        own = foreign_style(styles.get(&root)?);
        (root, &own)
    } else {
        let root = document.children(root).find(|n| document.element(*n).is_some())?;
        (root, styles.get(&root)?)
    };
    let body = document
        .children(root)
        .find(|n| document.element(*n).is_some_and(|e| e.name == "body"))
        .and_then(|body| Some((body, styles.get(&body)?)));
    // The window clips and scrolls in place of the root element, or else the body:
    // <https://drafts.csswg.org/css-overflow/#overflow-propagation>
    let mut adjusted = Vec::new();
    let mut window = [Overflow::Auto; 2];
    for (node, style) in std::iter::once((root, style)).chain(body) {
        let contained = style.is_contained() || styles[&root].is_contained();
        // Without a box there is nothing to pass on.
        let has_box = !matches!(style.display, Display::None | Display::Contents);
        if adjusted.is_empty() && style.clips_overflow() && (node == root || !contained && has_box) {
            window = [style.overflow_x, style.overflow_y].map(|overflow| match overflow {
                Overflow::Visible => Overflow::Auto,
                Overflow::Clip => Overflow::Hidden,
                overflow => overflow,
            });
            let mut style = (**style).clone();
            (style.overflow_x, style.overflow_y) = (Overflow::Visible, Overflow::Visible);
            adjusted.push((node, Rc::new(style)));
        }
    }
    // The writing mode of the body is that of the page:
    // <https://drafts.csswg.org/css-writing-modes/#principal-flow>
    let mut writing = style.writing;
    if let Some((_, body)) = body
        && (body.writing, body.rtl) != (style.writing, style.rtl)
        && !body.is_contained()
        && !style.is_contained()
    {
        let known = adjusted.iter().position(|(node, _)| *node == root);
        let mut own = (**known.map_or(style, |known| &adjusted[known].1)).clone();
        (own.writing, own.rtl) = (body.writing, body.rtl);
        adjusted.retain(|(node, _)| *node != root);
        adjusted.push((root, Rc::new(own)));
        writing = body.writing;
    }
    let mut builder = Builder {
        document,
        styles,
        pictures,
        adjusted,
        writing,
        has_vertical: writing.is_vertical(),
        is_volatile: false,
        has_foreign: false,
        counters: Counters::new(document, styles),
        counter_styles,
        letter: None,
        boxes,
        body: body.map(|(body, _)| body),
        collapses: false,
        rtl: false,
        legend: Legend::No,
        in_ruby: false,
    };
    if style.display == Display::None {
        return None;
    }
    builder.counters.enter(Some(root), style);
    let root = builder.container(Source::Element(root), style);
    Some((root, builder.has_vertical, builder.has_foreign, window))
}

/// Builds a box in the margin of a page, and tells whether something in it is
/// vertical. `values` are those of all counters.
pub fn build_margin(
    input: &Input,
    style: &Rc<ComputedStyle>,
    values: HashMap<Rc<str>, i32>,
    boxes: &mut Boxes,
) -> Option<(BoxNode, bool)> {
    let Input { document, root, styles, counter_styles, sources, .. } = *input;
    let root = document.children(root).find(|n| document.element(*n).is_some())?;
    let mut builder = Builder {
        document,
        styles,
        pictures: sources.pictures,
        adjusted: Vec::new(),
        writing: WritingMode::HorizontalTb,
        has_vertical: false,
        is_volatile: false,
        has_foreign: false,
        counters: Counters::in_margin(document, styles, values),
        counter_styles,
        letter: None,
        boxes,
        body: None,
        collapses: false,
        rtl: false,
        legend: Legend::No,
        in_ruby: false,
    };
    let mut node = builder.container(Source::Generated(root), style);
    // It is no part of the element.
    node.node = None;
    Some((node, builder.has_vertical))
}

/// How many styles of a grid are remembered that it had in shared tracks.
const MAX_BOUND: usize = 4;

impl BoxNode {
    pub fn new(node: Option<NodeId>, style: Rc<ComputedStyle>, mut content: BoxContent) -> Self {
        // Nothing is added to these anymore, and they stay as long as the page.
        match &mut content {
            BoxContent::Blocks(boxes) | BoxContent::Flex(boxes) | BoxContent::Grid(boxes) => {
                boxes.shrink_to_fit();
            }
            BoxContent::Inlines(items) => items.shrink_to_fit(),
            _ => {}
        }
        Self {
            node,
            style,
            content,
            replaced: None,
            picture: None,
            marker: None,
            first_line: None,
            legend: None,
            columns: None,
            control: None,
            is_button: false,
            is_centered: false,
            is_combined: false,
            is_letter: false,
            is_piece: false,
            is_in_inline: Cell::new(false),
            cache: Cache::default(),
        }
    }

    /// Whether no element asked for this block.
    pub fn is_anonymous(&self) -> bool {
        self.is_piece || self.node.is_none() && self.style.display == Display::Block
    }

    /// The same box with another style.
    pub fn with_style(&self, style: Rc<ComputedStyle>) -> Self {
        Self {
            node: self.node,
            style,
            content: self.content.clone(),
            replaced: self.replaced,
            picture: self.picture.clone(),
            marker: self.marker.clone(),
            first_line: self.first_line.clone(),
            legend: self.legend.clone(),
            columns: self.columns,
            control: self.control,
            is_button: self.is_button,
            is_centered: self.is_centered,
            is_combined: self.is_combined,
            is_letter: self.is_letter,
            is_piece: self.is_piece,
            is_in_inline: self.is_in_inline.clone(),
            cache: Cache::default(),
        }
    }

    /// The same grid with the style that it has in the tracks it shares, which one
    /// inside a turned box needs too. Those often stay the same from one
    /// measurement to the next, and so does what is known about the box then.
    /// Otherwise the work would double with each nested one.
    pub fn bind(&self, style: ComputedStyle) -> Rc<Self> {
        let mut known = self.cache.bound.borrow_mut();
        if let Some(bound) = known.iter().find(|bound| *bound.style == style) {
            return bound.clone();
        }
        let mut bound = self.with_style(Rc::new(style));
        if let BoxContent::Turned(inner, _) = &mut bound.content {
            let mut own = (*inner.style).clone();
            own.grid = bound.style.grid.clone();
            own.flex = bound.style.flex.clone();
            *inner = Rc::new(inner.with_style(Rc::new(own)));
        }
        let bound = Rc::new(bound);
        if known.len() == MAX_BOUND {
            known.remove(0);
        }
        known.push(bound.clone());
        bound
    }
}

/// Whether an element is a `<foreignObject>`.
pub fn is_foreign(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.namespace == Namespace::Svg && e.name == "foreignObject")
}

/// The style of the box for a `<foreignObject>`. Its place and its effects are
/// up to the drawing around it.
fn foreign_style(style: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    change(style, |style| {
        style.display = Display::FlowRoot;
        (style.position, style.float) = (Position::Static, Float::None);
        style.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
        style.padding = Edges::all(LengthPercentage::ZERO);
        (style.border_width, style.background) = Default::default();
        style.background_color = Color::TRANSPARENT;
        (style.width, style.height) = (Size::Auto, Size::Auto);
        (style.min_width, style.min_height) = (Size::Auto, Size::Auto);
        (style.max_width, style.max_height) = (Size::Auto, Size::Auto);
        (style.opacity, style.blend_mode) = (1.0, Default::default());
        (style.filters, style.mask, style.clip_path) = (None, None, None);
    })
}

struct Builder<'a> {
    document: &'a Document,
    styles: &'a StyleMap,
    pictures: Pictures<'a>,
    /// The styles of elements whose overflow or writing mode is the window's.
    adjusted: Vec<(NodeId, Rc<ComputedStyle>)>,
    /// How the boxes that are being made see the page.
    writing: WritingMode,
    has_vertical: bool,
    /// Whether some box depends on what nobody keeps track of: how much room
    /// there is on the screen, if its lines go across those around it, or what
    /// is in a picture that text flows around.
    is_volatile: bool,
    has_foreign: bool,
    counters: Counters<'a>,
    counter_styles: &'a CounterStyles,
    /// The style for the first letter of the block around, until it is found.
    letter: Option<Rc<ComputedStyle>>,
    /// Those from before.
    boxes: &'a mut Boxes,
    body: Option<NodeId>,
    /// Whether the table around changes the styles of its cells.
    collapses: bool,
    /// The direction of the block around.
    rtl: bool,
    legend: Legend,
    /// Whether parts of ruby are where they belong.
    in_ruby: bool,
}

/// Whether the box that is being made shows a legend over its border.
enum Legend {
    No,
    /// The first one that is found in it will be that.
    Wanted,
    Found(Rc<BoxNode>),
}

/// Where the content of a box comes from.
#[derive(Clone, Copy)]
enum Source {
    Element(NodeId),
    /// The `content` property of a pseudo-element of this element.
    Generated(NodeId),
    /// All in this `<details>` but its summary, or in the picker of this
    /// `<select>`.
    Details(NodeId),
}

impl Source {
    fn node(self) -> NodeId {
        match self {
            Self::Element(node) | Self::Generated(node) | Self::Details(node) => node,
        }
    }
}

type OpenBoxes = Vec<(NodeId, Rc<ComputedStyle>)>;

impl Builder<'_> {
    /// The text of a form control, or of a picture that is missing. Not inlined,
    /// as that would make the stack frames of nested boxes larger.
    #[inline(never)]
    fn stand_in(&self, id: NodeId, style: &Rc<ComputedStyle>) -> Option<Item> {
        if style.is_base_select() {
            return None;
        }
        let shown = self.document.element(id).and_then(replacement_text);
        let ControlText { text, is_placeholder } = shown.or_else(|| control_text(self.document, id))?;
        let part = style.parts.as_ref().and_then(|parts| parts.placeholder.as_ref());
        // Without a placeholder there is still the line where the text begins.
        let is_line = text.chars().eq([EMPTY]);
        let style = match part.filter(|_| is_placeholder && !is_line) {
            // How high its line is does not apply to a placeholder:
            // <https://github.com/w3c/csswg-drafts/issues/5379>
            Some(part) if part.opacity < 1.0 || part.line_height != style.line_height => {
                let mut part = (**part).clone();
                part.line_height = style.line_height;
                part.color.a = (f32::from(part.color.a) * part.opacity.min(1.0)).round() as u8;
                part.into()
            }
            part => part.unwrap_or(style).clone(),
        };
        Some(Item::Inline(InlineItem::Text { text, node: Some(id), style, origin: None }))
    }

    /// Adds the track of a slider with the thumb in it, if the page says what one
    /// of them looks like. What is on both sides of the thumb shares the room, so
    /// that it is where the value is.
    #[inline(never)]
    fn slider(&self, id: NodeId, style: &Rc<ComputedStyle>, items: &mut Vec<Item>) {
        let [track, thumb] = style.slider_parts();
        let Some(element) = self.document.element(id).filter(|_| track.is_some() || thumb.is_some()) else {
            return;
        };
        let slider = Slider::new(element);
        let at = slider.fraction(slider.sanitize(&self.document.control_value(id))) as f32;
        let plain = || {
            let mut plain = ComputedStyle::inheriting(style);
            plain.display = Display::Block;
            Rc::new(plain)
        };
        let turned = |part: &Rc<ComputedStyle>| match self.writing.is_vertical() {
            true => part.turned(self.writing),
            false => part.clone(),
        };
        let track = track.map_or_else(plain, turned);
        if track.display == Display::None {
            return;
        }
        let thumb = thumb.map(turned).unwrap_or_else(|| {
            const HALF: LengthPercentage = LengthPercentage::Percent(50.0);
            let side = Size::Fixed(LengthPercentage::Px(16.0 * style.scale));
            let ink = style.slider_colors(self.document.is_disabled(id))[1];
            change(&plain(), |thumb| {
                (thumb.width, thumb.height) = (side.clone(), side.clone());
                thumb.background_color = ink;
                thumb.border_radius = [const { [HALF; 2] }; 4];
            })
        });
        let in_place = |part: &mut ComputedStyle| {
            if part.position.leaves_flow() {
                part.position = Position::Static;
            }
            part.float = Float::None;
        };
        let track = change(&track, |track| {
            in_place(track);
            track.display = Display::Flex;
            track.flex = FlexStyle { align_items: Alignment::START, ..FlexStyle::default() };
        });
        let item = |style: &Rc<ComputedStyle>, grow: f32| {
            let item = change(style, |item| {
                in_place(item);
                item.is_item = true;
                item.flex = FlexStyle { grow, shrink: 0.0, ..FlexStyle::default() };
            });
            Rc::new(BoxNode::new(Some(id), item, BoxContent::Blocks(Vec::new())))
        };
        let mut parts = vec![item(&plain(), at)];
        if thumb.display != Display::None {
            parts.push(item(&change(&thumb, |thumb| thumb.display = Display::Block), 0.0));
        }
        parts.push(item(&plain(), 1.0 - at));
        items.push(Item::Block(BoxNode::new(Some(id), track, BoxContent::Flex(parts)).into()));
    }

    /// Adds the button of a field for files, or what is in a slider.
    #[inline(never)]
    fn parts_of_control(&mut self, id: NodeId, style: &Rc<ComputedStyle>, items: &mut Vec<Item>) {
        let is_range = |e: &Element| e.is_html("input") && e.input_type() == "range";
        if self.document.element(id).is_some_and(is_range) {
            return self.slider(id, style, items);
        }
        let button = style.parts.as_ref().and_then(|parts| parts.file_button.as_ref());
        let is_file = |e: &Element| e.is_html("input") && e.input_type() == "file";
        let Some(button) = button.filter(|_| self.document.element(id).is_some_and(is_file)) else { return };
        let label =
            Rc::new(Content { items: vec![ContentItem::Text(FILE_BUTTON.into())], alternative: None });
        let button = change(button, |style| Rc::make_mut(&mut style.generated).content = Some(label.clone()));
        let letter = self.letter.take();
        self.child(Source::Generated(id), &button, &mut Vec::new(), items);
        self.letter = letter;
    }

    /// Makes the box of an element, or finds the one from before.
    #[inline(never)]
    fn boxed(&mut self, source: Source, style: &Rc<ComputedStyle>) -> Rc<BoxNode> {
        // Tables take their parts apart.
        let is_part = match style.display {
            Display::Cell => self.collapses || style.table.collapse || style.table.hide_empty,
            display => display.is_table_part() && display != Display::Caption,
        };
        let id = source.node();
        let own = self.styles.get(&id);
        let (Source::Element(_), Some(own)) = (source, own) else {
            return self.boxed_anew(source, style);
        };
        // Those in a formula depend on what is next to them.
        let is_formula =
            |id: &NodeId| self.document.element(*id).is_some_and(|e| e.namespace == Namespace::MathMl);
        let around = |id: &NodeId| self.document.flat_parent(*id);
        let is_term = is_formula(&id) && std::iter::successors(around(&id), around).any(|id| is_formula(&id));
        if is_part || is_term || self.letter.is_some() || self.body == Some(id) {
            return self.boxed_anew(source, style);
        }
        if let Some(made) = self.boxes.find(id)
            && (made.writing, made.depth) == (self.writing, self.counters.depth())
            && Rc::ptr_eq(&made.style, own)
            && self.counters.read_again(&made.reads)
        {
            self.has_vertical |= made.has_vertical;
            self.has_foreign |= made.has_foreign;
            return made.node.clone();
        }
        let had_vertical = std::mem::replace(&mut self.has_vertical, false);
        let had_foreign = std::mem::replace(&mut self.has_foreign, false);
        let was_volatile = std::mem::replace(&mut self.is_volatile, false);
        self.counters.watch();
        let node = self.boxed_anew(source, style);
        let reads = self.counters.unwatch();
        if let Some(reads) = reads.filter(|_| !self.is_volatile) {
            let (style, node) = (own.clone(), node.clone());
            let (writing, depth) = (self.writing, self.counters.depth());
            let (has_vertical, has_foreign) = (self.has_vertical, self.has_foreign);
            self.boxes.keep(Made { id, style, node, writing, has_vertical, has_foreign, depth, reads });
        }
        self.has_vertical |= had_vertical;
        self.has_foreign |= had_foreign;
        self.is_volatile |= was_volatile;
        node
    }

    fn container(&mut self, source: Source, style: &Rc<ComputedStyle>) -> BoxNode {
        self.is_volatile |= style.shape.as_ref().is_some_and(|flow| flow.picture.is_some());
        if style.writing == self.writing && self.adjusted.is_empty() {
            return self.straight(source, style);
        }
        self.turned(source, style)
    }

    /// The same for one that may have a writing mode of its own.
    #[inline(never)]
    fn turned(&mut self, source: Source, style: &Rc<ComputedStyle>) -> BoxNode {
        self.has_vertical |= style.writing.is_vertical();
        self.is_volatile |= style.writing.is_vertical() != self.writing.is_vertical();
        let adjusted = match source {
            Source::Element(id) => self.adjusted.iter().find(|(node, _)| *node == id),
            Source::Generated(_) | Source::Details(_) => None,
        };
        let style = &adjusted.map_or(style, |(_, style)| style).turned(self.writing);
        if style.writing == self.writing {
            return self.straight(source, style);
        }
        if style.display.is_table_part() && !matches!(style.display, Display::Cell | Display::Caption) {
            let writing = self.writing;
            return self.straight(source, &change(style, |style| style.writing = writing));
        }
        if self.replaced(source, style).is_some() {
            return self.straight(source, style);
        }
        let around = std::mem::replace(&mut self.writing, style.writing);
        if style.display.is_table() {
            let own = change(&style.turned(style.writing), |style| {
                style.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
            });
            let inner = self.straight(source, &own);
            self.writing = around;
            BoxNode::new(None, outer_style(style), BoxContent::Turned(inner.into(), around))
        } else {
            let mut inner = self.straight(source, &inner_style(style));
            self.writing = around;
            let node = inner.node.take();
            BoxNode::new(node, style.clone(), BoxContent::Turned(inner.into(), around))
        }
    }

    /// Makes the box of an element that has the writing mode around it.
    fn straight(&mut self, source: Source, style: &Rc<ComputedStyle>) -> BoxNode {
        let id = source.node();
        let mut items = Vec::new();
        let mut flex = holds_items(style.display);
        let own_letter = style.parts.as_ref().and_then(|parts| parts.first_letter.clone());
        let own_letter = own_letter.filter(|_| !flex && !style.display.is_math());
        let own_letter = own_letter.map(|letter| letter.turned(self.writing));
        let has_letter = own_letter.is_some();
        if flex || has_letter {
            self.letter = own_letter;
        }
        let mut legend = None;
        let marker =
            (style.display == Display::ListItem).then(|| self.marker(id, style, &mut items)).flatten();
        let (replaced, picture) = self.replaced(source, style).unzip();
        if replaced.is_some() {
            flex = false;
        } else if let (Source::Element(_), Some(text)) = (source, self.stand_in(id, style)) {
            self.parts_of_control(id, style, &mut items);
            // A slider shows no text.
            if items.is_empty() || style.slider_parts() == [None; 2] {
                items.push(text);
            }
            flex = false;
        } else if style.gauge != Gauge::None {
            // What is inside is for browsers that do not know the element.
            flex = false;
        } else if !style.skips_content() || self.boxes.has_skipped {
            let around = (self.collapses, self.rtl);
            self.rtl = style.rtl;
            if style.display.is_table() {
                self.collapses = style.table.collapse;
            }
            let is_fieldset = matches!(source, Source::Element(id) if self.document.element(id)
                .is_some_and(|element| element.is_html("fieldset")));
            let wanted = if is_fieldset { Legend::Wanted } else { Legend::No };
            let outer = std::mem::replace(&mut self.legend, wanted);
            self.inside(source, style, &mut Vec::new(), &mut items);
            if let Legend::Found(node) = std::mem::replace(&mut self.legend, outer) {
                legend = Some(node);
            }
            (self.collapses, self.rtl) = around;
        }
        if has_letter {
            self.letter = None;
        }
        let mut node = self.filled(source, style, items, flex, (replaced, picture.flatten()), marker);
        node.legend = legend;
        if replaced.is_none() && style.clip_margin != ClipMargin::default() {
            self.show_all_text(id, &mut node);
        }
        let has_line = style.parts.as_ref().is_some_and(|parts| parts.first_line.is_some());
        if has_line && replaced.is_none() && style.first_lines().is_some() && !self.is_field(id) {
            self.start_line(&mut node, style, id);
        }
        if replaced.is_some() && !style.skips_picture() {
            self.strangers(id, &mut node);
        }
        node
    }

    /// Lets the text in place of a missing picture scroll in all of its box. By
    /// default, pictures are cut off at their content, which is not about text.
    #[inline(never)]
    fn show_all_text(&self, id: NodeId, node: &mut BoxNode) {
        let scrolls = node.style.overflow_x.scrolls() || node.style.overflow_y.scrolls();
        if scrolls && self.document.element(id).is_some_and(|element| element.is_html("img")) {
            node.style = change(&node.style, |style| style.clip_margin = ClipMargin::default());
        }
    }

    /// Whether an element is a control with text of its own, which is in no line
    /// of the page.
    fn is_field(&self, id: NodeId) -> bool {
        let fields = ["input", "textarea", "select"];
        self.document.element(id).is_some_and(|element| fields.iter().any(|name| element.is_html(name)))
    }

    /// Finds the first line of a block and gives it a look of its own. That is
    /// in the first block inside that is in flow, if any is:
    /// <https://drafts.csswg.org/css-pseudo-4/#first-formatted-line>
    /// `style` is that of the nearest element `id`. Returns whether there is
    /// such a line.
    #[inline(never)]
    fn start_line(&self, node: &mut BoxNode, style: &Rc<ComputedStyle>, id: NodeId) -> bool {
        match &mut node.content {
            BoxContent::Inlines(items) => {
                let blocks = node.first_line.as_ref().map_or(0, |line| line.blocks) + 1;
                let Some(line) = style.first_lines().and_then(|lines| lines.of(blocks)) else { return false };
                let line = line.turned(self.writing);
                let mut on_line = self.on_line(items, blocks);
                let mut around = Some(&line);
                while let Some(style) = around {
                    if is_seen(style) {
                        self.load_background(style);
                        on_line.insert(0, InlineItem::Open { node: id, style: style.clone(), start: true });
                        on_line.push(InlineItem::Close { end: true });
                    }
                    around = style.parts.as_ref().and_then(|parts| parts.first_line.as_ref());
                }
                let own = &node.style;
                let mut style = ComputedStyle::clone(&line);
                (style.display, style.is_part, style.parts) = (own.display, own.is_part, None);
                (style.ellipsis, style.overflow_marker) = (own.ellipsis, own.overflow_marker.clone());
                (style.white_space_trim, style.text_box_trim) = (own.white_space_trim, own.text_box_trim);
                (style.unicode_bidi, style.opacity) = (own.unicode_bidi, own.opacity);
                style.text_indent = own.text_indent.clone();
                node.first_line = Some(FirstLine { style: style.into(), items: on_line, blocks }.into());
                true
            }
            BoxContent::Blocks(boxes) => {
                let is_first = |block: &Rc<BoxNode>| {
                    let is_aside = block.style.position.leaves_flow() || block.style.float != Float::None;
                    // Only there for what makes no line.
                    let is_empty = block.is_anonymous()
                        && matches!(&block.content, BoxContent::Inlines(items) if !makes_line(items));
                    !is_aside && !is_empty
                };
                let Some(first) = boxes.iter_mut().find(|block| is_first(block)) else { return false };
                let display = first.style.display;
                if first.replaced.is_some()
                    || !matches!(display, Display::Block | Display::FlowRoot | Display::ListItem)
                    || first.node.is_some_and(|id| self.is_field(id))
                {
                    return false;
                }
                // Others may have the box as it is, as it does not know what is
                // around it.
                let mut own = BoxNode::clone(first);
                let inner = own.style.clone();
                let style = if own.is_anonymous() { style } else { &inner };
                let id = own.node.unwrap_or(id);
                let is_found = self.start_line(&mut own, style, id);
                if is_found {
                    *first = own.into();
                }
                is_found
            }
            _ => false,
        }
    }

    /// Inline content with the styles for the first line of this many blocks.
    fn on_line(&self, items: &[InlineItem], blocks: usize) -> Vec<InlineItem> {
        let line = |style: &Rc<ComputedStyle>| {
            let line = style.first_lines().and_then(|lines| lines.of(blocks));
            line.map(|line| line.turned(self.writing))
        };
        let change = |item: &InlineItem| {
            let mut item = item.clone();
            match &mut item {
                InlineItem::Text { style, .. }
                | InlineItem::LineBreak { style, .. }
                | InlineItem::Open { style, .. } => {
                    if let Some(line) = line(style) {
                        *style = line;
                    }
                }
                // Letters are part of the text even if they float.
                InlineItem::Float(node) if node.style.is_part => {
                    if let (Some(line), BoxContent::Inlines(items)) = (line(&node.style), &node.content) {
                        let content = BoxContent::Inlines(self.on_line(items, blocks));
                        *node = BoxNode::new(node.node, line, content).into();
                    }
                }
                _ => {}
            }
            item
        };
        items.iter().map(change).collect()
    }

    /// Makes the boxes in an `<svg>`, if there are any.
    #[inline(never)]
    fn strangers(&mut self, id: NodeId, svg: &mut BoxNode) {
        let document = self.document;
        let is = |node: NodeId, name: &str| {
            document.element(node).is_some_and(|e| e.namespace == Namespace::Svg && e.name == name)
        };
        if !is(id, "svg") {
            return;
        }
        let mut found = Vec::new();
        let (mut next, end) = (document.first_child(id), document.next_outside(id));
        while let Some(node) = next.filter(|_| next != end) {
            let is_foreign = is(node, "foreignObject");
            let shown = self.styles.get(&node).filter(|style| style.display != Display::None);
            if is_foreign && let Some(style) = shown {
                let style = foreign_style(style);
                found.push(Rc::new(self.container(Source::Element(node), &style)));
            }
            // What is in one has its own boxes, and other elements show nothing.
            let is_svg = document.element(node).is_some_and(|e| e.namespace == Namespace::Svg);
            let has_more = is_svg && !is_foreign && shown.is_some();
            next = if has_more { document.next_in_tree(node) } else { document.next_outside(node) };
        }
        if !found.is_empty() {
            self.has_foreign = true;
            svg.content = BoxContent::Foreign(found);
        }
    }

    /// Makes a box from what is in it. While that is collected, its own place
    /// on the stack stays small.
    #[inline(never)]
    fn filled(
        &self,
        source: Source,
        style: &Rc<ComputedStyle>,
        items: Vec<Item>,
        flex: bool,
        (replaced, picture): (Option<Natural>, Option<Rc<str>>),
        marker: Option<Marker>,
    ) -> BoxNode {
        let id = source.node();
        if style.display.is_table() && replaced.is_none() {
            return table::table(self.document, Some(id), style, items);
        }
        let items = match math::formula(self.document, id, style, items) {
            Ok(content) if matches!(source, Source::Element(_)) => {
                return BoxNode::new(Some(id), style.clone(), content);
            }
            Ok(_) => return BoxNode::new(Some(id), style.clone(), BoxContent::Blocks(Vec::new())),
            Err(items) => items,
        };
        let content = if flex {
            let mut items = wrap_inlines(self.document, items, style);
            // What is not an item is in the place of one without an order.
            items.sort_by_key(
                |item| if item.style.position.leaves_flow() { 0 } else { item.style.flex.order },
            );
            match style.display {
                display if display.is_grid() => BoxContent::Grid(items),
                _ => BoxContent::Flex(items),
            }
        } else {
            contents(self.document, items, style)
        };
        BoxNode {
            node: Some(id),
            style: style.clone(),
            content,
            replaced,
            picture,
            marker,
            first_line: None,
            legend: None,
            columns: match source {
                Source::Element(id) if !style.field_sizing_content => columns(self.document, id),
                _ => None,
            },
            control: match source {
                Source::Element(id) => self.document.element(id).and_then(control_size),
                _ => None,
            },
            is_button: matches!(source, Source::Element(id) if self.document.element(id)
                .is_some_and(|e| e.is_html("button") || is_button_input(e))),
            is_centered: !flex
                && !style.is_base_select()
                && matches!(source, Source::Element(id) if is_centered(self.document, id)),
            is_combined: false,
            is_letter: false,
            is_piece: false,
            is_in_inline: Cell::new(false),
            cache: Cache::default(),
        }
    }

    /// The natural size of an element that shows a picture or the like, and
    /// the picture's address if that is from the style.
    fn replaced(&self, source: Source, style: &ComputedStyle) -> Option<(Natural, Option<Rc<str>>)> {
        let Source::Element(id) = source else { return None };
        let contained = |natural: Natural, is_picture: bool| {
            let containment = style.containment(true);
            let [width, height] = [0, 1].map(|axis| Some(style.emptied_size(axis).unwrap_or(0.0)));
            let natural = natural.zoomed(style.scale);
            let natural = if is_picture { natural.viewed(style) } else { natural };
            let natural = if self.writing.is_vertical() { natural.turned() } else { natural };
            Natural {
                width: if containment.width { width } else { natural.width },
                height: if containment.height { height } else { natural.height },
                ratio: natural.ratio.filter(|_| !containment.width),
            }
        };
        if let Some([item]) = style.generated.content.as_ref().map(|c| &*c.items)
            && let Some(address) = item.picture()
            && let Some(natural) = self.boxes.picture(
                self.pictures,
                self.document,
                id,
                Some((address.clone(), style.turns_pictures())),
            )
        {
            return Some((contained(natural, true), Some(address.clone())));
        }
        let natural = match self.boxes.picture(self.pictures, self.document, id, None) {
            Some(natural) => contained(natural, true),
            None => contained(embedded_size(self.document.element(id)?)?, false),
        };
        Some((natural, None))
    }

    fn load_background(&self, style: &ComputedStyle) {
        for image in &style.background.images {
            if let Image::Url(address) = image.shown() {
                (self.pictures)(Picture::of_style(address, style.turns_pictures()));
            }
        }
    }

    /// Adds the boxes of an element's children. `open` holds the inline
    /// elements around them, so that a block inside can split those in two.
    fn inside(
        &mut self,
        source: Source,
        style: &Rc<ComputedStyle>,
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) {
        let document = self.document;
        // Whoever has these loads them now, even if nothing of the box shows yet.
        self.load_background(style);
        for image in style.mask.iter().flat_map(|mask| &mask.images) {
            // Others can be elements of the page or of documents.
            if let Image::Url(address) = image.shown()
                && !address.contains('#')
            {
                (self.pictures)(Picture::Shared(address, style.turns_pictures()));
            }
        }
        let first = items.len();
        let is_passed = style.display == Display::Contents;
        let around = if is_passed {
            self.counters.pass();
            None
        } else {
            self.counters.descend(style.containment(false).style)
        };
        let in_ruby = self.in_ruby;
        self.in_ruby = match style.role {
            Role::Ruby => true,
            Role::Bases | Role::Texts => in_ruby,
            _ => in_ruby && style.display == Display::Contents,
        };
        match source {
            Source::Element(id) if style.is_base_select() && !style.in_base_list => {
                self.base_select(id, style, open, items);
            }
            Source::Element(id) | Source::Details(id) => {
                let is_content = matches!(source, Source::Details(_));
                let content = style.details_content();
                let is_adjusted = self.adjusted.iter().any(|(node, _)| *node == id);
                let part = |pick: fn(&Parts) -> &Option<Rc<ComputedStyle>>| {
                    let part = style.parts.as_ref().and_then(|parts| pick(parts).clone())?;
                    // What the page has from the body goes for these as well.
                    let is_own = !is_adjusted
                        || part.display != Display::Inline
                        || part.writing != self.styles[&id].writing;
                    Some(if is_own { part } else { change(&part, |part| part.writing = style.writing) })
                };
                if style.in_base_list
                    && !is_content
                    && let Some(style) = part(|parts| &parts.checkmark)
                {
                    self.child(Source::Generated(id), &style, open, items);
                }
                if let Some(style) = part(|parts| &parts.before) {
                    self.child(Source::Generated(id), &style, open, items);
                }
                let shows_label =
                    style.in_base_list && !is_content && self.option_label(id, style, open, items);
                for child in document.flat_children(id).filter(|_| !shows_label) {
                    // The rest of a `<details>` has a box of its own.
                    if (is_content || content.is_some()) && document.is_first_part(child) == is_content {
                        continue;
                    }
                    if let Some(text) = document.text(child) {
                        // Between options are no lines, although their spaces count.
                        let is_list = |e: &Element| ["select", "optgroup"].iter().any(|name| e.is_html(name));
                        if is_blank(text) && document.element(id).is_some_and(is_list) {
                            continue;
                        }
                        self.text(text, (id, Some(child)), style, items);
                    } else if let Some(style) = self.styles.get(&child) {
                        let group = style.scroll.marker_group;
                        let generates = group.enabled()
                            && !matches!(style.display, Display::None | Display::Contents | Display::Inline)
                            && (style.overflow_x.scrolls() || style.overflow_y.scrolls());
                        if generates && group.after != Some(true) {
                            self.marker_group(child, style, open, items);
                        }
                        self.child(Source::Element(child), style, open, items);
                        if generates && group.after == Some(true) {
                            self.marker_group(child, style, open, items);
                        }
                    }
                }
                if let Some(content) = content {
                    self.details(id, (style, content), open, items);
                }
                if let Some(style) = part(|parts| &parts.after) {
                    self.child(Source::Generated(id), &style, open, items);
                }
                // The user needs a line to write on.
                let is_empty = |item: &Item| {
                    matches!(item, Item::Inline(InlineItem::OutOfFlow(_) | InlineItem::Float(_)))
                };
                if !is_content
                    && matches!(
                        style.display,
                        Display::Block
                            | Display::FlowRoot
                            | Display::InlineBlock
                            | Display::ListItem
                            | Display::Cell
                    )
                    && document.is_editing_host(id)
                    && items[first..].iter().all(is_empty)
                {
                    add(items, InlineItem::LineBreak { node: id, style: style.clone() });
                }
            }
            Source::Generated(id) => self.generated(id, style, items),
        }
        if is_passed {
            self.counters.leave();
        } else {
            self.counters.ascend(around);
        }
        self.in_ruby = in_ruby;
        if style.display == Display::Inline {
            let inside = items.split_off(first);
            items.extend(table::wrap_parts(document, inside, style, true));
        }
        if style.role == Role::Ruby {
            let inside = items.split_off(first);
            items.extend(ruby::columns(document, style, inside));
        }
    }

    /// Adds what is in a `<select>` that pages can style: its button, or else the
    /// label of what is chosen, and the picker with all the rest if that opts in:
    /// <https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2>
    #[inline(never)]
    fn base_select(
        &mut self,
        id: NodeId,
        style: &Rc<ComputedStyle>,
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) {
        let document = self.document;
        let parts = style.parts.clone();
        let parts = parts.as_deref();
        if let Some(before) = parts.and_then(|parts| parts.before.as_ref()) {
            self.child(Source::Generated(id), before, open, items);
        }
        let button = document.children(id).find(|child| document.element(*child).is_some());
        match button.filter(|button| document.is_picker_button(*button)) {
            Some(button) => {
                if let Some(style) = self.styles.get(&button) {
                    self.child(Source::Element(button), style, open, items);
                }
            }
            None => {
                if let Some(label) = control_text(document, id) {
                    self.text(&label.text, (id, None), style, items);
                }
            }
        }
        let last = parts.map(|parts| [parts.after.as_ref(), parts.picker_icon.as_ref()]);
        for style in last.into_iter().flatten().flatten() {
            self.child(Source::Generated(id), style, open, items);
        }
        if let Some(picker) = style.base_picker() {
            self.child(Source::Details(id), picker, open, items);
        }
    }

    /// Adds the label that an option in a list like that shows in place of what is
    /// in it, or that of a group without a `<legend>` before the options. Returns
    /// whether nothing else shows.
    #[inline(never)]
    fn option_label(
        &mut self,
        id: NodeId,
        style: &Rc<ComputedStyle>,
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) -> bool {
        let document = self.document;
        let Some(element) = document.element(id) else { return false };
        let label = document.option_attribute(id, "label").filter(|label| !label.is_empty());
        if element.is_html("option") {
            if let Some(label) = label {
                self.text(label, (id, None), style, items);
            }
            return label.is_some();
        }
        if element.is_html("optgroup") {
            let first = document.children(id).find_map(|child| document.element(child));
            if !first.is_some_and(|first| first.is_html("legend")) {
                let label = label.map_or_else(|| EMPTY.to_string(), str::to_owned);
                self.child(Source::Generated(id), &group_label(style, label), open, items);
            }
        }
        false
    }

    /// Adds what is in a `<details>` after its summary, and something in place
    /// of a summary that is missing. The styles are those of both boxes:
    /// <https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements>
    #[inline(never)]
    fn details(
        &mut self,
        id: NodeId,
        (style, content): (&Rc<ComputedStyle>, &Rc<ComputedStyle>),
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) {
        if self.document.main_summary(id).is_none() {
            let is_open = self.document.element(id).is_some_and(|element| element.attr("open").is_some());
            self.child(Source::Generated(id), &default_summary(style, is_open), open, items);
        }
        self.child(Source::Details(id), content, open, items);
    }

    /// Collect markers from the scroller's flat subtree, before flex/grid
    /// ordering. A nested scroller can have a marker, but owns its descendants.
    #[inline(never)]
    fn marker_group(
        &mut self,
        host: NodeId,
        scroller: &Rc<ComputedStyle>,
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) {
        if self.counters.is_too_deep() {
            return;
        }
        let own = scroller.parts.as_ref().and_then(|p| p.scroll_marker_group.clone());
        let own = own.unwrap_or_else(|| Rc::new(ComputedStyle::inheriting(scroller)));
        if own.display == Display::None {
            return;
        }
        let group = change(&own, |style| {
            style.is_part = true;
            style.contain_marker_group();
            Rc::make_mut(&mut style.generated).is_marker_group = true;
            style.is_item = scroller.is_item && !style.position.leaves_flow();
            if style.is_item {
                style.display = style.display.blockify();
            }
        });
        let flex = holds_items(group.display);
        let inline = group.display == Display::Inline;
        // The generated group bypasses the normal box builder. Its children
        // still flow in the group's writing mode, not the host's parent mode.
        let surrounding = self.writing;
        let turned = !inline && group.display != Display::Contents && group.writing != surrounding;
        let group = group.turned(surrounding);
        if turned {
            self.has_vertical |= group.writing.is_vertical();
            self.is_volatile |= group.writing.is_vertical() != surrounding.is_vertical();
            self.writing = group.writing;
        }
        let letter = self.letter.take();
        let around = self.counters.descend(group.containment(false).style);
        let mut children = Vec::new();
        let mut nested = Vec::new();
        if inline {
            add(items, InlineItem::Open { node: host, style: group.clone(), start: true });
            open.push((host, group.clone()));
        }
        let mut markers = Vec::new();
        if let Some(parts) = &scroller.parts {
            let (count, current) = parts.marker_columns;
            for index in 0..count {
                let marker =
                    if current == Some(index) { &parts.current_column_marker } else { &parts.column_marker };
                if let Some(marker) = marker {
                    markers.push((host, Some(index), marker.clone()));
                }
            }
        }
        let mut pending: Vec<_> = self.document.flat_children(host).collect();
        pending.reverse();
        while let Some(id) = pending.pop() {
            let Some(style) = self.styles.get(&id) else { continue };
            if style.display == Display::None {
                continue;
            }
            if let Some(marker) = style.parts.as_ref().and_then(|p| p.scroll_marker.as_ref()) {
                markers.push((id, None, marker.clone()));
            }
            if !style.skips_content() && !style.overflow_x.scrolls() && !style.overflow_y.scrolls() {
                let from = pending.len();
                let document = self.document;
                pending
                    .extend(document.flat_children(id).filter(|child| !style.folds_away(document, *child)));
                pending[from..].reverse();
            }
        }
        for (id, column, marker) in markers {
            if marker.generated.content.is_none() || marker.display == Display::None {
                continue;
            }
            let marker = change(&marker, |style| {
                let generated = Rc::make_mut(&mut style.generated);
                generated.marker_owner = Some(host);
                generated.marker_column = column;
                style.interactivity_inert = Some(scroller.marker_is_inert(style));
                style.is_item = flex && !style.position.leaves_flow();
                if style.is_item {
                    style.float = Float::None;
                    style.display = style.display.blockify();
                }
            });
            if inline || group.display == Display::Contents {
                self.child(Source::Generated(id), &marker, open, items);
            } else {
                self.child(Source::Generated(id), &marker, &mut nested, &mut children);
            }
        }
        self.counters.ascend(around);
        self.letter = letter;
        if inline {
            open.pop();
            add(items, InlineItem::Close { end: true });
        } else if group.display != Display::Contents {
            let inner = if turned { inner_style(&group) } else { group.clone() };
            let mut node = self.filled(Source::Generated(host), &inner, children, flex, (None, None), None);
            if turned {
                self.writing = surrounding;
                let id = node.node.take();
                node = BoxNode::new(id, group.clone(), BoxContent::Turned(node.into(), surrounding));
            }
            place(node.into(), &group, (open, self.rtl), items);
        }
    }

    fn child(
        &mut self,
        source: Source,
        style: &Rc<ComputedStyle>,
        open: &mut OpenBoxes,
        items: &mut Vec<Item>,
    ) {
        let turned;
        let mut style = style;
        if self.writing.is_vertical() {
            turned = style.turned(self.writing);
            style = &turned;
        }
        let id = source.node();
        let element = self.document.element(id).filter(|_| matches!(source, Source::Element(_)));
        let generates = !matches!(source, Source::Generated(_)) || style.generated.content.is_some();
        if style.display == Display::None || !generates || self.counters.is_too_deep() {
            return;
        }
        // Nobody sees an element on top of all others if something around it skips
        // its content, not even scripts that ask for sizes in there:
        // <https://drafts.csswg.org/css-contain-2/#content-visibility>
        let skips = |around: NodeId| self.styles.get(&around).is_some_and(|style| style.skips_content());
        if style.is_on_top
            && self.boxes.has_skipped
            && element.is_some()
            && self.document.flat_ancestors(id).skip(1).any(skips)
        {
            return;
        }
        if element.is_some_and(|element| !element.is_picker_open())
            && let Some(backdrop) = style.parts.as_ref().and_then(|parts| parts.backdrop.as_ref())
            && backdrop.display != Display::None
            && self.document.top_layer().contains(&id)
        {
            // It never has anything in it.
            let is_empty = backdrop.generated.content.is_none();
            let emptied = (!is_empty)
                .then(|| change(backdrop, |style| Rc::make_mut(&mut style.generated).content = None));
            let node = self.boxed(Source::Generated(id), emptied.as_ref().unwrap_or(backdrop));
            add(items, InlineItem::OutOfFlow(node));
        }
        self.counters.enter(element.map(|_| id), style);
        let used;
        if let Some(display) = element.and_then(|element| used_display(element, style)) {
            used = change(style, |style| style.display = display);
            style = &used;
        }
        if style.display == Display::Contents {
            return self.inside(source, style, open, items);
        }
        if !style.is_item && element.is_some_and(|element| element.name == "br") {
            self.letter = None;
            return add(items, InlineItem::LineBreak { node: id, style: style.clone() });
        }
        let leaves_flow = style.position.leaves_flow() || style.float != Float::None;
        // Those in an element that is part of a line are not in the fieldset itself.
        if matches!(self.legend, Legend::Wanted)
            && !leaves_flow
            && style.told_float == Float::None
            && open.is_empty()
            && element.is_some_and(|element| element.is_html("legend"))
        {
            return self.over_border(source, style);
        }
        let display = style.display;
        // Pictures cannot be part of a table, or be one. They are laid out as a
        // unit, like an inline-block.
        let is_picture = !style.is_item
            && !leaves_flow
            && (display == Display::Inline || display.is_table() || display.is_table_part())
            && self.replaced(source, style).is_some();
        if is_picture {
            self.letter = None;
            let node = self.boxed(source, &as_inline_block(style));
            return add(items, InlineItem::Atomic(node));
        }
        if self.in_ruby && !matches!(style.role, Role::None | Role::Ruby) && !leaves_flow {
            return self.part_of_ruby(source, style, items);
        }
        if display == Display::Inline && !style.is_item && !leaves_flow {
            add(items, InlineItem::Open { node: id, style: style.clone(), start: true });
            open.push((id, style.clone()));
            match element.and_then(replacement_text) {
                Some(alt) => self.text(&alt.text, (id, None), style, items),
                None => self.inside(source, style, open, items),
            }
            open.pop();
            return add(items, InlineItem::Close { end: true });
        }
        let is_block = !display.is_table_part() && !is_atomic(display);
        let letter = match style.is_item || is_block && !leaves_flow {
            true => None,
            false => self.letter.take().filter(|_| leaves_flow),
        };
        let node = self.boxed(source, style);
        if !style.is_item {
            // What follows a block is no longer on the first line.
            self.letter = letter;
        }
        place(node, style, (open, self.rtl), items);
    }

    /// Collects what is in a base or a note. Nothing in there splits lines, so
    /// that the elements around it do not matter.
    #[inline(never)]
    fn part_of_ruby(&mut self, source: Source, style: &Rc<ComputedStyle>, items: &mut Vec<Item>) {
        let mut inner = Vec::new();
        self.inside(source, style, &mut Vec::new(), &mut inner);
        let part = ruby::Part { role: style.role, node: source.node(), style: style.clone(), items: inner };
        items.push(Item::Ruby(part.into()));
    }

    /// Makes the box of the legend that a fieldset shows over its border. Nothing
    /// about it depends on how the rest of the fieldset is laid out:
    /// <https://html.spec.whatwg.org/multipage/rendering.html#rendered-legend>
    #[inline(never)]
    fn over_border(&mut self, source: Source, style: &Rc<ComputedStyle>) {
        // It does not have the first letter of the fieldset.
        let letter = self.letter.take();
        let display = style.display.blockify();
        let node = if display == style.display && !style.is_item {
            self.boxed(source, style)
        } else {
            let own = change(style, |style| (style.display, style.is_item) = (display, false));
            self.boxed_anew(source, &own)
        };
        self.letter = letter;
        self.legend = Legend::Found(node);
    }

    /// The boxes of elements in each other are made by functions in each other,
    /// so what those have on the stack counts.
    #[inline(never)]
    fn boxed_anew(&mut self, source: Source, style: &Rc<ComputedStyle>) -> Rc<BoxNode> {
        self.container(source, style).into()
    }

    /// Adds text, with a box for the first letter if that has its own style. It
    /// comes from the second node, if that is one of the document.
    #[inline(never)]
    fn text(
        &mut self,
        text: &str,
        (id, node): (NodeId, Option<NodeId>),
        style: &Rc<ComputedStyle>,
        items: &mut Vec<Item>,
    ) {
        let origin = |at: usize| node.map(|node| Origin { node, at: at as u32 });
        let slanted;
        let mut text = text;
        if style.text.transform.is_math {
            let mut letters = text.trim_ascii().chars();
            if let (Some(letter), None) = (letters.next(), letters.next()) {
                slanted = italic(letter).to_string();
                text = &slanted;
            }
        }
        let plain = |text: &str, at: usize| {
            let (text, style, origin) = (text.to_owned(), style.clone(), origin(at));
            let is_there = !text.is_empty();
            is_there.then_some(Item::Inline(InlineItem::Text { text, node: Some(id), style, origin }))
        };
        if style.text.combines != Combine::None && self.writing.stacks_letters() {
            self.letter = None;
            self.is_volatile = true;
            return items.extend(combined(text, (id, node), style, self.writing));
        }
        if self.letter.is_none() || text.bytes().all(|b| b.is_ascii_whitespace()) {
            return items.extend(plain(text, 0));
        }
        let found = first_letter(text, &style.text.language);
        let Some((letter, (start, end))) = self.letter.take().zip(found) else {
            return items.extend(plain(text, 0));
        };
        items.extend(plain(&text[..start], 0));
        let is_large = letter.initial_letter.is_some() && letter.float == Float::None;
        let letter = if is_large {
            let mut style = (*letter).clone();
            style.float = if style.rtl { Float::Right } else { Float::Left };
            style.display = Display::Block;
            Rc::new(style)
        } else {
            letter
        };
        let content = InlineItem::Text {
            text: text[start..end].to_owned(),
            node: Some(id),
            style: letter.clone(),
            origin: origin(start),
        };
        if letter.float == Float::None {
            items.push(Item::Inline(InlineItem::Open { node: id, style: letter, start: true }));
            items.push(Item::Inline(content));
            items.push(Item::Inline(InlineItem::Close { end: true }));
        } else {
            let mut float = BoxNode::new(Some(id), letter, BoxContent::Inlines(vec![content]));
            float.is_letter = is_large;
            items.push(Item::Inline(InlineItem::Float(float.into())));
        }
        items.extend(plain(&text[end..], end));
    }

    /// Adds what a `content` property says.
    #[inline(never)]
    fn generated(&mut self, id: NodeId, style: &Rc<ComputedStyle>, items: &mut Vec<Item>) {
        let Some(content) = style.generated.content.clone() else { return };
        let mut whole = String::new();
        for item in &content.items {
            let text = match item {
                ContentItem::Image(_) | ContentItem::Set(_) => {
                    if let Some(node) = item.picture().and_then(|address| self.picture(id, address, style)) {
                        self.text(&std::mem::take(&mut whole), (id, None), style, items);
                        self.letter = None;
                        items.push(Item::Inline(InlineItem::Atomic(node.into())));
                    }
                    continue;
                }
                item => self.counters.text(item, id, style, self.counter_styles),
            };
            whole.push_str(&text);
        }
        self.text(&whole, (id, None), style, items);
    }

    /// A box for a picture that is not an element of its own.
    fn picture(&self, id: NodeId, address: &Rc<str>, parent: &ComputedStyle) -> Option<BoxNode> {
        let natural = self.boxes.picture(
            self.pictures,
            self.document,
            id,
            Some((address.clone(), parent.turns_pictures())),
        )?;
        let mut style = ComputedStyle::inheriting(parent);
        style.display = Display::InlineBlock;
        let mut node = BoxNode::new(Some(id), style.into(), BoxContent::Blocks(Vec::new()));
        node.replaced = Some(natural.zoomed(parent.scale));
        node.picture = Some(address.clone());
        Some(node)
    }

    /// The box for `list-style-image`, which is as large as the text if the
    /// picture has no size:
    /// <https://drafts.csswg.org/css-lists/#image-markers>
    fn marker_picture(
        &self,
        id: NodeId,
        image: &Image<LengthPercentage>,
        marker: &ComputedStyle,
    ) -> Option<BoxNode> {
        let side = marker.font_size;
        match image.shown() {
            Image::Url(address) => {
                let mut node = self.picture(id, address, marker)?;
                node.replaced = node.replaced.map(|natural| natural.or_square(side));
                Some(node)
            }
            gradient @ Image::Gradient(_) => {
                let mut style = ComputedStyle::inheriting(marker);
                style.display = Display::InlineBlock;
                style.width = Size::Fixed(LengthPercentage::Px(side));
                style.height = style.width.clone();
                Rc::make_mut(&mut style.background).images = vec![gradient.clone()];
                Some(BoxNode::new(Some(id), style.into(), BoxContent::Blocks(Vec::new())))
            }
            _ => None,
        }
    }

    /// Makes the marker of a list item, or adds it to the item's content if it
    /// goes inside: <https://drafts.csswg.org/css-lists/#markers>
    #[inline(never)]
    fn marker(&mut self, id: NodeId, item: &Rc<ComputedStyle>, items: &mut Vec<Item>) -> Option<Marker> {
        const SYMBOLS: [&str; 5] = ["disc", "circle", "square", "disclosure-open", "disclosure-closed"];
        let is_symbol = matches!(&item.list_style, ListStyle::Named(name) if SYMBOLS.contains(&&**name));
        let own = item.parts.as_ref().and_then(|parts| parts.marker.as_deref());
        let mut style = own.cloned().unwrap_or_else(|| {
            let mut style = ComputedStyle::inheriting(item);
            style.follow_lines(item);
            style
        });
        style.change_on_lines(|style| {
            style.display = Display::Inline;
            style.text_indent = TextIndent::default();
            style.text_align = TextAlign::Start;
            style.text.align_last = None;
            // Style sheets can change these.
            if own.is_none() {
                style.unicode_bidi = UnicodeBidi::Isolate;
                style.white_space = WhiteSpace::PRE;
                style.text.transform = TextTransform::default();
            }
            if is_symbol && style.generated.content.is_none() {
                Rc::make_mut(&mut style.generated).is_symbol = true;
            }
        });
        if style.generated.is_without {
            return None;
        }
        let style = Rc::new(style);
        let picture = item.list_image.as_ref().and_then(|image| self.marker_picture(id, image, &style));
        let mut content = Vec::new();
        // Neither kind of marker has the first letter of the item.
        let letter = self.letter.take();
        if style.generated.content.is_some() {
            self.generated(id, &style, &mut content);
        } else if let Some(node) = picture {
            content.push(Item::Inline(InlineItem::Atomic(node.into())));
            let text = " ".to_owned();
            content.push(Item::Inline(InlineItem::Text {
                text,
                node: None,
                style: style.clone(),
                origin: None,
            }));
        } else if let Some(text) = self.counter_styles.marker(&item.list_style, self.counters.list_item()) {
            if style.text.combines != Combine::None && self.writing.stacks_letters() {
                self.is_volatile = true;
                content = combined(&text, (id, None), &style, self.writing);
            } else {
                content.push(Item::Inline(InlineItem::Text {
                    text,
                    node: None,
                    style: style.clone(),
                    origin: None,
                }));
            }
        }
        self.letter = letter;
        if content.is_empty() {
            return None;
        }
        if item.list_inside {
            items.push(Item::Inline(InlineItem::Open { node: id, style, start: true }));
            items.append(&mut content);
            items.push(Item::Inline(InlineItem::Close { end: true }));
            return None;
        }
        let content = content.into_iter().filter_map(|item| match item {
            Item::Inline(item) => Some(item),
            Item::Block(_) | Item::Part(_) | Item::Ruby(_) => None,
        });
        Some(Marker { style, content: content.collect() })
    }
}

/// How the summary looks that a `<details>` in this style has by default.
fn default_summary(details: &Rc<ComputedStyle>, is_open: bool) -> Rc<ComputedStyle> {
    let mut style = ComputedStyle::inheriting(details);
    style.is_part = true;
    style.is_item = holds_items(details.display);
    style.display = Display::ListItem;
    style.unicode_bidi = UnicodeBidi::Isolate;
    style.list_inside = true;
    let triangle = if is_open { "disclosure-open" } else { "disclosure-closed" };
    style.list_style = ListStyle::Named(triangle.into());
    let mut marker = ComputedStyle::inheriting(&style);
    marker.unicode_bidi = UnicodeBidi::Isolate;
    marker.white_space = WhiteSpace::PRE;
    marker.text.transform = TextTransform::default();
    Rc::make_mut(&mut marker.generated).is_default_summary = true;
    style.parts = Some(Parts { marker: Some(marker.into()), ..Parts::default() }.into());
    let generated = Rc::make_mut(&mut style.generated);
    generated.is_default_summary = true;
    let still: (Rc<str>, i32) = ("list-item".into(), 0);
    generated.increment = Some([still].into());
    let items = vec![ContentItem::Text("Details".into())];
    generated.content = Some(Content { items, alternative: None }.into());
    style.into()
}

/// How the label of a group of options looks, which is as in a `<legend>`.
fn group_label(group: &Rc<ComputedStyle>, label: String) -> Rc<ComputedStyle> {
    let mut style = ComputedStyle::inheriting(group);
    style.is_part = true;
    style.is_item = holds_items(group.display);
    style.display = Display::Block;
    style.unicode_bidi = UnicodeBidi::Isolate;
    let room = LengthPercentage::Px(style.font_size / 2.0);
    let Edges { top, right, bottom, left } = &mut style.padding;
    let sides = if group.writing.is_vertical() { [top, bottom] } else { [left, right] };
    sides.into_iter().for_each(|side| *side = room.clone());
    let items = vec![ContentItem::Text(label.into())];
    Rc::make_mut(&mut style.generated).content = Some(Content { items, alternative: None }.into());
    style.into()
}

pub(crate) fn is_atomic(display: Display) -> bool {
    matches!(
        display,
        Display::InlineBlock
            | Display::InlineFlex
            | Display::InlineGrid
            | Display::InlineGridLanes
            | Display::InlineGridLanesPair
            | Display::InlineTable
            | Display::InlineMath
    )
}

#[inline(never)]
fn add(items: &mut Vec<Item>, item: InlineItem) {
    items.push(Item::Inline(item));
}

/// Adds the box of an element to those around it. `open` are the inline
/// elements that it is in, and `rtl` is about the block around those.
#[inline(never)]
fn place(node: Rc<BoxNode>, style: &ComputedStyle, (open, rtl): (&OpenBoxes, bool), items: &mut Vec<Item>) {
    let item = match style.display {
        _ if style.is_item => Item::Block(node),
        _ if style.position.leaves_flow() => Item::Inline(InlineItem::OutOfFlow(node)),
        _ if style.float != Float::None => Item::Inline(InlineItem::Float(node)),
        display if is_atomic(display) => Item::Inline(InlineItem::Atomic(node)),
        display if display.is_table_part() => Item::Part(node),
        _ => {
            // The box may be one from before, which others still have.
            node.is_in_inline.set(!open.is_empty());
            items.extend(open.iter().map(|_| Item::Inline(InlineItem::Close { end: false })));
            items.push(Item::Block(open.iter().rev().fold(node, |node, inline| carry(node, inline, rtl))));
            items.extend(open.iter().map(|(node, style)| {
                Item::Inline(InlineItem::Open { node: *node, style: style.clone(), start: false })
            }));
            return;
        }
    };
    items.push(item);
}

/// Whether the box around all on a first line shows, or moves the line.
fn is_seen(line: &ComputedStyle) -> bool {
    line.background_color.a != 0
        || !line.background.images.is_empty()
        || line.vertical_align != Default::default()
        || line.opacity < 1.0
}

fn as_inline_block(style: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    change(style, |style| style.display = Display::InlineBlock)
}

/// How a fieldset or a button is laid out, if that is not what its style says.
/// Neither is ever a table, a list item or a part of a line, and both keep the
/// margins and floats in them inside.
/// <https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements>
/// <https://html.spec.whatwg.org/multipage/rendering.html#button-layout>
#[inline(never)]
fn used_display(element: &Element, style: &ComputedStyle) -> Option<Display> {
    let display = style.display;
    let is_apart = style.is_item || style.position.leaves_flow() || style.float != Float::None;
    // Fields are never just a part of a line, whatever pages say, but one box in it.
    if display == Display::Inline && !is_apart && is_field(element) {
        return Some(Display::InlineBlock);
    }
    let is_input = is_button_input(element);
    if !(is_input || element.is_html("fieldset") || element.is_html("button"))
        || matches!(display, Display::None | Display::Contents)
        || (holds_items(display) && !is_input)
    {
        return None;
    }
    let used = match display {
        Display::Block if is_apart => return None,
        Display::Inline => Display::InlineBlock,
        display if is_atomic(display) => Display::InlineBlock,
        _ => Display::FlowRoot,
    };
    (used != display).then_some(used)
}

/// Whether this is a control that the user fills in. One that is a picture is like other pictures.
fn is_field(element: &Element) -> bool {
    element.is_html("select")
        || element.is_html("textarea")
        || element.is_html("input") && element.input_type() != "image"
}

/// Whether this is an `<input>` that is a button with text.
fn is_button_input(element: &Element) -> bool {
    element.is_html("input") && matches!(element.input_type(), "submit" | "reset" | "button")
}

/// The natural size of a control that is drawn and has no content.
fn control_size(element: &Element) -> Option<[f32; 2]> {
    match element.input_type() {
        _ if !element.is_html("input") => None,
        "range" => Some([130.0, 16.0]),
        "checkbox" | "radio" => Some([13.0, 13.0]),
        _ => None,
    }
}

/// Whether an element centers its content vertically: buttons and the controls
/// with a single line do.
fn is_centered(document: &Document, id: NodeId) -> bool {
    let is_control = |name| matches!(name, "button" | "input" | "select");
    document.element(id).is_some_and(|element| is_control(element.name.as_str()))
}

/// Whether all children of a box become items.
fn holds_items(display: Display) -> bool {
    matches!(display, Display::Flex | Display::InlineFlex) || display.is_grid()
}

/// Stand-in text for pictures.
fn replacement_text(element: &Element) -> Option<ControlText> {
    let text = element.attr("alt").unwrap_or_default().to_owned();
    (element.name == "img").then_some(ControlText { text, is_placeholder: false })
}

/// Gives a block the effects of an inline box that it splits, as a piece of it.
fn carry(block: Rc<BoxNode>, (id, inline): &(NodeId, Rc<ComputedStyle>), rtl: bool) -> Rc<BoxNode> {
    let mut style = ComputedStyle::inheriting(inline);
    style.display = Display::Block;
    style.rtl = rtl;
    style.position = inline.position;
    style.inset = inline.inset.clone();
    style.z_index = inline.z_index;
    style.opacity = inline.opacity;
    style.filters = inline.filters.clone();
    style.blend_mode = inline.blend_mode;
    let mut piece = BoxNode::new(Some(*id), style.into(), BoxContent::Blocks(vec![block]));
    piece.is_piece = true;
    piece.into()
}

pub fn contents(document: &Document, items: Vec<Item>, parent: &Rc<ComputedStyle>) -> BoxContent {
    match parent.display {
        Display::Row => return table::cells(document, items, parent),
        display if display.is_row_group() => return table::rows(document, items, parent),
        Display::ColumnGroup | Display::Column => return table::columns(items),
        _ => {}
    }
    let items = table::wrap_parts(document, items, parent, false);
    let visible = |item: &Item| match item {
        Item::Inline(item) => !item.is_aside() && matters(item),
        Item::Block(_) | Item::Part(_) | Item::Ruby(_) => false,
    };
    if items.iter().all(|i| matches!(i, Item::Inline(_))) && items.iter().any(visible) {
        let inlines = items.into_iter().filter_map(|i| match i {
            Item::Inline(item) => Some(item),
            Item::Block(_) | Item::Part(_) | Item::Ruby(_) => None,
        });
        return BoxContent::Inlines(inlines.collect());
    }
    BoxContent::Blocks(wrap_inlines(document, items, parent))
}

/// Wraps runs of inline content in anonymous blocks.
fn wrap_inlines(document: &Document, items: Vec<Item>, parent: &Rc<ComputedStyle>) -> Vec<Rc<BoxNode>> {
    let items = table::wrap_parts(document, items, parent, false);
    let mut anonymous = ComputedStyle::inheriting(parent);
    // This is about text, which only anonymous boxes have here.
    anonymous.unicode_bidi = parent.unicode_bidi;
    anonymous.display = Display::Block;
    anonymous.ellipsis = parent.ellipsis && !holds_items(parent.display);
    if parent.is_old_box() {
        // It takes `-webkit-box-flex` to be anything else.
        anonymous.flex.shrink = 0.0;
    }
    if anonymous.ellipsis {
        anonymous.overflow_marker.clone_from(&parent.overflow_marker);
    }
    let anonymous = Rc::new(anonymous);
    // The first line is that of the whole block, not of each run of text:
    // <https://drafts.csswg.org/css-pseudo-4/#first-formatted-line>
    let has_indent = parent.text_indent.length != LengthPercentage::ZERO && !holds_items(parent.display);
    let mut later = None;
    let mut is_later = false;
    let mut blocks = Vec::new();
    let mut run = Vec::new();
    // Spaces alone are never an item, not even where `white-space` keeps them:
    // <https://drafts.csswg.org/css-flexbox/#flex-items>
    let matters = |item: &InlineItem| match item {
        InlineItem::Text { text, .. } if holds_items(parent.display) => !is_blank(text),
        item => matters(item),
    };
    let may_be_empty = !holds_items(parent.display) && parent.text_box_trim == [false; 2];
    let mut flush = |run: &mut Vec<InlineItem>, blocks: &mut Vec<Rc<BoxNode>>, is_later: &mut bool| {
        let run = std::mem::take(run);
        // One without lines can still be the first or last box, which is where
        // text is trimmed, unless it is only what a block left of an element.
        let is_part = |item: &InlineItem| {
            matches!(item, InlineItem::Open { start: false, .. } | InlineItem::Close { end: false })
        };
        let is_edge = parent.text_box_trim != [false; 2]
            && run.iter().any(|item| matches!(item, InlineItem::Open { .. }))
            && !run.iter().any(is_part);
        let has_line = is_edge || run.iter().any(|item| !item.is_aside() && matters(item));
        if !has_line && !(may_be_empty && has_empty_box(document, &run)) {
            blocks.extend(run.into_iter().filter_map(|item| match item {
                InlineItem::OutOfFlow(block) | InlineItem::Float(block) => Some(block),
                _ => None,
            }));
        } else {
            let style = match has_indent && *is_later {
                true => &*later
                    .get_or_insert_with(|| change(&anonymous, |style| style.text_indent.continues = true)),
                false => &anonymous,
            };
            blocks.push(BoxNode::new(None, style.clone(), BoxContent::Inlines(run)).into());
            *is_later |= has_line;
        }
    };
    for item in items {
        match item {
            Item::Inline(item) => run.push(item),
            Item::Block(block) | Item::Part(block) => {
                flush(&mut run, &mut blocks, &mut is_later);
                blocks.push(block);
                is_later = true;
            }
            // Those are gone by now.
            Item::Ruby(_) => {}
        }
    }
    flush(&mut run, &mut blocks, &mut is_later);
    blocks
}

/// Whether an element starts or ends in a run of inline content that makes no
/// line. It still has a box, without a size, which scripts can ask for:
/// <https://drafts.csswg.org/css-inline-3/#invisible-line-boxes>
///
/// Known gap: with floats or positioned boxes beside it, it has none.
fn has_empty_box(document: &Document, run: &[InlineItem]) -> bool {
    // Pictures that are missing and have no text are nothing at all.
    let is_box = |item: &InlineItem| match item {
        InlineItem::Open { node, style, .. } => {
            !style.is_part && document.element(*node).is_some_and(|element| element.name != "img")
        }
        _ => false,
    };
    let is_end = |item: &InlineItem| {
        matches!(item, InlineItem::Open { start: true, .. } | InlineItem::Close { end: true })
    };
    run.iter().any(is_box) && run.iter().any(is_end) && !run.iter().any(InlineItem::is_aside)
}

/// Whether an item keeps a run of inline content from being dropped.
fn matters(item: &InlineItem) -> bool {
    match item {
        InlineItem::Text { text, style, .. } => is_solid(text, style),
        InlineItem::LineBreak { .. } | InlineItem::Atomic(_) => true,
        InlineItem::OutOfFlow(_) | InlineItem::Float(_) => true,
        // An empty one can still have a border, or place something else.
        InlineItem::Open { style, .. } => style.position != Position::Static || has_edges(style),
        InlineItem::Close { .. } => false,
    }
}

/// Whether an inline box has a margin, border or padding at its start or end.
fn has_edges(style: &ComputedStyle) -> bool {
    let Edges { left, right, .. } = &style.margin;
    let zero = |size: &Size| matches!(size, Size::Auto | Size::Fixed(LengthPercentage::Px(0.0)));
    !(zero(left) && zero(right))
        || style.border_width.left != 0.0
        || style.border_width.right != 0.0
        || style.padding.left != LengthPercentage::ZERO
        || style.padding.right != LengthPercentage::ZERO
}

/// Whether text is more than spaces that collapse.
fn is_solid(text: &str, style: &ComputedStyle) -> bool {
    !text.is_empty() && (!style.white_space.collapses_spaces() || !is_blank(text))
}

/// Whether text is nothing but what `white-space` is about.
fn is_blank(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
}

/// Whether inline content has any line with a height:
/// <https://drafts.csswg.org/css2/visuren.html#phantom-line-box>
pub fn makes_line(items: &[InlineItem]) -> bool {
    items.iter().any(|item| match item {
        InlineItem::Text { text, style, .. } => is_solid(text, style),
        InlineItem::LineBreak { .. } | InlineItem::Atomic(_) => true,
        InlineItem::Open { style, .. } => has_edges(style),
        InlineItem::Close { .. } | InlineItem::OutOfFlow(_) | InlineItem::Float(_) => false,
    })
}

#[test]
fn grids_stay_the_same_in_the_same_tracks() {
    let node = BoxNode::new(None, Rc::new(ComputedStyle::default()), BoxContent::Grid(Vec::new()));
    let bind = |size: usize| {
        let mut style = ComputedStyle::default();
        style.font_size = size as f32;
        node.bind(style)
    };
    let first = bind(0);
    assert!(Rc::ptr_eq(&first, &bind(0)));
    assert!(!Rc::ptr_eq(&first, &bind(1)));
    assert!(Rc::ptr_eq(&first, &bind(0)));
    // Only a few are kept.
    (1..=MAX_BOUND).for_each(|size| _ = bind(size));
    assert!(!Rc::ptr_eq(&first, &bind(0)));
    assert_eq!(node.cache.bound.borrow().len(), MAX_BOUND);
}
