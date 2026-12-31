//! Cuts boxes in pieces that go where a plan has made room for them.

use crate::breaks::{Clones, Groups, LineSpan, Repeats, SLACK, is_across, is_section, is_solid};
use crate::columns::{anonymous, reach, size};
use crate::fragment::{Cut, FragmentContent};
use crate::{Fragment, Rect};
use spook_css::{Overflow, Position};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// Cuts boxes in pieces.
pub struct Cutter {
    /// Where each piece starts.
    starts: Vec<f32>,
    /// Whether these are columns or pages, where headers of tables repeat.
    repeats: bool,
    /// What boxes around the current one keep of each piece.
    clones: Clones,
    /// How many more pieces there can be. After that, boxes stay whole.
    room: usize,
    pub pieces: usize,
    /// Whether what cannot be cut shows on every page that it reaches.
    slices: bool,
    /// The piece that the box around starts in. Its content is not before that.
    least: usize,
}

impl Cutter {
    pub fn new(starts: Vec<f32>, repeats: bool, room: usize) -> Self {
        Self { starts, repeats, clones: Clones::default(), room, pieces: 0, slices: false, least: 0 }
    }

    pub fn for_pages(starts: Vec<f32>, room: usize) -> Self {
        Self { slices: true, ..Self::new(starts, true, room) }
    }

    /// Shows something on all pages from one to another.
    fn slice(
        &mut self,
        fragment: &Fragment,
        start: f32,
        (first, last): (usize, usize),
        out: &mut Vec<(usize, Fragment)>,
    ) {
        for index in first..=last {
            let from = self.starts[index];
            let height = self.starts.get(index + 1).map_or(1e6, |next| next - from);
            let mut page = anonymous(&fragment.style);
            if fragment.style.position != Position::Static {
                page.position = Position::Relative;
            }
            let mut upright = page.clone();
            page.overflow_y = Overflow::Clip;
            if page.writing.is_vertical() {
                upright.overflow_x = Overflow::Clip;
                page.upright = Some(upright.into());
            }
            let rect = Rect { y: 0.0, height, ..fragment.rect };
            let mut piece = fragment.clone();
            (piece.rect.x, piece.rect.y) = (0.0, start - from);
            self.pieces += size(fragment);
            out.push((
                index,
                Fragment { children: vec![piece].into(), ..Fragment::plain(page.into(), rect) },
            ));
        }
    }

    /// The header and the footer of a table that starts at `top`, for the pieces
    /// that do not have them already.
    /// `ended` is where rows end before breaks that are forced.
    fn repeat(&self, repeated: &Repeated, top: f32, ended: &[f32]) -> Vec<(usize, Fragment)> {
        let last = |y: f32| self.index(top + y - 3.0 * SLACK);
        let [start, end] = repeated.body;
        let first = self.index(top + start);
        let mut out = Vec::new();
        let mut room = self.room.saturating_sub(self.pieces);
        let mut add = |at: usize, part: &Fragment, y: f32| {
            let count = size(part);
            if count <= room {
                room -= count;
                out.push((at, Fragment { rect: Rect { y, ..part.rect }, ..part.clone() }));
            }
        };
        if let Some(header) = &repeated.header {
            let own = last(header.rect.y + header.rect.height);
            for at in first.max(own + 1)..=last(repeated.end) {
                add(at, header, self.clones.at(self.starts[at])[0]);
            }
        }
        if let Some(footer) = &repeated.footer {
            for at in first..last(end) {
                let next = self.starts[at + 1];
                let bottom = next - self.starts[at] - self.clones.at(next)[1];
                let lowest = bottom - footer.rect.height;
                // After a forced break, it follows what there is.
                let end = ended.iter().find(|end| self.index(**end - 3.0 * SLACK) == at);
                add(at, footer, end.map_or(lowest, |end| (end - self.starts[at]).min(lowest)));
            }
        }
        out
    }

