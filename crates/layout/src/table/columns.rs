//! How wide columns are: <https://drafts.csswg.org/css-tables/#width-distribution>

use super::structure::{Cell, Table};
use crate::block::{Intrinsic, Layout, content_size, inset};
use spook_css::{ComputedStyle, LengthPercentage, Size};

/// The width of a table that is as wide as can be.
const WIDEST: f32 = 1e6;

/// What a column asks for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Track {
    min: f32,
    max: f32,
    percent: Option<f32>,
    /// What comes on top of the percentage in a table of fixed columns.
    edges: f32,
    /// Whether `max` is a width that was asked for.
    fixed: bool,
    pub void: bool,
}

/// How much is left for percentages that add up to more than everything.
fn percentages(tracks: &[Track]) -> impl Iterator<Item = Option<f32>> {
    let mut rest = 100.0f32;
    tracks.iter().map(move |track| {
        let percent = track.percent?.min(rest);
        rest -= percent;
        Some(percent)
    })
}

/// Shares `extra` among the tracks that `weight` says something about, if any.
fn share(widths: &mut [f32], extra: f32, weights: impl Iterator<Item = f32> + Clone) -> bool {
    let total: f32 = weights.clone().sum();
    if total <= 0.0 || !total.is_finite() {
        return false;
    }
    for (width, weight) in widths.iter_mut().zip(weights) {
        *width += extra * weight / total;
    }
    true
}

/// Gives each track its width, so that they add up to `target` unless they
/// need more than that.
fn distribute(target: f32, tracks: &[Track]) -> Vec<f32> {
    let percents: Vec<_> = percentages(tracks).collect();
    let guess = |level: u8| -> Vec<f32> {
        let track = |(track, percent): (&Track, &Option<f32>)| match percent {
            Some(percent) if level > 0 => (percent / 100.0 * target).max(track.min),
            None if level > 2 || (level > 1 && track.fixed) => track.max,
            _ => track.min,
        };
        tracks.iter().zip(&percents).map(track).collect()
    };
    let mut widths = guess(0);
    let mut total: f32 = widths.iter().sum();
    if target <= total {
        return widths;
    }
    // Each guess asks for more. The result is between the last that fits and
    // the first that does not.
    for level in 1..4 {
        let next = guess(level);
        let sum: f32 = next.iter().sum();
        if sum > target {
            let part = (target - total) / (sum - total);
            widths.iter_mut().zip(next).for_each(|(width, next)| *width += (next - *width) * part);
            return widths;
        }
        (widths, total) = (next, sum);
    }
    let extra = target - total;
    let pick = |test: fn(&Track) -> bool, weight: fn(&Track) -> f32| {
        tracks.iter().map(move |track| if !track.void && test(track) { weight(track) } else { 0.0 })
    };
    let auto = |track: &Track| !track.fixed && track.percent.is_none();
    let _ = share(&mut widths, extra, pick(auto, |track| track.max))
        || share(&mut widths, extra, pick(auto, |_| 1.0))
        || share(&mut widths, extra, pick(|track| track.percent.is_none(), |track| track.max))
        || share(&mut widths, extra, pick(|_| true, |track| track.percent.unwrap_or(0.0)))
        || share(&mut widths, extra, pick(|_| true, |_| 1.0));
    widths
}

/// The same if only the first row counts.
fn distribute_fixed(target: f32, tracks: &[Track]) -> Vec<f32> {
    let fixed: f32 = tracks.iter().filter(|track| track.fixed).map(|track| track.max).sum();
    let wanted = |track: &Track, percent: f32| percent / 100.0 * target + track.edges;
    let asked = tracks.iter().zip(percentages(tracks));
    let asked: f32 = asked.filter_map(|(track, percent)| Some(wanted(track, percent?))).sum();
    // Percentages give way to widths.
    let scale = if asked > 0.0 { ((target - fixed).max(0.0) / asked).min(1.0) } else { 0.0 };
    let mut widths: Vec<f32> = tracks
        .iter()
        .zip(percentages(tracks))
        .map(|(track, percent)| percent.map_or(track.max, |percent| wanted(track, percent) * scale))
        .collect();
    let extra = (target - widths.iter().sum::<f32>()).max(0.0);
    let auto = |track: &Track| if track.fixed || track.percent.is_some() || track.void { 0.0 } else { 1.0 };
    let _ = share(&mut widths, extra, tracks.iter().map(auto))
        || share(&mut widths, extra, tracks.iter().map(|track| if track.fixed { track.max } else { 0.0 }))
        || share(&mut widths, extra, tracks.iter().map(|track| track.percent.unwrap_or(0.0)))
        || share(&mut widths, extra, tracks.iter().map(|_| 1.0));
    widths
}

