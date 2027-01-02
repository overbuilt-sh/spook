//! Notes over and under the text: <https://drafts.csswg.org/css-ruby/>
//!
//! Each base makes a column with the notes that belong to it, which is on the
//! line like one letter.
//!
//! Known gaps: lines never end inside of a base, notes with the text of their
//! base are not hidden, notes hang over nothing with `ruby-overhang: spaces` or
//! in text from right to left, marks of `text-emphasis` only go beyond the notes
//! of the innermost ruby, and `inter-character` is the same as `over`.

use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, Space};
use crate::boxes::{BoxContent, BoxNode, InlineItem, Item, contents};
use crate::turn::change;
use crate::{Fragment, FragmentContent};
use spook_css::ruby::{Align, Merge, Overhang, Position, Role};
use spook_css::text::{Justify, TextIndent, WhiteSpace};
use spook_css::{
    ComputedStyle, Display, Edges, LengthPercentage, Overflow, Size, TextAlign, UnicodeBidi, VerticalAlign,
};
use spook_dom::{Document, NodeId};
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

/// An element that is a part of ruby, with what is in it.
pub struct Part {
    pub role: Role,
    pub node: NodeId,
    pub style: Rc<ComputedStyle>,
    pub items: Vec<Item>,
}

/// A base with its notes, from the closest to the furthest.
#[derive(Clone)]
pub struct Column {
    pub base: Rc<BoxNode>,
    pub notes: Vec<Note>,
    /// The first and the last letter of the base, which decide whether lines can
    /// end next to it.
    pub ends: Option<[char; 2]>,
    /// Whether the base has tabs, whose width depends on where the column is.
    pub has_tabs: bool,
}

impl BoxNode {
    /// The same column with tabs in its base that fit where it is on the line.
    pub fn with_tabs_from(&self, from: f32) -> Option<Self> {
        let BoxContent::Ruby(column) = &self.content else { return None };
        let style = change(&column.base.style, |style| style.text.ruby.tabs_from = from);
        let column = Column { base: column.base.with_style(style).into(), ..Column::clone(column) };
        Some(Self::new(self.node, self.style.clone(), BoxContent::Ruby(column.into())))
    }
}

#[derive(Clone)]
pub struct Note {
    pub node: Rc<BoxNode>,
    /// Whether this goes below the base.
    pub is_under: bool,
}

struct Base {
    /// Unset for text that is in the ruby element itself.
    part: Option<(NodeId, Rc<ComputedStyle>)>,
    items: Vec<Item>,
    /// Whether this is only the space between two others.
    is_space: bool,
}

struct Level {
    texts: Vec<Part>,
    /// The spaces between two of them, each with the place of the note after it.
    spaces: Vec<(usize, InlineItem)>,
    /// Whether this has the notes that are in no container.
    is_open: bool,
    /// Whether one note is for all bases.
    spans: bool,
    /// What the container says, as this does not apply to the notes themselves:
    /// <https://drafts.csswg.org/css-ruby/#rubypos>
    position: Position,
}

impl Level {
    fn new(position: Position) -> Self {
        Self { texts: Vec::new(), spaces: Vec::new(), is_open: false, spans: false, position }
    }

    fn add(&mut self, part: Part, space: Option<InlineItem>) {
        if let Some(space) = space.filter(|_| !self.texts.is_empty()) {
            self.spaces.push((self.texts.len(), space));
        }
        self.texts.push(part);
    }
}

/// Collects what is in a ruby element.
struct Builder<'a> {
    document: &'a Document,
    style: &'a Rc<ComputedStyle>,
    out: Vec<Item>,
    /// What is in no part of ruby.
    loose: Vec<Item>,
    bases: Vec<Base>,
    /// The container of those, if it matters for what is in it.
    around: Option<(NodeId, Rc<ComputedStyle>)>,
    /// Whether the container of those has ended.
    is_full: bool,
    levels: Vec<Level>,
}

