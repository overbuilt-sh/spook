//! Tables: <https://drafts.csswg.org/css-tables/>
//!
//! Known gap: rows that are split over pages.

mod borders;
mod columns;
mod structure;

pub use borders::Border;
pub use structure::{Captioned, Cell, Column, Table, cells, columns, rows, table, wrap_parts};

use self::columns::plain_percentage;
use self::structure::{Aside, Parent};
use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, Space, content_size, inset, spare_before};
use crate::boxes::{BoxContent, BoxNode, InlineItem};
use crate::position::{placeholder, relative_offset};
use crate::{Fragment, FragmentContent, Fragments, Rect};
use spook_css::{ComputedStyle, Display, Edges, LengthPercentage, Overflow, Size};
use std::rc::Rc;

/// A piece of a collapsed border. The area is relative to the table.
#[derive(Clone, Debug)]
pub struct Segment {
    pub rect: Rect,
    pub horizontal: bool,
    pub border: Border,
}

#[derive(Clone, Default)]
struct Row {
    height: f32,
    /// Where the baselines of its cells are, and the most below them.
    above: f32,
    below: f32,
    percent: Option<f32>,
    /// Whether a height was asked for.
    fixed: bool,
}

/// A cell before the height of its row is known.
struct Measured {
    height: f32,
    baseline: Option<f32>,
    /// Its fragment, unless its content depends on the final height.
    laid: Option<LaidOut>,
}

fn aligns_baseline(style: &ComputedStyle) -> bool {
    style.vertical_align.in_cell().is_none()
}

/// Moves what is in a cell down.
fn move_content(cell: &mut Fragment, offset: f32) {
    cell.children.edit(|children| children.iter_mut().for_each(|child| child.shift([0.0, offset])));
    if let Some(breaking) = &mut cell.breaking {
        crate::breaks::move_lines(&mut breaking.lines, offset);
    }
}

/// Whether something right inside a cell has a height in percent of it.
fn has_percentages(node: &BoxNode) -> bool {
    let of = |node: &Rc<BoxNode>| {
        let style = &node.style;
        [&style.height, &style.min_height, &style.max_height].iter().any(|size| size.has_percentage())
            || match &node.content {
                BoxContent::Captioned(captioned) => captioned.table.style.height.has_percentage(),
                // Anonymous boxes let percentages through.
                _ => {
                    (node.is_anonymous() || node.node.is_none() && !node.style.display.is_table())
                        && has_percentages(node)
                }
            }
    };
    match &node.content {
        BoxContent::Blocks(nodes) | BoxContent::Flex(nodes) | BoxContent::Grid(nodes) => nodes.iter().any(of),
        BoxContent::Inlines(items) => items.iter().any(|item| match item {
            InlineItem::Atomic(node) | InlineItem::Float(node) => of(node),
            _ => false,
        }),
        _ => false,
    }
}

/// Adds up sizes with a gap before each. The last is where the end would be.
fn starts(sizes: impl Iterator<Item = (f32, f32)>) -> Vec<f32> {
    let mut at = 0.0;
    let mut starts = Vec::new();
    for (gap, size) in sizes {
        starts.push(at + gap);
        at += gap + size;
    }
    starts.push(at);
    starts
}

/// The height that a part of a table asks for, whatever it gets. Percentages in
/// what is moved from its place in there are of that.
fn told_height(style: &ComputedStyle) -> Option<f32> {
    style.height.resolve(0.0).filter(|_| !style.height.has_percentage())
}

/// Makes rows higher by `extra` in total.
fn grow(rows: &mut [Row], extra: f32) {
    let auto = rows.iter().any(|row| !row.fixed && row.height > 0.0);
    let open = |row: &Row| !auto || !row.fixed;
    let total: f32 = rows.iter().filter(|row| open(row)).map(|row| row.height).sum();
    if total > 0.0 {
        rows.iter_mut().filter(|row| open(row)).for_each(|row| row.height += extra * row.height / total);
        return;
    }
    let any_auto = rows.iter().any(|row| !row.fixed);
    let count = rows.iter().filter(|row| !any_auto || !row.fixed).count() as f32;
    rows.iter_mut().filter(|row| !any_auto || !row.fixed).for_each(|row| row.height += extra / count);
}