    /// How much boxes around the current one keep at the top of a piece, and at
    /// the bottom of the one before.
    fn kept(&self, index: usize) -> [f32; 2] {
        let from = self.starts[index];
        let [above, below] = self.clones.at(from);
        let room = self.starts.get(index + 1).map_or(f32::INFINITY, |next| next - from);
        [above.min(room), below]
    }

    fn index(&self, y: f32) -> usize {
        self.starts.partition_point(|start| *start <= y + SLACK).saturating_sub(1).max(self.least)
    }

    /// A row gap disappears at a fragmentation break. Column rules are
    /// clipped to each fragmentainer instead of overflowing the first one.
    fn gap_lines(
        &self,
        child: &Fragment,
        top: f32,
        rows: &[([f32; 2], [f32; 2])],
        out: &mut Vec<(usize, Fragment)>,
    ) {
        let FragmentContent::Lines(lines) = &child.content else {
            return;
        };
        let mut pieces: BTreeMap<usize, Vec<crate::Segment>> = BTreeMap::new();
        for line in lines.iter() {
            let mut y = child.rect.y + line.rect.y;
            if line.horizontal {
                let center = y + line.rect.height / 2.;
                let at = rows.partition_point(|(old, _)| old[1] <= center);
                if at > 0 && at < rows.len() && center <= rows[at].0[0] {
                    let before = rows[at - 1].1[1];
                    let after = rows[at].1[0];
                    if self.index(top + before - 3. * SLACK) != self.index(top + after) {
                        continue;
                    }
                    y += (before + after) / 2. - center;
                }
            }
            let start = top + y;
            let end = start + line.rect.height;
            let first = self.index(start);
            // Rules in gaps stay whole, unlike borders of tables.
            let is_whole = line.horizontal && !rows.is_empty();
            let last = if is_whole { first } else { self.index(end - 3. * SLACK).max(first) };
            for at in first..=last {
                let mut part = line.clone();
                let from = self.starts[at];
                let a = if at == first { start } else { from };
                let b = if at == last { end } else { self.starts[at + 1] };
                part.rect.y = a - from;
                part.rect.height = b - a;
                if line.horizontal {
                    part.border.width = part.rect.height;
                }
                pieces.entry(at).or_default().push(part);
            }
        }
        for (at, lines) in pieces {
            let mut piece = child.clone();
            piece.rect.y = 0.;
            piece.content = FragmentContent::Lines(lines.into());
            out.push((at, piece));
        }
    }