/// Puts the bases in a ruby element together with their notes:
/// <https://drafts.csswg.org/css-ruby/#box-fixup>
#[inline(never)]
pub fn columns(document: &Document, style: &Rc<ComputedStyle>, items: Vec<Item>) -> Vec<Item> {
    if !items.iter().any(|item| matches!(item, Item::Ruby(_))) {
        return items;
    }
    let mut builder = Builder {
        document,
        style,
        out: Vec::new(),
        loose: Vec::new(),
        bases: Vec::new(),
        around: None,
        is_full: false,
        levels: Vec::new(),
    };
    for item in items {
        builder.add(item);
    }
    builder.flush(false);
    builder.finish();
    builder.out
}

impl Builder<'_> {
    fn add(&mut self, item: Item) {
        let part = match item {
            Item::Ruby(part) => *part,
            item => return self.loose.push(item),
        };
        // What is between two notes is paired with what is between their bases.
        let space = self.loose.iter().find(|item| !is_aside(item)).and_then(space);
        self.flush(part.role == Role::Base || part.role == Role::Bases);
        match part.role {
            Role::Text => {
                if !self.levels.last().is_some_and(|level| level.is_open) {
                    let position = self.style.text.ruby.position;
                    self.levels.push(Level { is_open: true, ..Level::new(position) });
                }
                let level = self.levels.last_mut().expect("there is one now");
                level.add(part, space);
            }
            Role::Texts => {
                let level = self.container(part);
                self.levels.push(level);
            }
            Role::Bases => {
                self.finish();
                if part.style.position != spook_css::Position::Static {
                    let style = change(&part.style, |style| {
                        // These do not apply to it.
                        style.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
                        style.padding = Edges::all(LengthPercentage::ZERO);
                        style.border_width = Edges::default();
                    });
                    self.around = Some((part.node, style));
                }
                let is_note = |item: &Item| matches!(item, Item::Ruby(inner) if inner.role == Role::Text);
                let mut items = part.items.into_iter().peekable();
                while let Some(item) = items.next() {
                    if !is_note(&item) {
                        self.add(item);
                        continue;
                    }
                    // They belong to an empty base, not to those around them.
                    let mut notes = vec![item];
                    notes.extend(std::iter::from_fn(|| items.next_if(is_note)));
                    self.loose.extend(columns(self.document, self.style, notes));
                }
                self.flush(false);
                self.is_full = true;
            }
            _ => self.base(Base { part: Some((part.node, part.style)), items: part.items, is_space: false }),
        }
    }

    fn base(&mut self, base: Base) {
        if self.is_full || !self.levels.is_empty() {
            self.finish();
        }
        self.bases.push(base);
    }

    /// Finds out what the last loose content is. `before_base` is whether a base
    /// follows. Spaces only count between two bases:
    /// <https://drafts.csswg.org/css-ruby/#white-space>
    fn flush(&mut self, before_base: bool) {
        if self.loose.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.loose);
        if !items.iter().all(is_blank) {
            return self.base(Base { part: None, items, is_space: false });
        }
        let follows = !self.bases.is_empty() || !self.levels.is_empty();
        if before_base && follows {
            self.base(Base { part: None, items, is_space: true });
        } else {
            self.out.extend(items.into_iter().filter(is_aside));
        }
    }

    /// The notes in a container of their own.
    fn container(&mut self, part: Part) -> Level {
        let mut level = Level::new(part.style.text.ruby.position);
        let mut loose = Vec::new();
        let mut space = None;
        for item in part.items {
            match item {
                Item::Ruby(inner) if inner.role == Role::Text => level.add(*inner, space.take()),
                Item::Ruby(inner) => loose.extend(inner.items),
                item => {
                    if !is_aside(&item) {
                        space = self::space(&item);
                    }
                    loose.push(item);
                }
            }
        }
        if loose.iter().all(is_blank) {
            self.out.extend(loose.into_iter().filter(is_aside));
        } else {
            // Text without an element is for all bases.
            level.spans = level.texts.is_empty();
            let style = match level.spans {
                true => part.style.clone(),
                false => anonymous(&part.style),
            };
            level.texts.push(Part { role: Role::Text, node: part.node, style, items: loose });
        }
        level.spans |= part.style.text.ruby.merge == Merge::Merge;
        level
    }

    /// Makes the columns of the bases and notes so far.
    fn finish(&mut self) {
        let Some((node, style)) = self.around.take() else { return self.pair() };
        let before = std::mem::take(&mut self.out);
        self.pair();
        let inside = std::mem::replace(&mut self.out, before);
        self.out.push(Item::Inline(InlineItem::Open { node, style, start: true }));
        self.out.extend(inside);
        self.out.push(Item::Inline(InlineItem::Close { end: true }));
    }

    fn pair(&mut self) {
        self.is_full = false;
        let (bases, levels) = (std::mem::take(&mut self.bases), std::mem::take(&mut self.levels));
        if levels.iter().all(|level| level.texts.is_empty()) {
            for base in bases {
                self.plain(base);
            }
            return;
        }
        let count = bases.iter().filter(|base| !base.is_space).count();
        let separate = levels.iter().filter(|level| !level.spans).map(|level| level.texts.len());
        let count = separate.chain([count, 1]).max().unwrap_or(1);
        let mut notes: Vec<Vec<Note>> = (0..count).map(|_| Vec::new()).collect();
        // What is between a column and the one before it.
        let mut gaps: Vec<Vec<Note>> = (0..count).map(|_| Vec::new()).collect();
        let mut wide = Vec::new();
        // Those that are empty still have a side, so that the next is on the other.
        let levels = levels.into_iter().enumerate();
        for (index, level) in levels.filter(|(_, level)| !level.texts.is_empty()) {
            let is_under = level.position.is_under(index);
            if !level.spans {
                for (place, space) in level.spaces {
                    gaps[place].push(Note { node: self.space(space).into(), is_under });
                }
                for (notes, part) in notes.iter_mut().zip(level.texts) {
                    notes.push(Note { node: self.note(part).into(), is_under });
                }
            } else {
                let node = self.joined(level.texts).into();
                let place = if count == 1 { &mut notes[0] } else { &mut wide };
                place.push(Note { node, is_under });
            }
        }
        let around = (!wide.is_empty()).then(|| std::mem::take(&mut self.out));
        let mut notes = gaps.into_iter().zip(notes);
        let mut space = None;
        for base in bases {
            if base.is_space {
                space = Some(base);
                continue;
            }
            let (gap, notes) = notes.next().unwrap_or_default();
            self.columns_of(space.take(), gap);
            self.columns_of(Some(base), notes);
        }
        self.columns_of(space, Vec::new());
        for (gap, notes) in notes {
            self.columns_of(None, gap);
            self.column(None, notes);
        }
        if let Some(around) = around {
            let items = std::mem::replace(&mut self.out, around);
            self.column(Some(Base { part: None, items, is_space: false }), wide);
        }
    }

    /// Adds a base with its notes, if it has any, or what is in between of these.
    fn columns_of(&mut self, base: Option<Base>, notes: Vec<Note>) {
        match base {
            base if !notes.is_empty() => self.column(base, notes),
            Some(base) => self.plain(base),
            None => {}
        }
    }

    /// Makes the box of the space between two notes.
    fn space(&self, item: InlineItem) -> BoxNode {
        let style = match &item {
            InlineItem::Text { style, .. } => anonymous(style),
            _ => anonymous(self.style),
        };
        self.boxed(None, &style, vec![Item::Inline(item)])
    }

    /// Adds a base without notes.
    fn plain(&mut self, base: Base) {
        let Some((node, style)) = base.part else { return self.out.extend(base.items) };
        self.out.push(Item::Inline(InlineItem::Open { node, style, start: true }));
        self.out.extend(base.items);
        self.out.push(Item::Inline(InlineItem::Close { end: true }));
    }

    fn column(&mut self, base: Option<Base>, notes: Vec<Note>) {
        let (part, mut items) = base.map_or_else(Default::default, |base| (base.part, base.items));
        if !notes.is_empty() {
            items.iter_mut().for_each(lift_marks);
        }
        self.lift_floats(&mut items);
        let (ends, has_tabs) = (ends(&items), items.iter().any(has_tabs));
        let base = match part {
            Some((node, style)) => self.boxed(Some(node), &style, items),
            None => self.boxed(None, &anonymous(self.style), items),
        };
        let mut style = ComputedStyle::inheriting(self.style);
        style.display = Display::InlineBlock;
        style.text_indent = TextIndent::default();
        let column = Column { base: base.into(), notes, ends, has_tabs };
        let node = BoxNode::new(None, style.into(), BoxContent::Ruby(column.into()));
        self.out.push(Item::Inline(InlineItem::Atomic(node.into())));
    }

    /// The boxes of columns hold no floats, as parts of ruby would not either.
    fn lift_floats(&mut self, items: &mut Vec<Item>) {
        let is_float = |item: &mut Item| matches!(item, Item::Inline(InlineItem::Float(_)));
        self.out.extend(items.extract_if(.., is_float));
    }

    fn note(&mut self, mut part: Part) -> BoxNode {
        self.lift_floats(&mut part.items);
        self.boxed(Some(part.node), &part.style, part.items)
    }

    /// Makes one box of all notes in a level.
    fn joined(&mut self, mut texts: Vec<Part>) -> BoxNode {
        if texts.len() == 1 {
            return self.note(texts.remove(0));
        }
        let style = anonymous(&texts[0].style);
        let mut items = Vec::new();
        for mut part in texts {
            self.lift_floats(&mut part.items);
            items.push(Item::Inline(InlineItem::Open { node: part.node, style: part.style, start: true }));
            items.extend(part.items);
            items.push(Item::Inline(InlineItem::Close { end: true }));
        }
        self.boxed(None, &style, items)
    }

    /// Makes the box of a base or a note, which fills its place in the column.
    fn boxed(&self, node: Option<NodeId>, style: &Rc<ComputedStyle>, items: Vec<Item>) -> BoxNode {
        let writing = self.style.writing;
        let style = change(style, |style| {
            style.writing = writing;
            style.display = Display::InlineBlock;
            (style.width, style.height) = (Size::Auto, Size::Auto);
            (style.min_width, style.min_height) = (Size::Auto, Size::Auto);
            (style.max_width, style.max_height) = (Size::Auto, Size::Auto);
            (style.overflow_x, style.overflow_y) = (Overflow::Visible, Overflow::Visible);
            style.vertical_align = VerticalAlign::default();
            (style.columns, style.clamp, style.ellipsis) = (None, None, false);
            style.text_indent = TextIndent::default();
            style.text_align = TextAlign::Start;
            style.text.align_last = None;
            style.text.ruby.is_tight = true;
            style.drop_box_effects();
        });
        let mut items: Vec<Item> = items.into_iter().map(tight).collect();
        keep_space(&mut items);
        let content = contents(self.document, items, &style);
        BoxNode::new(node, style, content)
    }
}