impl Layout<'_> {
    /// Lays out what is in a table, or in the box around one and its captions,
    /// or in a box that is turned.
    pub fn table_contents(&self, node: &BoxNode, space: &Space, width: f32, height: f32) -> Contents {
        match &node.content {
            BoxContent::Table(table) => self.table(table, &node.style, width, height),
            BoxContent::Turned(inner, _) => self.turned_contents(node, inner, space, width, height),
            BoxContent::Captioned(parts) => {
                self.captioned(parts, (space.width, space.height), width, space.exact_height)
            }
            _ => Contents::default(),
        }
    }

    /// Lays out the rows of a table. `height` is the least that they and the
    /// space around them take up.
    fn table(&self, table: &Table, style: &ComputedStyle, width: f32, height: f32) -> Contents {
        let [across, down] = table.spacing;
        let mut widths = self.column_widths(table, width);
        let gone = |column: &Column| {
            let group = column.group.map(|group| &table.column_groups[group].0);
            column.node.as_ref().or(group).is_some_and(|node| node.style.table.collapsed)
        };
        let gone: Vec<bool> = table.columns.iter().map(gone).collect();
        let full_widths = widths.clone();
        let mut removed = 0.0;
        for ((width, gone), column) in widths.iter_mut().zip(&gone).zip(&table.columns) {
            if *gone && !column.void {
                removed += std::mem::take(width) + across;
            }
        }
        let gaps = table.columns.iter().zip(&gone);
        let gaps = gaps.map(|(column, gone)| if column.void || *gone { 0.0 } else { across });
        let xs = starts(gaps.zip(widths.iter().copied()));
        let cell_width = |cell: &Cell| {
            let columns = cell.column..cell.column + cell.columns;
            full_widths[columns].iter().sum::<f32>() + table.inner_spacing(cell.column, cell.columns)
        };
        // The same without what was removed.
        let seen_width = |cell: &Cell| {
            let columns = || cell.column..cell.column + cell.columns;
            let gone = columns().filter(|index| gone[*index] && !table.columns[*index].void).count();
            let left = widths[columns()].iter().sum::<f32>() - across * gone as f32;
            (left + table.inner_spacing(cell.column, cell.columns)).max(0.0)
        };
        let space = |cell: &Cell| Space {
            exact_width: Some(cell_width(cell)),
            // This is how long the lines of a turned cell are.
            ignore_height: cell.node.across().is_none(),
            ..Space::new((width - 2.0 * across).max(0.0), None, Sizing::ShrinkToFit, true)
        };
        let mut measured: Vec<Measured> = table
            .cells
            .iter()
            .map(|cell| self.measure_cell(table, cell, space(cell), height > 0.0))
            .collect();
        let mut rows = row_heights(table, &measured, height);
        // All rows of a section go with it, whatever they say themselves.
        let mut lost: Vec<bool> = table.rows.iter().map(|row| row.style.table.collapsed).collect();
        for (section, range) in &table.sections {
            if section.style.table.collapsed {
                lost[range.clone()].fill(true);
            }
        }
        let mut lowered = 0.0;
        for (row, _) in rows.iter_mut().zip(&lost).filter(|(_, lost)| **lost) {
            lowered += std::mem::take(&mut row.height) + down;
        }
        let gap = |row: usize| if lost[row] { 0.0 } else { down };
        let ys = starts(rows.iter().enumerate().map(|(index, row)| (gap(index), row.height)));
        let bottom = ys[rows.len()] + if rows.is_empty() { 0.0 } else { down };

        let width = width - removed;
        let mut contents = Contents { height: bottom, removed, lowered, ..Contents::default() };
        let (left, right) = (across, (width - across).max(across));
        let rtl = style.rtl;
        // Where things are: from the first to the last line, inside the spacing.
        let row_area = |from: usize, to: usize| {
            let top = ys[from] + if from == rows.len() { down } else { 0.0 };
            let end = if to > from { ys[to - 1] + rows[to - 1].height } else { top };
            Rect { x: left, y: top, width: right - left, height: end - top }
        };
        let cell_area = |cell: &Cell| {
            let area = row_area(cell.row, cell.row + cell.rows);
            let (x, length) = (xs[cell.column], seen_width(cell));
            Rect { x: if rtl { width - x - length } else { x }, width: length, ..area }
        };
        let column_area = |from: usize, to: usize| {
            let (x, end) = (xs[from], xs[to - 1] + widths[to - 1]);
            let left = if rtl { width - end } else { x };
            Rect { x: left, width: end - x, ..row_area(0, rows.len()) }
        };
        column_backgrounds(table, &column_area, &cell_area, &mut contents);

        // Those stay between the parts that they are between in the document, which
        // is also the order to paint them in.
        let mut asides = table.asides.iter().peekable();
        // They have no place on the stack while cells are laid out.
        let aside = |Aside { node, row, .. }: &Aside, [x, y]: [f32; 2], out: &mut Vec<Fragment>| {
            let top = row_area(*row, *row).y;
            let place = Rect { x: left - x, y: top - y, width: right - left, height: 0.0 };
            out.push(placeholder(node, place, [f32::from(rtl), 0.0]));
        };
        let mut cells = table.cells.iter().zip(&mut measured).enumerate().peekable();
        for (number, (section, range)) in table.sections.iter().enumerate() {
            while let Some(next) = asides.next_if(|next| next.parent == Parent::Table { section: number }) {
                aside(next, [0.0; 2], &mut contents.fragments);
            }
            let section_area = row_area(range.start, range.end);
            let mut section_rects = Vec::new();
            let mut children = Vec::new();
            for index in range.clone() {
                let is_here = |next: &&Aside| next.parent == Parent::Section { section: number, row: index };
                while let Some(next) = asides.next_if(is_here) {
                    aside(next, [section_area.x, section_area.y], &mut children);
                }
                let row = &table.rows[index];
                let place = row_area(index, index + 1);
                let mut rects = Vec::new();
                let mut inside = Vec::new();
                while let Some((at, (cell, measured))) = cells.next_if(|(_, (cell, _))| cell.row == index) {
                    let is_here = |next: &&Aside| next.parent == Parent::Row { row: index, cell: at };
                    while let Some(next) = asides.next_if(is_here) {
                        aside(next, [place.x, place.y], &mut inside);
                    }
                    let area = cell_area(cell);
                    if gone[cell.column] && area.width <= 0.0 {
                        continue;
                    }
                    let laid = measured.laid.take();
                    let mut fragment =
                        self.finish_cell(cell, laid, measured, space(cell), area, &rows[index]);
                    if !cell.hidden {
                        rects.push(area.translate(-place.x, -place.y));
                        section_rects.push(area.translate(-section_area.x, -section_area.y));
                    }
                    fragment.rect.x -= place.x;
                    fragment.rect.y -= place.y;
                    fragment.shift(relative_offset(
                        &cell.node.style,
                        area.width,
                        told_height(&row.style),
                        rtl,
                    ));
                    // Without any text, the bottom of the content stands in.
                    let empty = area.height - inset(&cell.node.style, width).bottom;
                    let above = if rows[index].above > 0.0 { rows[index].above } else { empty };
                    let reach = |known: Option<f32>| Some(known.unwrap_or(0.0).max(area.y + above));
                    if index == 0 {
                        contents.first_baseline = reach(contents.first_baseline);
                    }
                    if index + 1 == rows.len() {
                        contents.last_baseline = reach(contents.last_baseline);
                    }
                    inside.push(fragment);
                }
                let is_last = |next: &&Aside| matches!(next.parent, Parent::Row { row, .. } if row == index);
                while let Some(next) = asides.next_if(is_last) {
                    aside(next, [place.x, place.y], &mut inside);
                }
                let mut fragment =
                    track(row, place.translate(-section_area.x, -section_area.y), rects, inside);
                fragment.shift(relative_offset(&row.style, width, told_height(&section.style), rtl));
                children.push(fragment);
            }
            let is_last =
                |next: &&Aside| matches!(next.parent, Parent::Section { section, .. } if section == number);
            while let Some(next) = asides.next_if(is_last) {
                aside(next, [section_area.x, section_area.y], &mut children);
            }
            let mut fragment = track(section, section_area, section_rects, children);
            fragment.shift(relative_offset(&section.style, width, told_height(style), rtl));
            contents.fragments.push(fragment);
        }
        asides.for_each(|next| aside(next, [0.0; 2], &mut contents.fragments));
        if !table.lines.is_empty() {
            contents.fragments.push(lines(table, style, &xs, &ys));
        }
        contents
    }

    fn measure_cell(&self, table: &Table, cell: &Cell, space: Space, definite: bool) -> Measured {
        let node = &cell.node;
        let inset = inset(&node.style, space.width);
        let vertical = inset.top + inset.bottom;
        let least = content_size(&node.style.height, None, vertical, &node.style);
        let fixed = |style: &ComputedStyle| matches!(style.height, Size::Fixed(LengthPercentage::Px(_)));
        let definite = definite || least.is_some() || fixed(&table.rows[cell.row].style);
        let (height, baseline, laid) = if definite && has_percentages(node) {
            // What only fills the cell does not make it any higher.
            let exact = least.map(|least| least + vertical);
            let space = Space { exact_height: exact, ignore_height: exact.is_none(), ..space };
            let measured = self.measure(node, space);
            (measured.height.max(measured.natural), measured.baseline, None)
        } else {
            let laid = self.block(node, space);
            (laid.fragment.rect.height, laid.first_baseline, Some(laid))
        };
        Measured { height: least.map_or(height, |least| height.max(least + vertical)), baseline, laid }
    }

    /// Gives a cell its final height and moves its content to where
    /// `vertical-align` says.
    fn finish_cell(
        &self,
        cell: &Cell,
        laid: Option<LaidOut>,
        measured: &Measured,
        space: Space,
        area: Rect,
        row: &Row,
    ) -> Fragment {
        if let Some(inner) = cell.node.across() {
            return self.finish_turned_cell(&cell.node, inner, space, area);
        }
        let (mut fragment, natural, baseline) = match laid {
            Some(laid) => {
                let natural = laid.fragment.rect.height;
                (laid.fragment, natural, measured.baseline)
            }
            None => {
                let exact = Space { exact_height: Some(area.height), ..space };
                let laid = self.block(&cell.node, exact);
                (laid.fragment, laid.natural, laid.first_baseline)
            }
        };
        let free = (area.height - natural).max(0.0);
        let content = cell.node.style.flex.align_content;
        let offset = match cell.node.style.vertical_align.in_cell() {
            _ if !content.is_normal() && !content.is_baseline() => spare_before(content, free),
            Some(part) => free * part,
            None => baseline.map_or(0.0, |baseline| (row.above - baseline).max(0.0)),
        };
        if area.width < fragment.rect.width - 0.01 || area.height < natural - 0.01 {
            // Part of it was removed, which cuts it off.
            let style = Rc::make_mut(&mut fragment.style);
            (style.overflow_x, style.overflow_y) = (Overflow::Hidden, Overflow::Hidden);
        }
        crate::breaks::stretch(&mut fragment, area.height);
        fragment.rect = area;
        if offset != 0.0 {
            move_content(&mut fragment, offset);
        }
        fragment
    }

    /// The same for a cell that is turned, where `vertical-align` goes across
    /// its own lines.
    #[inline(never)]
    fn finish_turned_cell(&self, node: &BoxNode, inner: &BoxNode, space: Space, area: Rect) -> Fragment {
        let edges = inset(&node.style, space.width);
        let exact = Space { exact_width: Some(area.width), exact_height: Some(area.height), ..space };
        let mut fragment = self.block(node, exact).fragment;
        let height = (area.height - edges.top - edges.bottom).max(0.0);
        let free = || area.width - edges.left - edges.right - self.turned_extent(inner, height);
        let content = node.style.flex.align_content;
        let offset = match node.style.vertical_align.in_cell() {
            _ if !content.is_normal() && !content.is_baseline() => spare_before(content, free().max(0.0)),
            // Most do not have to know, and it takes another layout.
            Some(part) if part != 0.0 => free().max(0.0) * part,
            _ => 0.0,
        };
        crate::breaks::stretch(&mut fragment, area.height);
        fragment.rect = area;
        if offset != 0.0 {
            move_content(&mut fragment, offset);
        }
        fragment
    }

    /// The width that a table and its captions take up.
    pub fn captioned_width(&self, parts: &Captioned, basis: (f32, Option<f32>), available: f32) -> f32 {
        let inset = inset(&parts.table.style, basis.0);
        let horizontal = inset.left + inset.right;
        let available = (available - horizontal).max(0.0);
        let own = self.content_width(&parts.table, basis, available, Sizing::ShrinkToFit) + horizontal;
        own.max(self.widest_caption(parts))
    }

    fn widest_caption(&self, parts: &Captioned) -> f32 {
        let captions = parts.top.iter().chain(&parts.bottom);
        captions.map(|caption| self.outer_intrinsic(caption, Intrinsic::Min)).fold(0.0, f32::max)
    }

    pub fn captioned_intrinsic(&self, parts: &Captioned, intrinsic: Intrinsic) -> f32 {
        self.outer_intrinsic(&parts.table, intrinsic).max(self.widest_caption(parts))
    }

    /// Stacks a table and its captions. `basis` is what the table's own
    /// percentages refer to.
    fn captioned(
        &self,
        parts: &Captioned,
        basis: (f32, Option<f32>),
        width: f32,
        height: Option<f32>,
    ) -> Contents {
        let mut contents = Contents::default();
        let caption = |node: &Rc<BoxNode>, contents: &mut Contents| {
            let mut space = Space::new(width, None, Sizing::Stretch, true);
            space.rtl = node.style.rtl;
            let mut laid = self.block(node, space);
            laid.fragment.rect.x = laid.margin.left;
            laid.fragment.rect.y = contents.height + laid.margin.top;
            contents.height += laid.margin.top + laid.fragment.rect.height + laid.margin.bottom;
            laid.fragment.shift(relative_offset(&node.style, width, None, node.style.rtl));
            contents.fragments.push(laid.fragment);
        };
        parts.top.iter().for_each(|node| caption(node, &mut contents));
        let mut space = Space::new(basis.0, basis.1, Sizing::ShrinkToFit, true);
        space.exact_width = Some(width);
        let below = |node: &Rc<BoxNode>| {
            let mut space = Space::new(width, None, Sizing::Stretch, true);
            space.rtl = node.style.rtl;
            let laid = self.block(node, space);
            laid.margin.top + laid.fragment.rect.height + laid.margin.bottom
        };
        let bottom: f32 = height.map_or(0.0, |_| parts.bottom.iter().map(below).sum());
        space.exact_height = height.map(|height| (height - contents.height - bottom).max(0.0));
        let mut laid = self.block(&parts.table, space);
        laid.fragment.rect.y = contents.height;
        contents.first_baseline = laid.first_baseline.map(|baseline| baseline + contents.height);
        contents.last_baseline = laid.last_baseline.map(|baseline| baseline + contents.height);
        contents.height += laid.fragment.rect.height;
        contents.fragments.push(laid.fragment);
        parts.bottom.iter().for_each(|node| caption(node, &mut contents));
        contents
    }
}

