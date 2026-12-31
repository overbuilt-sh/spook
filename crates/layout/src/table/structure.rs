//! Turns the boxes inside of a table into a grid of cells, adding those that
//! are missing: <https://drafts.csswg.org/css-tables/#fixup>

use super::borders::{self, Line};
use super::columns::Track;
use crate::boxes::{BoxContent, BoxNode, InlineItem, Item, contents};
use spook_css::columns::Breaks;
use spook_css::{BorderStyle, Color, ComputedStyle, Display, Edges, Float, Overflow, Position, Size};
use spook_css::{Clear, LengthPercentage};
use spook_dom::{Document, Namespace, NodeId};
use std::cell::OnceCell;
use std::ops::Range;
use std::rc::Rc;

/// Further columns are piled up in the last one.
const MAX_COLUMNS: usize = 10_000;

#[derive(Clone)]
pub struct Table {
    /// Sections and rows have no content of their own: their cells are in `cells`.
    pub sections: Vec<(Rc<BoxNode>, Range<usize>)>,
    pub rows: Vec<Rc<BoxNode>>,
    /// In the order of their rows.
    pub cells: Vec<Cell>,
    pub columns: Vec<Column>,
    pub column_groups: Vec<(Rc<BoxNode>, Range<usize>)>,
    /// Between columns and between rows.
    pub spacing: [f32; 2],
    /// Collapsed borders, from the weakest to the strongest.
    pub lines: Vec<Line>,
    /// Absolutely positioned boxes between its parts, in the order of those.
    pub asides: Vec<Aside>,
    /// Whether only the first row decides how wide the columns are.
    pub fixed: bool,
    pub tracks: OnceCell<Vec<Track>>,
}

#[derive(Clone)]
pub struct Aside {
    pub node: Rc<BoxNode>,
    /// The row that it would be in.
    pub row: usize,
    pub parent: Parent,
}

/// What an absolutely positioned box is right in, and what comes after it there.
#[derive(Clone, Copy, PartialEq)]
pub enum Parent {
    Table { section: usize },
    Section { section: usize, row: usize },
    Row { row: usize, cell: usize },
}

#[derive(Clone)]
pub struct Cell {
    pub node: Rc<BoxNode>,
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
    /// Whether nothing shows of it and what is behind it but the table.
    pub hidden: bool,
}

#[derive(Clone, Default)]
pub struct Column {
    pub node: Option<Rc<BoxNode>>,
    pub group: Option<usize>,
    /// Whether no cell starts here and nothing else asks for the column.
    pub void: bool,
}

/// A table with its captions, which are as wide as the table.
#[derive(Clone)]
pub struct Captioned {
    pub table: BoxNode,
    pub top: Vec<Rc<BoxNode>>,
    pub bottom: Vec<Rc<BoxNode>>,
}

fn anonymous(parent: &ComputedStyle, display: Display) -> Rc<ComputedStyle> {
    let mut style = ComputedStyle::inheriting(parent);
    style.display = display;
    style.into()
}

/// Whether an item is no reason to make a cell for it.
fn is_ignorable(item: &Item) -> bool {
    match item {
        Item::Inline(InlineItem::Text { text, .. }) => text.bytes().all(|b| b.is_ascii_whitespace()),
        Item::Inline(InlineItem::OutOfFlow(_)) => true,
        _ => false,
    }
}

/// Keeps the boxes that belong here, and wraps runs of all others. Absolutely
/// positioned boxes are left as they are.
fn fix(items: Vec<Item>, fits: fn(Display) -> bool, wrap: &dyn Fn(Vec<Item>) -> BoxNode) -> Vec<Rc<BoxNode>> {
    let mut out = Vec::new();
    let mut run = Vec::new();
    let flush = |run: &mut Vec<Item>, out: &mut Vec<Rc<BoxNode>>| {
        let run = std::mem::take(run);
        if !run.iter().all(is_ignorable) {
            return out.push(wrap(run).into());
        }
        out.extend(run.into_iter().filter_map(|item| match item {
            Item::Inline(InlineItem::OutOfFlow(node)) => Some(node),
            _ => None,
        }));
    };
    for item in items {
        match item {
            Item::Part(node) if fits(node.style.display) => {
                flush(&mut run, &mut out);
                out.push(node);
            }
            item => run.push(item),
        }
    }
    flush(&mut run, &mut out);
    out
}