fn anonymous(parent: &ComputedStyle) -> Rc<ComputedStyle> {
    let mut style = ComputedStyle::inheriting(parent);
    style.unicode_bidi = UnicodeBidi::Normal;
    style.into()
}

/// A space that is all there is in a part of ruby is as wide as others:
/// <https://drafts.csswg.org/css-ruby/#white-space>
fn keep_space(items: &mut [Item]) {
    let is_edge =
        |item: &Item| matches!(item, Item::Inline(InlineItem::Open { .. } | InlineItem::Close { .. }));
    if !items.iter().all(|item| is_edge(item) || is_blank(item)) {
        return;
    }
    for item in items {
        if let Item::Inline(InlineItem::Text { text, style, .. }) = item
            && style.white_space.collapses_spaces()
            && !text.is_empty()
        {
            " ".clone_into(text);
            *style = change(style, |style| style.white_space = WhiteSpace::PRE);
            return;
        }
    }
}

fn has_tabs(item: &Item) -> bool {
    match item {
        Item::Inline(InlineItem::Text { text, style, .. }) => {
            !style.white_space.collapses_spaces() && text.contains('\t')
        }
        Item::Inline(InlineItem::Atomic(node)) => {
            matches!(&node.content, BoxContent::Ruby(column) if column.has_tabs)
        }
        _ => false,
    }
}