/// The number of percent, if a length is nothing but that.
pub fn plain_percentage(length: &LengthPercentage) -> Option<f32> {
    match length {
        LengthPercentage::Px(_) => None,
        LengthPercentage::Percent(percent) => Some(*percent),
        calc => {
            let [none, one, two] = [0.0, 100.0, 200.0].map(|basis| calc.resolve(basis));
            (none == 0.0 && (two - 2.0 * one).abs() < 0.01).then_some(one)
        }
    }
}

/// A width in pixels, or one in percent.
fn specified(style: &ComputedStyle) -> (Option<f32>, Option<f32>) {
    match &style.width {
        Size::Fixed(LengthPercentage::Px(width)) => (Some(*width), None),
        Size::Fixed(length) => (None, plain_percentage(length).filter(|percent| *percent > 0.0)),
        _ => (None, None),
    }
}

impl Table {
    /// The space between the columns that a cell covers.
    pub fn inner_spacing(&self, column: usize, count: usize) -> f32 {
        let shown = self.columns[column..column + count].iter().filter(|column| !column.void).count();
        self.spacing[0] * shown.saturating_sub(1) as f32
    }

    /// The space between all columns and at both ends.
    fn all_spacing(&self) -> f32 {
        let shown = self.columns.iter().filter(|column| !column.void).count();
        if shown == 0 { 0.0 } else { self.spacing[0] * (shown + 1) as f32 }
    }
}

