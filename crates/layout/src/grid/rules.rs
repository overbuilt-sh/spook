//! Decorations are on track boundaries, not the edges of aligned children.
use super::{Grid, Lanes};
use crate::gaps::Decorations;
use std::ops::Range;

/// How many cells a grid without items can have for its rules to look at each.
const MANY_CELLS: usize = 10_000;

fn mirror([a, b]: [f32; 2], width: f32) -> [f32; 2] {
    [width - b, width - a]
}

fn interval(lanes: &Lanes, range: Range<usize>) -> [f32; 2] {
    let first = range.start;
    let end = range.end;
    let start = if first == 0 { lanes.tracks[0][0] } else { lanes.end(first) };
    let last = lanes.tracks.get(end).map_or_else(|| lanes.last(), |t| t[0]);
    [start, last]
}

pub(super) fn grid(decorations: &mut Decorations, grid: &Grid, axes: [&Lanes; 2], width: f32, rtl: bool) {
    for axis in 0..2 {
        let horizontal = axis == 0;
        let rule = decorations.rules(horizontal);
        let (tracks, cross) = (axes[axis], axes[1 - axis]);
        let count = tracks.tracks.len();
        let n = cross.tracks.len();
        if !rule.visible() || count < 2 || n == 0 {
            continue;
        }
        let hidden = grid.collapsed(axis);
        let visible: Vec<_> = (0..count).filter(|&i| !hidden[i]).collect();
        let mut cuts = Vec::new();
        let mut occupied = vec![0u8; n];
        // Lines go through a grid that has far more cells than items, instead of
        // ending at each of them.
        let is_whole = count * n > MANY_CELLS + 100 * grid.items.len();
        let check = !is_whole && matches!(rule.visibility, "around" | "between");
        for (i, pair) in visible.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            let mut center = (tracks.end(a + 1) + tracks.tracks[b][0]) / 2.;
            let mut bounds = [cross.tracks[0][0], cross.last()];
            cuts.clear();
            if check {
                occupied.fill(0);
            }
            if rule.breaks != "none" || check {
                for item in &grid.items {
                    let span = &item.place[axis];
                    let first = span.contains(&a);
                    let second = span.contains(&b);
                    if !first && !second {
                        continue;
                    }
                    let range = item.place[1 - axis].clone();
                    if first && second && rule.breaks != "none" {
                        cuts.push(interval(cross, range.clone()));
                    }
                    if check {
                        for v in &mut occupied[range] {
                            *v |= u8::from(first) | u8::from(second) << 1;
                        }
                    }
                }
            }
            if check {
                for (j, &v) in occupied.iter().enumerate() {
                    if v == 0 || rule.visibility == "between" && v != 3 {
                        cuts.push(interval(cross, j..j + 1));
                    }
                }
            }
            if rule.breaks == "intersection" && !is_whole {
                cuts.extend((1..n).map(|j| [cross.end(j), cross.tracks[j][0]]));
            }
            if rtl {
                if horizontal {
                    bounds = mirror(bounds, width);
                    for c in &mut cuts {
                        *c = mirror(*c, width);
                    }
                } else {
                    center = width - center;
                }
            }
            decorations.line(horizontal, i, visible.len() - 1, center, bounds, &mut cuts);
        }
    }
}

pub(super) struct Placed {
    pub tracks: Range<usize>,
    pub at: f32,
    pub size: f32,
}

pub(super) struct Stack {
    pub across: bool,
    pub rtl: bool,
    pub reverse: bool,
    pub reverse_tracks: bool,
    pub gap: f32,
    pub offset: f32,
    pub size: f32,
    pub width: f32,
    pub extent: f32,
}