/// Lets a box in a base only be as high as its letters.
fn tight(item: Item) -> Item {
    match item {
        Item::Inline(InlineItem::Open { node, style, start }) => {
            let style = change(&style, |style| style.text.ruby.is_tight = true);
            Item::Inline(InlineItem::Open { node, style, start })
        }
        item => item,
    }
}

/// Has the column place the marks of some text.
fn lift_marks(item: &mut Item) {
    if let Item::Inline(InlineItem::Text { style, .. }) = item
        && style.text.emphasis_style.mark().is_some()
    {
        *style = change(style, |style| style.text.ruby.lifts_marks = true);
    }
}

/// Moves marks from the letters of a base to what is this far above and below
/// their baseline. Returns how much room these need there.
fn place_marks(fragment: &mut Fragment, beyond: [f32; 2]) -> [f32; 2] {
    let height = fragment.rect.height;
    if let FragmentContent::Text { lines: Some(lines), ascent, .. } = &mut fragment.content {
        if !fragment.style.text.ruby.lifts_marks || lines.emphasis.is_none() {
            return [0.0; 2];
        }
        let Some(mark) = &mut Rc::make_mut(lines).emphasis else { return [0.0; 2] };
        let room = mark.extent[0] + mark.extent[1];
        if mark.y < 0.0 {
            mark.y -= beyond[0] - *ascent;
            return [room, 0.0];
        }
        mark.y += beyond[1] - (height - *ascent);
        return [0.0, room];
    }
    if fragment.children.is_empty() {
        return [0.0; 2];
    }
    fragment.children.edit(|children| {
        children.iter_mut().fold([0.0; 2], |room: [f32; 2], child| {
            let own = place_marks(child, beyond);
            [room[0].max(own[0]), room[1].max(own[1])]
        })
    })
}