impl Layout<'_> {
    /// The smallest and the preferred width of a cell, borders included.
    fn cell_widths(&self, cell: &Cell) -> [f32; 2] {
        let style = &cell.node.style;
        let edges = inset(style, 0.0);
        let horizontal = edges.left + edges.right;
        // Resolve each constraint against the same unconstrained content.
        // In particular, max-width must not narrow the range for min-width.
        let intrinsic = |kind| self.intrinsic(&cell.node, kind);
        let size = |size: &Size, fallback| match size {
            Size::MinContent => Some(intrinsic(Intrinsic::Min)),
            Size::MaxContent => Some(intrinsic(Intrinsic::Max)),
            Size::FitContentLimit(limit) if !limit.has_percentage() => {
                // Cells have no margins. The argument includes borders and padding.
                Some(self.fit_content(&cell.node, limit.resolve(0.0) - horizontal))
            }
            // There is no column width yet to resolve a percentage against.
            Size::FitContent | Size::FitContentLimit(_) => Some(intrinsic(fallback)),
            _ => content_size(size, None, horizontal, style),
        };
        let least = size(&style.min_width, Intrinsic::Min).unwrap_or(0.0);
        let min = intrinsic(Intrinsic::Min).max(least);
        let max = size(&style.width, Intrinsic::Max).unwrap_or_else(|| intrinsic(Intrinsic::Max));
        let most = size(&style.max_width, Intrinsic::Max).unwrap_or(f32::INFINITY);
        // What does not fit can only be scrolled to if the cell gets smaller. In
        // all browsers, one with a width beyond its limit is also cut to that.
        let is_beyond = specified(style).0.is_some() && max > most;
        let is_cut = style.overflow_x.scrolls() || is_beyond;
        let min = if is_cut { min.min(most).max(least) } else { min };
        let max = max.min(most).max(min);
        [min + horizontal, max + horizontal]
    }

    fn tracks<'a>(&self, table: &'a Table) -> &'a [Track] {
        table.tracks.get_or_init(|| {
            let mut tracks: Vec<Track> = table
                .columns
                .iter()
                .map(|column| {
                    let group = column.group.map(|group| &table.column_groups[group].0);
                    let own = column.node.as_ref().map(|node| specified(&node.style));
                    let (width, percent) = own
                        .filter(|own| *own != (None, None))
                        .or_else(|| Some(specified(&group?.style)))
                        .unwrap_or_default();
                    Track {
                        min: 0.0,
                        max: width.unwrap_or(0.0),
                        percent,
                        edges: 0.0,
                        fixed: width.is_some(),
                        void: column.void,
                    }
                })
                .collect();
            if table.fixed {
                first_row(table, &mut tracks);
            } else {
                self.all_rows(table, &mut tracks);
            }
            tracks
        })
    }

    /// Makes room for the content of all cells, those that cover fewer columns
    /// first.
    fn all_rows(&self, table: &Table, tracks: &mut [Track]) {
        let mut cells: Vec<&Cell> = table.cells.iter().collect();
        cells.sort_by_key(|cell| cell.columns);
        for cell in cells {
            let [min, max] = self.cell_widths(cell);
            let (width, percent) = specified(&cell.node.style);
            if let ([track], 1) = (&mut tracks[cell.column..=cell.column], cell.columns) {
                track.min = track.min.max(min);
                track.max = match (track.fixed, width.is_some()) {
                    (true, false) => track.max.max(min),
                    (false, true) => max.max(track.min),
                    _ => track.max.max(max),
                };
                track.fixed |= width.is_some();
                track.percent = percent.map(|p| p.max(track.percent.unwrap_or(0.0))).or(track.percent);
                continue;
            }
            let tracks = &mut tracks[cell.column..cell.column + cell.columns];
            if let Some(percent) = percent {
                let rest = percent - tracks.iter().filter_map(|track| track.percent).sum::<f32>();
                let open = |track: &Track| !track.void && track.percent.is_none();
                let mut shares = vec![0.0; tracks.len()];
                let by_width = tracks.iter().map(|track| if open(track) { track.max } else { 0.0 });
                let equal = tracks.iter().map(|track| if open(track) { 1.0 } else { 0.0 });
                if rest > 0.0 && (share(&mut shares, rest, by_width) || share(&mut shares, rest, equal)) {
                    for (track, share) in tracks.iter_mut().zip(shares).filter(|(_, share)| *share > 0.0) {
                        track.percent = Some(share);
                    }
                }
            }
            let spacing = table.inner_spacing(cell.column, cell.columns);
            let widths = distribute(min - spacing, tracks);
            tracks.iter_mut().zip(widths).for_each(|(track, width)| track.min = track.min.max(width));
            let widths = distribute(max - spacing, tracks);
            for (track, width) in tracks.iter_mut().zip(widths) {
                track.max = track.max.max(width).max(track.min);
            }
        }
    }

    /// The natural width of a table's content. Percentages of its columns do not
    /// widen one in an item of a flex or grid container, or in a cell.
    pub fn table_intrinsic(
        &self,
        table: &Table,
        intrinsic: Intrinsic,
        style: &ComputedStyle,
        unwidened: bool,
    ) -> f32 {
        let tracks = self.tracks(table);
        let spacing = table.all_spacing();
        let sum: f32 = tracks.iter().map(|track| if table.fixed { track.max } else { track.min }).sum();
        if table.fixed && intrinsic == Intrinsic::Max && style.width.has_percentage() {
            // This is for as much as there is, whatever is around it.
            return WIDEST.max(sum + spacing);
        }
        if intrinsic == Intrinsic::Min || table.fixed {
            return sum + spacing;
        }
        let mut widest: f32 = tracks.iter().map(|track| track.max).sum();
        if unwidened {
            return widest.max(sum) + spacing;
        }
        // Wide enough for every percentage to fit its column.
        let (mut rest, mut others) = (100.0, 0.0);
        for (track, percent) in tracks.iter().zip(percentages(tracks)) {
            match percent {
                Some(percent) if percent > 0.0 => {
                    widest = widest.max(track.max * 100.0 / percent);
                    rest -= percent;
                }
                _ => others += track.max,
            }
        }
        if others > 0.0 && rest < 100.0 {
            // As wide as can be, if nothing is left.
            widest = widest.max(if rest > 0.01 { others * 100.0 / rest } else { WIDEST });
        }
        widest.min(WIDEST).max(sum) + spacing
    }

    /// The width of each column of a table with content this wide.
    pub fn column_widths(&self, table: &Table, width: f32) -> Vec<f32> {
        let target = (width - table.all_spacing()).max(0.0);
        let tracks = self.tracks(table);
        if table.fixed { distribute_fixed(target, tracks) } else { distribute(target, tracks) }
    }
}

/// Takes the widths from the first row where the columns have none.
fn first_row(table: &Table, tracks: &mut [Track]) {
    for cell in table.cells.iter().take_while(|cell| cell.row == 0) {
        let style = &cell.node.style;
        let (width, percent) = specified(style);
        let edges = inset(style, 0.0);
        let horizontal = edges.left + edges.right;
        let count = cell.columns as f32;
        let width = width
            .and_then(|_| content_size(&style.width, None, horizontal, style))
            .map(|width| (width + horizontal - table.spacing[0] * (count - 1.0)).max(0.0) / count);
        for track in &mut tracks[cell.column..cell.column + cell.columns] {
            track.void = false;
            if !track.fixed && track.percent.is_none() {
                track.percent = percent.map(|percent| percent / count);
                track.edges = if percent.is_some() && !style.border_box { horizontal / count } else { 0.0 };
                (track.max, track.fixed) = (width.unwrap_or(0.0), width.is_some());
            }
        }
    }
}