/// The content of a row.
pub fn cells(document: &Document, items: Vec<Item>, row: &Rc<ComputedStyle>) -> BoxContent {
    BoxContent::Parts(fix(items, |display| display == Display::Cell, &|run| {
        let style = anonymous(row, Display::Cell);
        let content = contents(document, run, &style);
        BoxNode::new(None, style, content)
    }))
}

fn anonymous_row(document: &Document, items: Vec<Item>, parent: &ComputedStyle) -> BoxNode {
    let style = anonymous(parent, Display::Row);
    let content = cells(document, items, &style);
    BoxNode::new(None, style, content)
}

/// The content of a section.
pub fn rows(document: &Document, items: Vec<Item>, section: &Rc<ComputedStyle>) -> BoxContent {
    let wrap = |run| anonymous_row(document, run, section);
    BoxContent::Parts(fix(items, |display| display == Display::Row, &wrap))
}

/// The content of a column group.
pub fn columns(items: Vec<Item>) -> BoxContent {
    let columns = items.into_iter().filter_map(|item| match item {
        Item::Part(node) if node.style.display == Display::Column => Some(node),
        _ => None,
    });
    BoxContent::Parts(columns.collect())
}

/// Puts tables around parts of one that are not in any.
#[inline(never)]
pub fn wrap_parts(document: &Document, items: Vec<Item>, parent: &ComputedStyle, inline: bool) -> Vec<Item> {
    if !items.iter().any(|item| matches!(item, Item::Part(_))) {
        return items;
    }
    let mut out = Vec::new();
    let mut run = Vec::new();
    // What may turn out to be between two parts.
    let mut pending = Vec::new();
    let flush = |run: &mut Vec<Item>, out: &mut Vec<Item>| {
        if run.is_empty() {
            return;
        }
        let style = anonymous(parent, if inline { Display::InlineTable } else { Display::Table });
        let node = Rc::new(table(document, None, &style, std::mem::take(run)));
        out.push(if inline { Item::Inline(InlineItem::Atomic(node)) } else { Item::Block(node) });
    };
    for item in items {
        match item {
            Item::Part(_) => {
                if run.is_empty() {
                    out.append(&mut pending);
                }
                run.append(&mut pending);
                run.push(item);
            }
            _ if is_ignorable(&item) => pending.push(item),
            _ => {
                flush(&mut run, &mut out);
                out.append(&mut pending);
                out.push(item);
            }
        }
    }
    flush(&mut run, &mut out);
    out.append(&mut pending);
    out
}

/// Makes the box of a table from what is in it.
pub fn table(
    document: &Document,
    node: Option<NodeId>,
    style: &Rc<ComputedStyle>,
    items: Vec<Item>,
) -> BoxNode {
    let fits = |display: Display| display.is_table_part() && display != Display::Cell;
    let children = fix(items, fits, &|run| anonymous_row(document, run, style));
    let mut builder = Builder { document, columns: Vec::new(), column_groups: Vec::new(), span_end: 0 };
    let (mut top, mut bottom, mut sections) = (Vec::new(), Vec::new(), Vec::new());
    let (mut header, mut footer) = (None, None);
    let mut asides = Vec::new();
    let (mut before_header, mut before_footer) = (Vec::new(), Vec::new());
    let mut loose = Vec::new();
    let flush = |loose: &mut Vec<Rc<BoxNode>>, sections: &mut Vec<Rc<BoxNode>>| {
        if !loose.is_empty() {
            let content = BoxContent::Parts(std::mem::take(loose));
            sections.push(BoxNode::new(None, anonymous(style, Display::RowGroup), content).into());
        }
    };
    for child in children {
        if child.style.position.leaves_flow() {
            let list = if loose.is_empty() { &mut asides } else { &mut loose };
            list.push(child);
            continue;
        }
        if child.style.display == Display::Row {
            if loose.is_empty() {
                sections.append(&mut asides);
            }
            loose.push(child);
            continue;
        }
        flush(&mut loose, &mut sections);
        match child.style.display {
            Display::Caption if child.style.table.caption_bottom => bottom.push(child),
            Display::Caption => top.push(child),
            Display::HeaderGroup if header.is_none() => {
                before_header.append(&mut asides);
                header = Some(child);
            }
            Display::FooterGroup if footer.is_none() => {
                before_footer.append(&mut asides);
                footer = Some(child);
            }
            Display::Column => builder.column(child, None),
            Display::ColumnGroup => builder.column_group(child),
            _ => {
                sections.append(&mut asides);
                sections.push(child);
            }
        }
    }
    flush(&mut loose, &mut sections);
    let before = before_header.into_iter().chain(header).chain(sections);
    let sections = before.chain(before_footer).chain(footer).chain(asides).collect();

    let mut style = style.clone();
    let captioned = !top.is_empty() || !bottom.is_empty();
    let outer = captioned.then(|| split_style(&mut style));
    let mut table = builder.grid(sections);
    table.fixed = style.fixed_table && style.width != Size::Auto;
    if style.table.collapse {
        borders::collapse(&mut table, &mut style);
    } else {
        table.spacing = style.table.spacing;
        for cell in table.cells.iter_mut().filter(|cell| cell.node.style.table.hide_empty) {
            hide_if_empty(cell);
        }
    }
    let table = BoxNode::new(node, style, BoxContent::Table(table.into()));
    match outer {
        Some(style) => {
            BoxNode::new(node, style, BoxContent::Captioned(Captioned { table, top, bottom }.into()))
        }
        None => table,
    }
}