fn is_aside(item: &Item) -> bool {
    matches!(item, Item::Inline(InlineItem::OutOfFlow(_) | InlineItem::Float(_)))
}

/// Text that is only a space.
fn space(item: &Item) -> Option<InlineItem> {
    match item {
        Item::Inline(text @ InlineItem::Text { .. }) if is_blank(item) => Some(text.clone()),
        _ => None,
    }
}

fn is_blank(item: &Item) -> bool {
    match item {
        Item::Inline(InlineItem::Text { text, .. }) => {
            text.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        }
        item => is_aside(item),
    }
}

/// The first and the last letter of a base.
fn ends(items: &[Item]) -> Option<[char; 2]> {
    let ends = |item: &Item| match item {
        Item::Inline(InlineItem::Text { text, .. }) => {
            let text = text.trim_ascii();
            text.chars().next().zip(text.chars().next_back()).map(|(first, last)| [first, last])
        }
        Item::Inline(InlineItem::Atomic(node)) => match &node.content {
            BoxContent::Ruby(column) => column.ends,
            _ => Some(['\u{fffc}'; 2]),
        },
        _ => None,
    };
    let [first, _] = items.iter().find_map(ends)?;
    let [_, last] = items.iter().rev().find_map(ends)?;
    Some([first, last])
}

/// How far the notes of a column may hang over the text on each side of it, and
/// the size of its letters.
#[derive(Clone, Copy, Default)]
pub struct Reach {
    pub by: f32,
    pub size: f32,
}

impl Reach {
    /// The same next to other text. Two columns with a letter between
    /// them each get a quarter of its size, which their notes cannot share.
    /// Letters that are larger than those of the column would be in the way, and
    /// so would marks.
    pub fn next_to(self, style: &ComputedStyle) -> f32 {
        let size = style.font_size;
        let is_marked = style.text.emphasis_style.mark().is_some();
        if is_marked || size > self.size + 0.01 { 0.0 } else { self.by.min(size / 4.0) }
    }
}

/// Where the space goes that a box has more than its text needs.
enum Room {
    /// Between so many words.
    Words(usize),
    /// Between so many letters.
    Letters(usize),
    /// Before and after the text.
    Sides,
}