/// The box of a section, row or column. Its background only shows in its cells.
fn track(node: &Rc<BoxNode>, rect: Rect, cells: Vec<Rect>, children: Vec<Fragment>) -> Fragment {
    Fragment {
        node: node.node,
        style: node.style.clone(),
        rect,
        border: Edges::default(),
        ends: [true; 2],
        cut: None,
        breaking: None,
        scrolling: None,
        content: FragmentContent::Track(cells.into()),
        children: children.into(),
    }
}

/// Finds the height of each row: <https://drafts.csswg.org/css-tables/#row-layout>
fn row_heights(table: &Table, cells: &[Measured], height: f32) -> Vec<Row> {
    let down = table.spacing[1];
    let percent = |style: &ComputedStyle| match &style.height {
        Size::Fixed(length) => plain_percentage(length),
        _ => None,
    };
    let fixed = |style: &ComputedStyle| content_size(&style.height, None, 0.0, style);
    let mut rows: Vec<Row> = table
        .rows
        .iter()
        .map(|row| {
            let height = fixed(&row.style);
            Row {
                height: height.unwrap_or(0.0),
                percent: percent(&row.style),
                fixed: height.is_some(),
                ..Row::default()
            }
        })
        .collect();
    let mut spanning = Vec::new();
    for (cell, measured) in table.cells.iter().zip(cells) {
        let row = &mut rows[cell.row];
        let style = &cell.node.style;
        if aligns_baseline(style) {
            row.above = row.above.max(measured.baseline.unwrap_or(0.0));
        }
        if cell.rows > 1 {
            spanning.push((cell, measured));
            continue;
        }
        if let Some(baseline) = measured.baseline.filter(|_| aligns_baseline(style)) {
            row.below = row.below.max(measured.height - baseline);
        }
        row.height = row.height.max(measured.height);
        row.fixed |= fixed(style).is_some();
        row.percent = percent(style).map(|p| p.max(row.percent.unwrap_or(0.0))).or(row.percent);
    }
    for row in &mut rows {
        row.height = row.height.max(row.above + row.below);
    }
    // Then those that cover several rows, the smallest first.
    spanning.sort_by_key(|(cell, _)| cell.rows);
    for (cell, measured) in spanning {
        let rows = &mut rows[cell.row..cell.row + cell.rows];
        let taken: f32 = rows.iter().map(|row| row.height).sum::<f32>() + down * (cell.rows - 1) as f32;
        if measured.height > taken {
            grow(rows, measured.height - taken);
        }
    }
    for (section, range) in &table.sections {
        let Some(height) = fixed(&section.style).filter(|_| !range.is_empty()) else { continue };
        let rows = &mut rows[range.clone()];
        let taken: f32 = rows.iter().map(|row| row.height).sum::<f32>() + down * (rows.len() - 1) as f32;
        if height > taken {
            grow(rows, height - taken);
        }
    }
    if rows.is_empty() {
        return rows;
    }
    let target = height - down * (rows.len() + 1) as f32;
    let mut extra = target - rows.iter().map(|row| row.height).sum::<f32>();
    for row in rows.iter_mut().filter(|row| row.percent.is_some()) {
        let wanted = (row.percent.unwrap_or(0.0) / 100.0 * target - row.height).clamp(0.0, extra.max(0.0));
        row.height += wanted;
        row.fixed = true;
        extra -= wanted;
    }
    if extra > 0.0 {
        // Headers and footers only grow if there is nothing else.
        let body = |(section, range): &&(Rc<BoxNode>, std::ops::Range<usize>)| {
            section.style.display == Display::RowGroup && !range.is_empty()
        };
        let bodies: Vec<_> = table.sections.iter().filter(body).map(|(_, range)| range.clone()).collect();
        if bodies.is_empty() {
            grow(&mut rows, extra);
        } else {
            let mut inner: Vec<Row> = bodies.iter().flat_map(|range| rows[range.clone()].to_vec()).collect();
            grow(&mut inner, extra);
            for (index, row) in bodies.into_iter().flatten().zip(inner) {
                rows[index] = row;
            }
        }
    }
    rows
}