    /// The pieces of a box whose parent starts at `top`, each with its index
    /// and relative to where that starts. `line` is where its line starts and
    /// ends, and `floor` a place in the column where it starts, if its own is not
    /// in that.
    pub fn cut(
        &mut self,
        mut fragment: Fragment,
        top: f32,
        line: Option<[f32; 2]>,
        floor: Option<f32>,
        out: &mut Vec<(usize, Fragment)>,
    ) {
        let start = top + fragment.rect.y;
        let end = start + fragment.rect.height;
        let first = self.index(floor.unwrap_or(line.map_or(start, |[top, _]| top)));
        // Columns that were too deep to be filled can only stay together.
        let is_waiting = fragment.breaking.as_ref().is_some_and(|breaking| breaking.columns.is_some());
        if line.is_some() || is_waiting || is_solid(&fragment) || self.pieces >= self.room {
            // Lines only do if they are too tall, but not for some deep letters.
            let is_text = matches!(fragment.content, FragmentContent::Text { .. });
            let end = match line {
                Some([_, bottom]) if is_text || self.index(bottom - 3.0 * SLACK) == first => bottom,
                _ if self.slices => reach(&fragment, top),
                _ => end,
            };
            let last = self.index(end - 3.0 * SLACK).max(first);
            if self.slices && last > first && self.pieces < self.room {
                return self.slice(&fragment, start, (first, last), out);
            }
            fragment.rect.y = start - self.starts[first];
            out.push((first, fragment));
            return;
        }
        let last = self.index(end - 3.0 * SLACK).max(first);
        let skip = fragment.breaking.as_mut().and_then(|breaking| breaking.skip.take());
        skip.into_iter().for_each(|range| self.clones.skip(range));
        let mut parts: BTreeMap<usize, (Vec<Fragment>, Vec<LineSpan>)> = BTreeMap::new();
        // Which children the pieces are from, for the rows of flex containers and grids.
        let groups = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.groups));
        let groups = groups.unwrap_or_default();
        let owners = groups.owners();
        let mut origins: HashMap<usize, Vec<usize>> = HashMap::new();
        let lines = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.lines));
        let mut lines = lines.unwrap_or_default().into_iter().peekable();
        let clips = fragment.style.overflow_y != Overflow::Visible;
        let holds_absolute = fragment.style.contains_absolute();
        let clones = fragment.breaking.as_ref().is_some_and(|breaking| breaking.clones);
        if let Some(breaking) = fragment.breaking.as_ref().filter(|breaking| breaking.clones) {
            self.clones.push(breaking.edges, end);
        }
        let next = self.starts.get(first + 1).filter(|_| self.repeats);
        let room = next.map(|next| next - self.starts[first]);
        let repeated = room.and_then(|room| Repeated::new(&fragment, self.slices, room));
        let floors = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.floors));
        let floors: HashMap<usize, f32> = floors.unwrap_or_default().into_iter().collect();
        let mut found = Vec::new();
        let mut row_positions = Vec::new();
        if first != last
            && matches!(fragment.children.first().map(|f| &f.content), Some(FragmentContent::Lines(_)))
            && let Groups::Rows(rows) = &groups
        {
            for row in rows {
                let items = row.children.iter().map(|&i| fragment.children[i].rect);
                let low = items.clone().map(|r| r.y).fold(f32::INFINITY, f32::min);
                let high = items.map(|r| r.y + r.height).fold(f32::NEG_INFINITY, f32::max);
                if low.is_finite() {
                    row_positions.push(([row.top, row.bottom], [low, high]));
                }
            }
        }
        let has_borders = first != last && fragment.style.display.is_table();
        // Keyboard traversal uses the entire container's order across columns.
        let reading = fragment.children.reading_items();
        // Boxes inside of a grid can still ask for its lines.
        let grid_lines = fragment.children.grid_lines().filter(|_| first == last);
        for (index, child) in std::mem::take(&mut fragment.children).into_vec().into_iter().enumerate() {
            while lines.next_if(|line| line.children.end <= index).is_some() {}
            let line = lines.peek().filter(|line| line.children.contains(&index));
            let clips = clips && (holds_absolute || !child.style.position.leaves_flow());
            let kept = repeated.as_ref().and_then(|repeated| repeated.room_around(index, &child));
            if let Some((edges, until)) = kept {
                self.clones.push(edges, start + until);
            }
            let floor = floors.get(&index).copied();
            let is_inside = !child.style.position.leaves_flow();
            let outer = std::mem::replace(&mut self.least, if is_inside { first } else { 0 });
            let band = line.map(|line| [start + line.top, start + line.bottom]);
            let has_lines = has_borders || !row_positions.is_empty();
            if has_lines && matches!(child.content, FragmentContent::Lines(_)) {
                self.gap_lines(&child, start, &row_positions, &mut found);
            } else if is_across(&fragment, &child) {
                let cut = |cutter: &mut Self| cutter.cut(child, start, band, floor, &mut found);
                Clones::without_last(self, |cutter| &mut cutter.clones, cut);
            } else {
                self.cut(child, start, band, floor, &mut found);
            }
            self.least = outer;
            if kept.is_some() {
                self.clones.pop();
            }
            for (at, piece) in found.drain(..) {
                if clips && !(first..=last).contains(&at) {
                    continue;
                }
                let (children, spans) = parts.entry(at).or_default();
                let count = children.len();
                children.push(piece);
                if !owners.is_empty() {
                    origins.entry(at).or_default().push(index);
                }
                let Some(line) = line else { continue };
                let from = self.starts[at];
                let (top, bottom) = (start + line.top - from, start + line.bottom - from);
                match spans.last_mut().filter(|span| (span.top - top).abs() < SLACK / 2.0) {
                    Some(span) => span.children.end = count + 1,
                    None => spans.push(LineSpan { children: count..count + 1, top, bottom, ..*line }),
                }
            }
        }
        if clones {
            self.clones.pop();
        }
        let ended = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.ended));
        let copies = repeated.map(|repeated| self.repeat(&repeated, start, &ended.unwrap_or_default()));
        for (at, piece) in copies.unwrap_or_default() {
            self.pieces += size(&piece);
            parts.entry(at).or_default().0.push(piece);
        }
        let mut kept = 0.0;
        let is_whole = first == last && parts.keys().all(|at| *at == first);
        let cells = match &fragment.content {
            FragmentContent::Track(cells) => Some(cells.clone()),
            _ => None,
        };
        // What is positioned can be above the box as well.
        let least = parts.keys().next().map_or(first, |at| first.min(*at));
        let most = parts.keys().next_back().map_or(last, |at| last.max(*at));
        let own = fragment.cut.take();
        let legend = own.as_ref().and_then(|cut| cut.legend);
        // One with a legend also has a border that starts somewhere else.
        let uncut = own.clone().filter(|cut| cut.legend.is_some());
        let (whole, before) = match own.map(|cut| *cut) {
            _ if is_whole || clones => (None, 0.0),
            Some(Cut { whole, at: [_, above], .. }) => (Some(whole), above),
            None => {
                let mut whole = fragment.clone();
                (whole.rect.x, whole.rect.y, whole.node) = (0.0, 0.0, None);
                // What others keep at the breaks is not a part of this.
                let kept = (first + 1..=last).map(|index| self.kept(index));
                whole.rect.height -= kept.map(|[above, below]| above + below).sum::<f32>();
                // But what goes past the ends of columns is.
                let over = fragment.breaking.iter().flat_map(|breaking| &breaking.over);
                whole.rect.height += over.map(|[_, by]| by).sum::<f32>();
                (Some(Rc::new(whole)), 0.0)
            }
        };
        self.pieces += (most - least + 1) * (1 + cells.as_ref().map_or(0, |cells| cells.len()));
        for index in least..=most {
            let from = self.starts[index];
            let [kept_above, below] = self.kept(index);
            if index > first {
                kept += kept_above + below;
            }
            let (mut children, mut spans) = parts.remove(&index).unwrap_or_default();
            let is_outside = !(first..=last).contains(&index);
            // Floats can take up all of the column.
            let is_full = index > first
                && skip.is_some()
                && self.starts.get(index + 1).is_some_and(|next| kept_above >= next - from - SLACK);
            if (is_outside || is_full) && children.is_empty() {
                continue;
            }
            let y = if index == first { start - from } else { kept_above };
            let until = match self.starts.get(index + 1) {
                Some(next) if index < last => next - from - self.clones.at(*next)[1],
                _ => end - from,
            };
            children.iter_mut().for_each(|child| child.rect.y -= y);
            for span in &mut spans {
                (span.top, span.bottom) = (span.top - y, span.bottom - y);
            }
            let groups = groups.in_piece(&owners, origins.get(&index).map_or(&[], Vec::as_slice), &children);
            let above = (from + y - start - kept).max(0.0);
            let past = fragment.breaking.iter().flat_map(|breaking| &breaking.over);
            let past = past.map(|[end, by]| (self.index(end - 3.0 * SLACK), *by));
            let over = past.clone().filter(|(at, _)| *at == index).map(|(_, by)| by);
            let over = over.reduce(f32::max).unwrap_or(0.0);
            let over_before: f32 = past.filter(|(at, _)| *at < index).map(|(_, by)| by).sum();
            let mut piece = Fragment {
                rect: Rect {
                    y,
                    height: if is_outside { 0.0 } else { ((until - y).max(0.0) + over).max(0.0) },
                    ..fragment.rect
                },
                children: crate::fragment::Fragments::with_grid(
                    children,
                    None,
                    reading.clone(),
                    grid_lines.clone(),
                ),
                cut: match &whole {
                    Some(whole) => {
                        let (whole, at) = (whole.clone(), [0.0, before + above + over_before]);
                        Some(Box::new(Cut { whole, at, legend }))
                    }
                    None => uncut.clone(),
                },
                ..fragment.clone()
            };
            if index != first && !clones {
                piece.border.top = 0.0;
            }
            if index != last && !clones {
                piece.border.bottom = 0.0;
            }
            if let Some(cells) = &cells {
                let height = piece.rect.height;
                let shown = cells.iter().filter_map(|cell| {
                    let (top, bottom) =
                        ((cell.y - above).max(0.0), (cell.y + cell.height - above).min(height));
                    (bottom > top).then_some(Rect { y: top, height: bottom - top, ..*cell })
                });
                piece.content = FragmentContent::Track(shown.collect());
            }
            if let Some(breaking) = &mut piece.breaking {
                (breaking.lines, breaking.groups) = (spans, groups);
                breaking.over.retain(|[_, by]| *by > 0.0);
                if !is_whole {
                    breaking.repeats = None;
                }
            }
            out.push((index, piece));
        }
        if skip.is_some() {
            self.clones.end_skip();
        }
    }
}