impl Room {
    /// How many gaps are in the text.
    fn gaps(&self) -> usize {
        match self {
            Self::Words(count) => *count,
            Self::Letters(count) => count - 1,
            Self::Sides => 0,
        }
    }

    fn of(items: &[InlineItem]) -> Self {
        let mut text = String::new();
        let mut is_mixed = false;
        for item in items {
            match item {
                InlineItem::Text { text: part, .. } => text.push_str(part),
                InlineItem::Atomic(_) => {
                    text.push('\u{fffc}');
                    is_mixed = true;
                }
                InlineItem::LineBreak { .. } => return Self::Sides,
                _ => {}
            }
        }
        let words = text.split_ascii_whitespace().count();
        let is_wide = |c: char| {
            matches!(c, '\u{2e80}'..='\u{a4cf}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff60}'
                | '\u{20000}'..='\u{3ffff}')
        };
        let trimmed = text.trim_ascii();
        if words > 1 {
            Self::Words(words - 1)
        } else if !is_mixed && trimmed.chars().all(is_wide) {
            match trimmed.graphemes(true).count() {
                0 | 1 => Self::Sides,
                count => Self::Letters(count),
            }
        } else {
            Self::Sides
        }
    }
}

impl Layout<'_> {
    /// How wide a column is by itself.
    pub fn ruby_width(&self, column: &Column) -> f32 {
        let notes = column.notes.iter().map(|note| self.outer_intrinsic(&note.node, Intrinsic::Max));
        notes.fold(self.outer_intrinsic(&column.base, Intrinsic::Max), f32::max)
    }

    /// How far notes that are wider than their base hang over what is next to it:
    /// not beyond the space around the base, nor by more than half a letter.
    /// <https://drafts.csswg.org/css-ruby/#ruby-overhang>
    pub fn ruby_reach(&self, column: &Column) -> Reach {
        let base = &column.base;
        let ruby = &base.style.text.ruby;
        let room = self.ruby_width(column) - self.outer_intrinsic(base, Intrinsic::Max);
        if ruby.overhang != Overhang::Auto || ruby.align == Align::Start || room < 0.01 {
            return Reach::default();
        }
        let kind = match &base.content {
            BoxContent::Inlines(items) if ruby.align != Align::Center => Room::of(items),
            _ => Room::Sides,
        };
        let side = match kind {
            Room::Sides => room / 2.0,
            _ if ruby.align == Align::SpaceAround => room / (kind.gaps() + 1) as f32 / 2.0,
            _ => 0.0,
        };
        let sizes = column.notes.iter().map(|note| note.node.style.font_size);
        Reach { by: sizes.fold(side, |by, size| by.min(size / 2.0)), size: base.style.font_size }
    }

    /// Lays out a column. Each note is next to the letters of what is under or
    /// over it, whatever the height of the line is:
    /// <https://drafts.csswg.org/css-ruby/#ruby-layout>
    #[inline(never)]
    pub fn ruby(&self, style: &ComputedStyle, column: &Column, width: f32) -> Contents {
        let is_flipped = style.writing.is_flipped();
        let mut line = self.loose_extent(&column.base.style);
        if let BoxContent::Inlines(items) = &column.base.content {
            for item in items {
                if let InlineItem::Open { style, .. } = item {
                    let own = self.loose_extent(style);
                    line = [line[0].max(own[0]), line[1].max(own[1])];
                }
            }
        }
        // How far everything is above and below the baseline so far.
        let laid = self.ruby_box(&column.base, width);
        let height = laid.fragment.rect.height;
        let [above, below] = match laid.first_baseline {
            Some(baseline) if is_flipped => [height - baseline, baseline],
            Some(baseline) => [baseline, height - baseline],
            None => {
                let extent = self.extent(&column.base.style);
                [extent.above, height.max(extent.above + extent.below) - extent.above]
            }
        };
        let (mut above, mut below) = (above, below);
        let mut placed = vec![(laid, -above)];
        for note in &column.notes {
            let laid = self.ruby_box(&note.node, width);
            // The margins of notes keep them apart, those of bases do nothing.
            let mut margin = [laid.margin.top, laid.margin.bottom];
            if is_flipped {
                margin.reverse();
            }
            let height = margin[0] + laid.fragment.rect.height + margin[1];
            let top = if note.is_under {
                below += height;
                below - height + margin[0]
            } else {
                above += height;
                margin[0] - above
            };
            placed.push((laid, top));
        }
        let lifts_marks = |item: &InlineItem| match item {
            InlineItem::Text { style, .. } => style.text.ruby.lifts_marks,
            _ => false,
        };
        if let BoxContent::Inlines(items) = &column.base.content
            && items.iter().any(lifts_marks)
        {
            let room = place_marks(&mut placed[0].0.fragment, [above, below]);
            (above, below) = (above + room[0], below + room[1]);
        }
        let (above, below) = (above.max(line[0]), below.max(line[1]));
        let height = above + below;
        let fragments = placed.into_iter().map(|(laid, top)| {
            let LaidOut { mut fragment, margin, .. } = laid;
            let y = above + top;
            fragment.rect.x = margin.left;
            fragment.rect.y = if is_flipped { height - y - fragment.rect.height } else { y };
            fragment.relate(crate::position::relative_offset(&fragment.style, width, None, style.rtl));
            fragment
        });
        let baseline = Some(if is_flipped { below } else { above });
        Contents {
            fragments: fragments.collect(),
            height,
            first_baseline: baseline,
            last_baseline: baseline,
            ..Contents::default()
        }
    }

    /// Lays out a base or a note that is as wide as its column.
    fn ruby_box(&self, node: &BoxNode, width: f32) -> LaidOut {
        let margin = &node.style.margin;
        let [left, right] = [&margin.left, &margin.right].map(|side| side.resolve(width).unwrap_or(0.0));
        let mut space = Space::new(width, None, Sizing::ShrinkToFit, true);
        space.exact_width = Some((width - left - right).max(0.0));
        match self.spread(node, width) {
            Some(node) => self.block(&node, space),
            None => self.block(node, space),
        }
    }

    /// Distributes the space that text leaves in its column:
    /// <https://drafts.csswg.org/css-ruby/#ruby-align-property>
    fn spread(&self, node: &BoxNode, width: f32) -> Option<BoxNode> {
        let BoxContent::Inlines(items) = &node.content else { return None };
        let align = node.style.text.ruby.align;
        let room = width - self.outer_intrinsic(node, Intrinsic::Max);
        if align == Align::Start || room < 0.01 {
            return None;
        }
        let is_around = align == Align::SpaceAround;
        let kind = if align == Align::Center { Room::Sides } else { Room::of(items) };
        // How much goes to each gap, and to both ends.
        let (gap, side) = match kind {
            Room::Sides => (0.0, 0.0),
            Room::Words(_) | Room::Letters(_) => {
                let gap = room / (kind.gaps() + usize::from(is_around)) as f32;
                (gap, if is_around { gap / 2.0 } else { 0.0 })
            }
        };
        let style = change(&node.style, |style| {
            style.text_align = match kind {
                Room::Sides => TextAlign::Center,
                Room::Words(_) => TextAlign::JustifyAll,
                Room::Letters(_) => TextAlign::Start,
            };
            style.text.justifies = Justify::Auto;
            let padding = &mut style.padding;
            for part in [&mut padding.left, &mut padding.right] {
                *part = LengthPercentage::Px(part.resolve(width) + side);
            }
        });
        let mut spread = node.with_style(style);
        if let (Room::Letters(_), BoxContent::Inlines(items)) = (kind, &mut spread.content) {
            for item in items {
                if let InlineItem::Text { style, .. } = item {
                    *style = change(style, |style| {
                        let own = style.text.letter_spacing.resolve(style.font_size);
                        style.text.letter_spacing = LengthPercentage::Px(own + gap);
                        // The space after the last letter is too much.
                        style.white_space.wraps = false;
                    });
                }
            }
        }
        Some(spread)
    }
}
