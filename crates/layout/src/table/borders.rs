//! Collapsed borders: <https://drafts.csswg.org/css-tables/#border-collapsing>

use super::structure::Table;
use spook_css::{BorderStyle, Color, ComputedStyle, Edges, LengthPercentage};
use std::cmp::{Ordering, Reverse};
use std::ops::Range;
use std::rc::Rc;

/// Tables with more places than this keep their borders apart.
const MAX_SLOTS: usize = 1 << 22;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: f32,
    pub style: BorderStyle,
    pub color: Color,
}

/// A border along one line of the grid, centered on it.
#[derive(Clone, Debug)]
pub struct Line {
    pub border: Border,
    pub horizontal: bool,
    /// Which line, and from where to where on the lines across.
    pub at: usize,
    pub range: Range<usize>,
    /// How far it goes on past both ends, to fill the corners.
    pub reach: [f32; 2],
}

const NONE: Border = Border { width: 0.0, style: BorderStyle::None, color: Color::TRANSPARENT };

/// Which border wins: <https://drafts.csswg.org/css2/tables.html#border-conflict-resolution>
fn strength(border: Border) -> (u8, f32, u8) {
    let style = match border.style {
        BorderStyle::None => return (0, 0.0, 0),
        BorderStyle::Hidden => return (2, 0.0, 0),
        BorderStyle::Inset => 0,
        BorderStyle::Groove => 1,
        BorderStyle::Outset => 2,
        BorderStyle::Ridge => 3,
        BorderStyle::Dotted => 4,
        BorderStyle::Dashed => 5,
        BorderStyle::Solid => 6,
        BorderStyle::Double => 7,
    };
    (1, border.width, style)
}

fn borders(style: &ComputedStyle) -> Edges<Border> {
    let side = |width, style, color| Border { width, style, color };
    let (w, s, c) = (&style.border_width, &style.border_style, &style.border_color);
    Edges {
        top: side(w.top, s.top, c.top),
        right: side(w.right, s.right, c.right),
        bottom: side(w.bottom, s.bottom, c.bottom),
        left: side(w.left, s.left, c.left),
    }
}

struct Grid {
    rows: usize,
    columns: usize,
    /// Whether the columns count from the right.
    rtl: bool,
    /// Whether a cell goes on across the line above or before each place.
    covered: Vec<[bool; 2]>,
    /// Borders above each place, with one more row at the end.
    above: Vec<Border>,
    /// Borders before each place, with one more in every row.
    before: Vec<Border>,
}

impl Grid {
    fn offer_above(&mut self, row: usize, columns: Range<usize>, border: Border) {
        for column in columns {
            if row < self.rows && self.covered[row * self.columns + column][0] {
                continue;
            }
            let current = &mut self.above[row * self.columns + column];
            if strength(border) > strength(*current) {
                *current = border;
            }
        }
    }

    fn offer_before(&mut self, column: usize, rows: Range<usize>, border: Border) {
        for row in rows {
            if column < self.columns && self.covered[row * self.columns + column][1] {
                continue;
            }
            let current = &mut self.before[row * (self.columns + 1) + column];
            if strength(border) > strength(*current) {
                *current = border;
            }
        }
    }

    /// Offers the borders around an area. Earlier ones win over equals.
    fn offer(&mut self, rows: Range<usize>, columns: Range<usize>, style: &ComputedStyle) {
        if rows.is_empty() || columns.is_empty() {
            return;
        }
        let Edges { top, right, bottom, left } = borders(style);
        let (left, right) = if self.rtl { (right, left) } else { (left, right) };
        self.offer_above(rows.start, columns.clone(), top);
        self.offer_before(columns.start, rows.clone(), left);
        self.offer_above(rows.end, columns.clone(), bottom);
        self.offer_before(columns.end, rows, right);
    }

    /// The widest border along part of a line.
    fn widest_above(&self, row: usize, columns: Range<usize>) -> f32 {
        let line = &self.above[row * self.columns..];
        line[columns].iter().map(|border| border.width).fold(0.0, f32::max)
    }

    fn widest_before(&self, column: usize, rows: Range<usize>) -> f32 {
        rows.map(|row| self.before[row * (self.columns + 1) + column].width).fold(0.0, f32::max)
    }

    fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        let around = |at: usize, end: usize| at.saturating_sub(1)..(at + 1).min(end);
        for row in 0..=self.rows {
            let border = |column: usize| self.above[row * self.columns + column];
            let reach = |column| self.widest_before(column, around(row, self.rows)) / 2.0;
            merge(self.columns, border, reach, |border, range, reach| {
                lines.push(Line { border, horizontal: true, at: row, range, reach });
            });
        }
        for column in 0..=self.columns {
            let border = |row: usize| self.before[row * (self.columns + 1) + column];
            let reach = |row| self.widest_above(row, around(column, self.columns)) / 2.0;
            merge(self.rows, border, reach, |border, range, reach| {
                lines.push(Line { border, horizontal: false, at: column, range, reach });
            });
        }
        // Stronger borders are drawn over weaker ones where they meet, and
        // earlier ones over others that are just as strong.
        let order = |line: &Line| (strength(line.border), Reverse(line.at + line.range.start));
        lines.sort_by(|a, b| order(a).partial_cmp(&order(b)).unwrap_or(Ordering::Equal));
        lines
    }
}

/// Finds stretches of the same border along a line.
fn merge(
    count: usize,
    border: impl Fn(usize) -> Border,
    reach: impl Fn(usize) -> f32,
    mut add: impl FnMut(Border, Range<usize>, [f32; 2]),
) {
    let mut start = 0;
    while start < count {
        let current = border(start);
        let end = (start + 1..count).find(|next| border(*next) != current).unwrap_or(count);
        if current.width > 0.0 {
            add(current, start..end, [reach(start), reach(end)]);
        }
        start = end;
    }
}

/// Decides which borders show, and leaves half of each to the boxes on both
/// sides.
pub fn collapse(table: &mut Table, style: &mut Rc<ComputedStyle>) {
    let (rows, columns) = (table.rows.len(), table.columns.len());
    let slots = rows.saturating_mul(columns);
    Rc::make_mut(style).padding = Edges::all(LengthPercentage::ZERO);
    if slots == 0 || slots > MAX_SLOTS {
        return;
    }
    let mut grid = Grid {
        rows,
        columns,
        rtl: style.rtl,
        covered: vec![[false; 2]; slots],
        above: vec![NONE; slots + columns],
        before: vec![NONE; slots + rows],
    };
    let area = |cell: &super::Cell| (cell.row..cell.row + cell.rows, cell.column..cell.column + cell.columns);
    for cell in table.cells.iter().filter(|cell| cell.rows + cell.columns > 2) {
        let (rows, columns) = area(cell);
        for row in rows.clone() {
            for column in columns.clone() {
                let covered = &mut grid.covered[row * grid.columns + column];
                covered[0] |= row > rows.start;
                covered[1] |= column > columns.start;
            }
        }
    }
    for cell in &table.cells {
        let (rows, columns) = area(cell);
        grid.offer(rows, columns, &cell.node.style);
    }
    for (index, row) in table.rows.iter().enumerate() {
        grid.offer(index..index + 1, 0..columns, &row.style);
    }
    for (section, rows) in &table.sections {
        grid.offer(rows.clone(), 0..columns, &section.style);
    }
    for (index, column) in table.columns.iter().enumerate() {
        if let Some(node) = &column.node {
            grid.offer(0..rows, index..index + 1, &node.style);
        }
    }
    for (group, columns) in &table.column_groups {
        grid.offer(0..rows, columns.clone(), &group.style);
    }
    grid.offer(0..rows, 0..columns, style);

    let rtl = style.rtl;
    let half = |widths: [f32; 4]| {
        let [top, right, bottom, left] = widths.map(|width| width / 2.0);
        let (left, right) = if rtl { (right, left) } else { (left, right) };
        Edges { top, right, bottom, left }
    };
    for cell in &mut table.cells {
        let (rows, columns) = area(cell);
        let widths = half([
            grid.widest_above(rows.start, columns.clone()),
            grid.widest_before(columns.end, rows.clone()),
            grid.widest_above(rows.end, columns.clone()),
            grid.widest_before(columns.start, rows),
        ]);
        if let Some(node) = Rc::get_mut(&mut cell.node) {
            let style = Rc::make_mut(&mut node.style);
            (style.border_width, style.border_style) = (widths, Edges::all(BorderStyle::None));
        }
    }
    let style = Rc::make_mut(style);
    style.border_width = half([
        grid.widest_above(0, 0..columns),
        grid.widest_before(columns, 0..rows),
        grid.widest_above(rows, 0..columns),
        grid.widest_before(0, 0..rows),
    ]);
    style.border_style = Edges::all(BorderStyle::None);
    table.lines = grid.lines();
}