/// The header and the footer of a table, and where the rest is. All are
/// relative to the table.
struct Repeated {
    parts: Repeats,
    header: Option<Fragment>,
    footer: Option<Fragment>,
    body: [f32; 2],
    /// Where the last section ends.
    end: f32,
}

impl Repeated {
    fn new(table: &Fragment, on_pages: bool, room: f32) -> Option<Self> {
        let parts = Repeats::new(table, on_pages, room)?;
        let of = |index: Option<usize>| {
            let mut part = table.children[index?].clone();
            leave_out(&mut part, [false; 2]);
            Some(part)
        };
        let (header, footer) = (of(parts.header), of(parts.footer));
        let mut body = [f32::INFINITY, f32::NEG_INFINITY];
        for (index, child) in table.children.iter().enumerate() {
            if is_section(child) && ![parts.header, parts.footer].contains(&Some(index)) {
                body = [body[0].min(child.rect.y), body[1].max(child.rect.y + child.rect.height)];
            }
        }
        let end = footer.as_ref().map_or(body[1], |footer| footer.rect.y + footer.rect.height);
        Some(Self { parts, header, footer, body, end: end.max(body[1]) })
    }

    /// How much room to keep in the pieces of a child, and until where.
    fn room_around(&self, index: usize, child: &Fragment) -> Option<([f32; 2], f32)> {
        let [above, below] = self.parts.edges;
        match Some(index) {
            _ if !is_section(child) => None,
            index if index == self.parts.header => None,
            index if index == self.parts.footer => Some(([above, 0.0], self.end)),
            _ => Some(([above, below], self.body[1])),
        }
    }
}

/// Takes positioned boxes out of a header that it does not contain. `contained`
/// is whether something contains absolute and fixed ones.
fn leave_out(fragment: &mut Fragment, contained: [bool; 2]) {
    let style = &fragment.style;
    let [absolute, fixed] = contained;
    let contained = [absolute || style.contains_absolute(), fixed || style.contains_fixed()];
    if contained == [true; 2] || !has_positioned(fragment) {
        return;
    }
    fragment.children.edit(|children| {
        children.retain(|child| match position(child) {
            Position::Absolute => contained[0],
            Position::Fixed => contained[1],
            _ => true,
        });
        children.iter_mut().for_each(|child| leave_out(child, contained));
    });
}

fn position(fragment: &Fragment) -> Position {
    match &fragment.content {
        FragmentContent::OutOfFlow(placeholder) => placeholder.node.style.position,
        _ => fragment.style.position,
    }
}

fn has_positioned(fragment: &Fragment) -> bool {
    fragment.children.iter().any(|child| position(child).leaves_flow() || has_positioned(child))
}