/// Moves what applies to the captions as well to a style for the box around
/// both: <https://drafts.csswg.org/css-tables/#computing-the-table-wrapper-box>
fn split_style(style: &mut Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    let mut outer = (**style).clone();
    let initial = ComputedStyle::default();
    outer.background_color = Color::TRANSPARENT;
    outer.background = initial.background;
    (outer.shadows, outer.outline) = (None, None);
    outer.padding = Edges::all(LengthPercentage::ZERO);
    outer.border_width = Edges::all(0.0);
    outer.border_style = Edges::all(BorderStyle::None);
    (outer.overflow_x, outer.overflow_y) = (Overflow::Visible, Overflow::Visible);
    for size in [&mut outer.width, &mut outer.min_width, &mut outer.max_width] {
        *size = Size::Auto;
    }
    for size in [&mut outer.height, &mut outer.min_height, &mut outer.max_height] {
        *size = Size::Auto;
    }

    let inner = Rc::make_mut(style);
    inner.margin = initial.margin;
    inner.inset = initial.inset;
    inner.position = Position::Static;
    (inner.float, inner.clear) = (Float::None, Clear::default());
    (inner.z_index, inner.opacity, inner.clip) = (None, 1.0, None);
    (inner.transform, inner.isolated, inner.is_item) = (None, false, false);
    inner.will_change = initial.will_change;
    // Breaks are about both together.
    let Breaks { before, after, inside, .. } = initial.breaks;
    inner.breaks = Breaks { before, after, inside, ..inner.breaks };
    inner.display = Display::Table;
    outer.into()
}

fn hide_if_empty(cell: &mut Cell) {
    let BoxContent::Blocks(blocks) = &cell.node.content else { return };
    if !blocks.is_empty() || cell.node.replaced.is_some() {
        return;
    }
    cell.hidden = true;
    if let Some(node) = Rc::get_mut(&mut cell.node) {
        let style = Rc::make_mut(&mut node.style);
        style.background_color = Color::TRANSPARENT;
        style.background = ComputedStyle::default().background;
        style.border_style = Edges::all(BorderStyle::None);
        style.shadows = None;
    }
}

struct Builder<'a> {
    document: &'a Document,
    columns: Vec<Column>,
    column_groups: Vec<(Rc<BoxNode>, Range<usize>)>,
    span_end: usize,
}

