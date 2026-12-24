//! Tables: which cells are in which rows and columns.

use super::scene::{Key, Scene};
use spook_engine::accessibility::Role;

/// A row of a table, and its cells with the columns that they start in.
pub type Row = (Key, Vec<(usize, Key)>);

impl Scene {
    fn is(&self, key: Key, role: Role) -> bool {
        self.node(key).is_some_and(|node| node.role == role)
    }

    pub fn spans(&self, key: Key) -> [i32; 2] {
        let spans = self.node(key).and_then(|node| node.details.as_ref()?.spans);
        spans.unwrap_or([1, 1]).map(|span| span as i32)
    }

    /// The rows of a table, with their cells and in which column these start.
    pub fn rows(&self, table: Key) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut next = self.children(table);
        next.reverse();
        while let Some(key) = next.pop() {
            if self.is(key, Role::Row) {
                rows.push(key);
            } else if self.is(key, Role::RowGroup) {
                next.extend(self.children(key).into_iter().rev());
            }
        }
        // How many more rows the cells above go on for, by column.
        let mut above: Vec<usize> = Vec::new();
        let lay_out = |row: Key| {
            let mut cells = Vec::new();
            let mut column = 0;
            for cell in self.children(row).into_iter().filter(|key| self.is_cell(*key)) {
                while above.get(column).is_some_and(|rows| *rows > 0) {
                    column += 1;
                }
                let [columns, rows] = self.spans(cell).map(|span| span as usize);
                cells.push((column, cell));
                above.resize(above.len().max(column + columns), 0);
                above[column..column + columns].fill(rows);
                column += columns;
            }
            above.iter_mut().for_each(|rows| *rows = rows.saturating_sub(1));
            (row, cells)
        };
        rows.into_iter().map(lay_out).collect()
    }

    fn is_cell(&self, key: Key) -> bool {
        self.node(key).is_some_and(|node| {
            matches!(node.role, Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader)
        })
    }

    /// How many columns a row has.
    pub fn width(&self, (_, cells): &Row) -> usize {
        cells.last().map_or(0, |(column, cell)| column + self.spans(*cell)[0] as usize)
    }

    /// The table that a cell is in, and its column and row.
    pub fn position(&self, cell: Key) -> Option<(Key, [usize; 2])> {
        let mut table = self.parent(cell)?;
        while !self
            .node(table)
            .is_some_and(|node| matches!(node.role, Role::Table | Role::Grid | Role::TreeGrid))
        {
            table = self.parent(table)?;
        }
        let find = |(row, (_, cells)): (usize, &Row)| {
            cells.iter().find(|(_, key)| *key == cell).map(|(column, _)| [*column, row])
        };
        let place = self.rows(table).iter().enumerate().find_map(find)?;
        Some((table, place))
    }

    /// The cell that covers a place in a table.
    pub fn cell_at(&self, rows: &[Row], row: i32, column: i32) -> Option<Key> {
        let (row, column) = (usize::try_from(row).ok()?, usize::try_from(column).ok()?);
        let above = rows.get(..=row)?.iter().enumerate().rev();
        above.into_iter().find_map(|(at, (_, cells))| {
            let covers = |(start, cell): &&(usize, Key)| {
                let [columns, rows] = self.spans(*cell).map(|span| span as usize);
                column >= *start && column < start + columns && row < at + rows
            };
            cells.iter().find(covers).map(|(_, cell)| *cell)
        })
    }

    /// The headers over a cell, or those before it in its row.
    pub fn headers(&self, table: Key, [column, row]: [usize; 2], role: Role) -> Vec<Key> {
        let rows = self.rows(table);
        let places: Vec<(usize, usize)> = match role {
            Role::ColumnHeader => (0..row).map(|row| (row, column)).collect(),
            _ => (0..column).map(|column| (row, column)).collect(),
        };
        let mut found = Vec::new();
        for (row, column) in places {
            let cell = self.cell_at(&rows, row as i32, column as i32);
            found.extend(cell.filter(|cell| self.is(*cell, role) && !found.contains(cell)));
        }
        found
    }
}