pub(super) fn packed(
    decorations: &mut Decorations,
    lanes: &Lanes,
    items: &[Placed],
    stack: Stack,
    collapsed: &[bool],
) {
    let Stack { across, rtl, reverse, reverse_tracks, gap, offset, size, width, extent } = stack;
    let count = lanes.tracks.len();
    let mut seen = vec![false; count];
    let mut cuts = vec![Vec::new(); count];
    let mut gutters = vec![Vec::new(); count];
    let mut occupied = vec![Vec::new(); count];
    let rule = decorations.rules(across);
    let check = matches!(rule.visibility, "around" | "between");
    let physical = |a: f32, b: f32| {
        if reverse { mirror([a + offset, b + offset], size) } else { [a + offset, b + offset] }
    };
    for item in items {
        let start = item.tracks.start;
        let end = item.tracks.end;
        let stop = item.at + item.size;
        // A spanning item starts at one shared stacking position. When
        // any of its tracks already has an item, each gets a gutter.
        let follows = seen[start..end].iter().any(|&v| v);
        if rule.breaks != "none" {
            for cut in &mut cuts[start + 1..end] {
                cut.push(physical(item.at - gap, stop + gap));
            }
        }
        for i in start..end {
            if check {
                occupied[i].push(physical(item.at, stop));
            }
            if follows {
                let mut bounds = [lanes.tracks[i][0], lanes.end(i + 1)];
                let mut edges = [i.checked_sub(1), (i + 1 < count).then_some(i)].map(|index| {
                    index
                        .map(|j| {
                            crate::gaps::Crossing::new(
                                lanes.gap,
                                rule,
                                if reverse_tracks { count - 2 - j } else { j },
                                count - 1,
                            )
                        })
                        .unwrap_or_default()
                });
                if !across && rtl {
                    bounds = mirror(bounds, width);
                    edges.reverse();
                }
                let center = physical(item.at - gap / 2., item.at - gap / 2.)[0];
                gutters[i].push((center, bounds, edges));
                if rule.breaks == "intersection" {
                    for cut in &mut cuts[i..=(i + 1).min(count - 1)] {
                        cut.push(physical(item.at - gap, item.at));
                    }
                }
            }
            seen[i] = true;
        }
    }
    for track in &gutters {
        for (i, &(at, bounds, edges)) in track.iter().enumerate() {
            decorations.between(!across, (i, track.len()), at, bounds, &mut [], edges);
        }
    }
    let visible: Vec<_> = (0..count).filter(|&i| !collapsed[i]).collect();
    for (index, pair) in visible.windows(2).enumerate() {
        let (prev, i) = (pair[0], pair[1]);
        let cut = &mut cuts[i];
        if rule.breaks == "normal" && !cut.is_empty() && gap > 0. {
            // Extend a spanner interruption through overlapping gutters on
            // either side. Isolated gutters leave a normal rule continuous.
            let mut windows: Vec<_> = cut.drain(..).map(|range| (range, true)).collect();
            for &(center, _, _) in gutters[prev].iter().chain(&gutters[i]) {
                windows.push(([center - gap / 2., center + gap / 2.], false));
            }
            windows.sort_unstable_by(|a, b| a.0[0].total_cmp(&b.0[0]));
            let mut current = windows[0];
            for &(range, spanner) in &windows[1..] {
                if range[0] < current.0[1] {
                    current.0[1] = current.0[1].max(range[1]);
                    current.1 |= spanner;
                } else {
                    if current.1 {
                        cut.push(current.0);
                    }
                    current = (range, spanner);
                }
            }
            if current.1 {
                cut.push(current.0);
            }
        }
        if check {
            let mut empty = |ranges: &mut Vec<[f32; 2]>| {
                ranges.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
                let mut last = 0.;
                for &[a, b] in ranges.iter() {
                    if a > last + gap {
                        cut.push([last, a]);
                    }
                    last = b;
                }
                if last < size {
                    cut.push([last, size]);
                }
            };
            if rule.visibility == "between" {
                empty(&mut occupied[prev]);
                empty(&mut occupied[i]);
            } else {
                let mut both = occupied[prev].clone();
                both.extend_from_slice(&occupied[i]);
                empty(&mut both);
            }
        }
        let mut center = (lanes.end(prev + 1) + lanes.tracks[i][0]) / 2.;
        if !across && rtl {
            center = width - center;
        }
        let index = if reverse_tracks { visible.len() - 2 - index } else { index };
        decorations.line(across, index, visible.len() - 1, center, physical(0., extent), cut);
    }
}