impl Builder<'_> {
    fn span(&self, node: &BoxNode, name: &str, most: usize) -> Option<usize> {
        let element = self.document.element(node.node?)?;
        let is_math = element.namespace == Namespace::MathMl;
        let name = if is_math && name == "colspan" { "columnspan" } else { name };
        let attribute = element.attr(name)?.trim();
        let digits = attribute.trim_start_matches('+');
        let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
        (end > 0).then(|| digits[..end].parse().unwrap_or(most).min(most))
    }

    fn column(&mut self, node: Rc<BoxNode>, group: Option<usize>) {
        let span = self.span(&node, "span", 1000).unwrap_or(1).max(1);
        let room = MAX_COLUMNS - self.columns.len();
        let column = Column { node: Some(node), group, void: false };
        self.columns.extend(std::iter::repeat_n(column, span.min(room)));
    }

    fn column_group(&mut self, node: Rc<BoxNode>) {
        let start = self.columns.len();
        let group = Some(self.column_groups.len());
        match &node.content {
            BoxContent::Parts(columns) if !columns.is_empty() => {
                columns.iter().for_each(|column| self.column(column.clone(), group));
            }
            _ => {
                let span = self.span(&node, "span", 1000).unwrap_or(1).max(1);
                let span = span.min(MAX_COLUMNS - start);
                let column = Column { node: None, group, void: false };
                self.columns.extend(std::iter::repeat_n(column, span));
            }
        }
        self.column_groups.push((node, start..self.columns.len()));
    }

    /// Gives every cell its place. Absolutely positioned boxes can be between the
    /// sections:
    /// <https://html.spec.whatwg.org/multipage/tables.html#forming-a-table>
    fn grid(mut self, sections: Vec<Rc<BoxNode>>) -> Table {
        self.span_end = self.columns.len();
        let mut table = Table {
            sections: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            columns: Vec::new(),
            column_groups: Vec::new(),
            spacing: [0.0; 2],
            lines: Vec::new(),
            asides: Vec::new(),
            fixed: false,
            tracks: OnceCell::new(),
        };
        // For each column, the first row that no earlier cell reaches.
        let mut free: Vec<usize> = Vec::new();
        for mut section in sections {
            let index = table.sections.len();
            if section.style.position.leaves_flow() {
                let parent = Parent::Table { section: index };
                table.asides.push(Aside { node: section, row: 0, parent });
                continue;
            }
            let start = table.rows.len();
            let rows = take_parts(&mut section);
            let end = start + rows.iter().filter(|row| !row.style.position.leaves_flow()).count();
            for mut row in rows {
                let y = table.rows.len();
                if row.style.position.leaves_flow() {
                    let parent = Parent::Section { section: index, row: y };
                    table.asides.push(Aside { node: row, row: y, parent });
                    continue;
                }
                let mut x = 0;
                for node in take_parts(&mut row) {
                    if node.style.position.leaves_flow() {
                        let parent = Parent::Row { row: y, cell: table.cells.len() };
                        table.asides.push(Aside { node, row: y, parent });
                        continue;
                    }
                    while free.get(x).is_some_and(|free| *free > y) {
                        x += 1;
                    }
                    let column = x.min(MAX_COLUMNS - 1);
                    let across = self.span(&node, "colspan", 1000).unwrap_or(1).max(1);
                    let across = across.min(MAX_COLUMNS - column);
                    let down = match self.span(&node, "rowspan", 65534).unwrap_or(1) {
                        0 => end - y,
                        rows => rows.min(end - y),
                    };
                    x = column + across;
                    free.resize(free.len().max(x), 0);
                    for free in &mut free[column..x] {
                        *free = (*free).max(y + down);
                    }
                    table.cells.push(Cell {
                        node,
                        row: y,
                        column,
                        rows: down,
                        columns: across,
                        hidden: false,
                    });
                }
                table.rows.push(row);
            }
            table.sections.push((section, start..end));
        }
        let void = Column { void: true, ..Column::default() };
        self.columns.resize(free.len().max(self.span_end), void);
        for cell in &table.cells {
            self.columns[cell.column].void = false;
        }
        (table.columns, table.column_groups) = (self.columns, self.column_groups);
        table
    }
}

/// Takes the content out of a box, which nothing else refers to yet.
fn take_parts(node: &mut Rc<BoxNode>) -> Vec<Rc<BoxNode>> {
    match Rc::get_mut(node).map(|node| &mut node.content) {
        Some(BoxContent::Parts(parts)) => std::mem::take(parts),
        _ => Vec::new(),
    }
}