/// Adds the columns, with what is behind the cells of each.
fn column_backgrounds(
    table: &Table,
    column_area: &dyn Fn(usize, usize) -> Rect,
    cell_area: &dyn Fn(&Cell) -> Rect,
    contents: &mut Contents,
) {
    let shows = |node: &BoxNode| node.style.background_color.a > 0 || node.style.background.is_visible();
    let mut add = |node: &Rc<BoxNode>, from: usize, to: usize| {
        if from == to {
            return;
        }
        let area = column_area(from, to);
        let inside = |cell: &&Cell| (from..to).contains(&cell.column) && !cell.hidden;
        // Scripts can ask where a column is, even if there is nothing to see.
        let cells = table.cells.iter().filter(|cell| shows(node) && inside(cell));
        let rects = cells.map(|cell| cell_area(cell).translate(-area.x, -area.y)).collect();
        contents.fragments.push(track(node, area, rects, Vec::new()));
    };
    for (group, range) in &table.column_groups {
        add(group, range.start, range.end);
    }
    for (index, column) in table.columns.iter().enumerate() {
        if let Some(node) = &column.node {
            add(node, index, index + 1);
        }
    }
}

/// The collapsed borders, drawn over all cells.
fn lines(table: &Table, style: &ComputedStyle, xs: &[f32], ys: &[f32]) -> Fragment {
    let whole = xs.last().copied().unwrap_or(0.0);
    let segments = table.lines.iter().map(|line| {
        let (along, across) = if line.horizontal { (xs, ys) } else { (ys, xs) };
        let width = line.border.width;
        let start = along[line.range.start] - line.reach[0];
        let length = along[line.range.end] + line.reach[1] - start;
        let side = across[line.at] - width / 2.0;
        let rect = if line.horizontal {
            Rect { x: start, y: side, width: length, height: width }
        } else {
            Rect { x: side, y: start, width, height: length }
        };
        let x = if style.rtl { whole - rect.x - rect.width } else { rect.x };
        Segment { rect: Rect { x, ..rect }, horizontal: line.horizontal, border: line.border }
    });
    let mut own = ComputedStyle::inheriting(style);
    own.display = Display::Block;
    Fragment {
        node: None,
        style: own.into(),
        rect: Rect::default(),
        border: Edges::default(),
        ends: [true; 2],
        cut: None,
        breaking: None,
        scrolling: None,
        content: FragmentContent::Lines(segments.collect()),
        children: Fragments::default(),
    }
}
