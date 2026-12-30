//! Selecting the current generated scroll marker:
//! <https://drafts.csswg.org/css-overflow-5/#scroll-marker-selection>

use super::{Behavior, Display, Document, Laid, NodeId, Rect, StyleMap, View};
use spook_layout::Fragment;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Marker {
    Element(NodeId),
    Column(usize),
}

/// The multicol layout flattens a column's children into the container.
/// Recover the box and the fragment range, including overflow columns.
fn columns(host: &Fragment) -> impl Iterator<Item = (Rect, &[Fragment])> {
    host.children.iter().enumerate().filter_map(move |(i, child)| {
        let (area, count) = child.scrolling.as_ref()?.column?;
        let rect = Rect {
            x: (child.rect.x + area.x).into(),
            y: (child.rect.y + area.y).into(),
            width: area.width.into(),
            height: area.height.into(),
        };
        Some((rect, host.children.get(i..i + count)?))
    })
}

impl View {
    /// A targeted scroll can end at the same clamped offset for several
    /// columns. Prefer a preceding marker within the target's own column.
    pub(super) fn target_column(&self, laid: &Laid, node: NodeId, revealing_focus: bool) {
        let styles = self.styles.borrow();
        let map = styles.map();
        if !map.has_marker_groups() {
            return;
        }
        let document = self.document.borrow();
        for host in document.flat_ancestors(node).skip(1) {
            let Some(style) = map.get(&host) else { continue };
            if !style.scroll.marker_group.enabled()
                || style.parts.as_ref().is_none_or(|p| p.column_marker.is_none())
            {
                continue;
            }
            let Some(fragment) = laid.find(&document, host) else { continue };
            // Focusing a box split across columns must not switch away from
            // the tab containing the visible piece. Explicit scrollIntoView
            // still targets the first fragment in flow order.
            let preferred = style.parts.as_ref().and_then(|p| p.marker_columns.1);
            let mut found = None;
            'pieces: for (index, (_, children)) in columns(fragment).enumerate() {
                let mut marker = Marker::Column(index);
                let mut open: Vec<_> = children.iter().rev().collect();
                while let Some(child) = open.pop() {
                    if let Some(id) = child.node {
                        if map
                            .get(&id)
                            .and_then(|s| s.parts.as_ref())
                            .and_then(|p| p.scroll_marker.as_ref())
                            .is_some_and(|m| m.generated.content.is_some() && m.display != Display::None)
                        {
                            marker = Marker::Element(id);
                        }
                        if id == node {
                            if revealing_focus && preferred == Some(index) {
                                found = Some(Marker::Column(index));
                                break 'pieces;
                            }
                            found.get_or_insert(marker);
                            if !revealing_focus || preferred.is_none_or(|at| at <= index) {
                                break 'pieces;
                            }
                            continue 'pieces;
                        }
                    }
                    open.extend(child.children.iter().rev());
                }
            }
            if let Some(marker) = found {
                self.pin(host, marker);
            }
        }
    }

    pub(super) fn pin(&self, host: NodeId, marker: Marker) {
        let destination = self.destination(Some(host));
        self.marker_targets.borrow_mut().insert(host, (marker, destination));
        self.marker_stamp.set(None);
        self.signal.wake();
    }

    pub(super) fn column_members(&self, host: NodeId) -> Vec<Vec<NodeId>> {
        let laid = self.laid();
        let document = self.document.borrow();
        let Some(fragment) = laid.find(&document, host) else { return Vec::new() };
        columns(fragment)
            .map(|(_, children)| {
                let mut seen = super::HashSet::new();
                let mut members = Vec::new();
                let mut open: Vec<_> = children.iter().rev().collect();
                while let Some(child) = open.pop() {
                    if let Some(id) = child.node
                        && id != host
                        && !child.style.is_part
                        && document.element(id).is_some()
                        && seen.insert(id)
                    {
                        members.push(id);
                    }
                    open.extend(child.children.iter().rev());
                }
                members
            })
            .collect()
    }

    pub(super) fn scroll_to_column(&self, host: NodeId, index: usize) -> bool {
        let laid = self.laid();
        let to = {
            let document = self.document.borrow();
            let Some(fragment) = laid.find(&document, host) else { return false };
            let Some((column, _)) = columns(fragment).nth(index) else { return false };
            let Some(parts) = &fragment.style.parts else { return false };
            let Some(marker) = (if parts.marker_columns.1 == Some(index) {
                &parts.current_column_marker
            } else {
                &parts.column_marker
            }) else {
                return false;
            };
            if fragment.style.marker_is_inert(marker)
                || !fragment.style.scroll.marker_group.enabled()
                || marker.display == Display::None
                || marker.generated.content.is_none()
            {
                return false;
            }
            let style = &fragment.style;
            let mut to = [0.0; 2];
            for side in [style.writing.side(0), style.writing.side(if style.rtl { 1 } else { 3 })] {
                let axis = usize::from(side == 0 || side == 2);
                let extent = if axis == 0 {
                    fragment.rect.width - fragment.border.left - fragment.border.right
                } else {
                    fragment.rect.height - fragment.border.top - fragment.border.bottom
                };
                let padding = style.scroll.padding.get(side).as_ref().map_or(0.0, |p| p.resolve(extent));
                to[axis] = match side {
                    0 => column.y as f32 - fragment.border.top - padding,
                    1 => {
                        (column.x + column.width) as f32 - fragment.rect.width
                            + fragment.border.right
                            + padding
                    }
                    2 => {
                        (column.y + column.height) as f32 - fragment.rect.height
                            + fragment.border.bottom
                            + padding
                    }
                    _ => column.x as f32 - fragment.border.left - padding,
                };
            }
            to
        };
        self.scroll_to_place(Some(host), to, Behavior::Auto);
        self.pin(host, Marker::Column(index));
        true
    }

    pub(super) fn update_markers(&self) {
        // Many CSSOM reads (and a Tab walk) can share one selection pass.
        if let Some((layout, scrolls, styles)) = self.marker_stamp.get()
            && scrolls == self.scrolls.get()
            && styles == self.restyled.get()
            && self.laid.borrow().as_ref().is_some_and(|laid| laid.number == layout)
        {
            return;
        }
        let laid = self.lay_out_once(false);
        let (selected, groups) = {
            let document = self.document.borrow();
            let styles = self.styles.borrow();
            let map = styles.map();
            let mut pinned = self.marker_targets.borrow_mut();
            pinned.retain(|host, (_, destination)| {
                map.get(host).is_some_and(|s| s.scroll.marker_group.enabled())
                    && self.destination(Some(*host)) == *destination
            });
            let mut selected = Vec::new();
            let mut groups = Vec::new();
            for host in map.marker_hosts() {
                let target = pinned.get(&host).map(|(target, _)| *target);
                let mut boxes = Vec::new();
                if map
                    .get(&host)
                    .and_then(|s| s.parts.as_ref())
                    .and_then(|p| p.column_marker.as_ref())
                    .is_some_and(|m| m.generated.content.is_some() && m.display != Display::None)
                    && let Some(fragment) = laid.find(&document, host)
                {
                    boxes.extend(columns(fragment).map(|(rect, _)| rect));
                }
                let current = self.select_marker(&document, map, &laid, host, target, &boxes);
                if target != current {
                    pinned.remove(&host);
                }
                let mut active = None;
                match current {
                    Some(Marker::Element(id)) => selected.push(id),
                    Some(Marker::Column(index)) => active = Some(index),
                    None => {}
                }
                if !boxes.is_empty() {
                    groups.push((host, (boxes.len(), active)));
                }
            }
            (selected, groups)
        };
        // One feedback pass per update: a marker rule can itself change layout.
        let changed = self.styles.borrow_mut().select_markers(selected, groups);
        if changed {
            self.container_changes.set(self.container_changes.get() + 1);
            self.update_containers();
            laid.movers.reveal_markers(self.styles.borrow().map(), &laid.movers);
        }
        self.marker_stamp.set(Some((laid.number, self.scrolls.get(), self.restyled.get())));
    }

    fn select_marker(
        &self,
        document: &Document,
        map: &StyleMap,
        laid: &Laid,
        host: NodeId,
        pinned: Option<Marker>,
        boxes: &[Rect],
    ) -> Option<Marker> {
        let style = map.get(&host)?;
        if !(style.overflow_x.scrolls() || style.overflow_y.scrolls())
            || style
                .parts
                .as_ref()
                .and_then(|p| p.scroll_marker_group.as_ref())
                .is_some_and(|p| p.display == Display::None)
        {
            return None;
        }
        let container = laid.place(document, host)?;
        let port = container.rect;
        let border = container.border;
        let size = [
            (port.width as f32 - border.left - border.right).max(0.0),
            (port.height as f32 - border.top - border.bottom).max(0.0),
        ];
        let mut targets = Vec::new();
        for (index, rect) in boxes.iter().enumerate() {
            let marker = Marker::Column(index);
            if pinned == Some(marker) {
                return pinned;
            }
            targets.push((marker, Rect { x: port.x + rect.x, y: port.y + rect.y, ..*rect }));
        }
        let mut pending: Vec<_> = document.flat_children(host).collect();
        pending.reverse();
        while let Some(id) = pending.pop() {
            let Some(own) = map.get(&id) else { continue };
            if own.display == Display::None {
                continue;
            }
            if let Some(marker) = own.parts.as_ref().and_then(|p| p.scroll_marker.as_ref())
                && marker.generated.content.is_some()
                && marker.display != Display::None
                && let Some(place) = laid.place(document, id)
            {
                if pinned == Some(Marker::Element(id)) {
                    return pinned;
                }
                targets.push((Marker::Element(id), place.rect));
            }
            if !own.skips_content() && !own.overflow_x.scrolls() && !own.overflow_y.scrolls() {
                let from = pending.len();
                pending.extend(document.flat_children(id));
                pending[from..].reverse();
            }
        }
        let range = laid.movers.of_node(host).map(|(_, s)| s.range).unwrap_or_default();
        let destination = self.destination(Some(host));
        // Process block then inline, retaining ties in flat-tree order. Work
        // in distances from the logical start, including negative RTL offsets.
        for side in [style.writing.side(0), style.writing.side(if style.rtl { 1 } else { 3 })] {
            let axis = usize::from(side == 0 || side == 2);
            let [low, high] = range[axis];
            if targets.len() < 2 || high <= low {
                continue;
            }
            let extent = size[axis];
            let padding = style.scroll.padding.get(side).as_ref().map_or(0.0, |p| p.resolve(extent));
            let positions = targets.iter().map(|(id, rect)| {
                let margin = match id {
                    Marker::Element(id) => map[id].scroll.margin.get(side).resolve(0.0),
                    Marker::Column(_) => 0.0,
                };
                let distance = match side {
                    0 => (rect.y - port.y) as f32 - border.top,
                    1 => (port.x + port.width - rect.x - rect.width) as f32 - border.right,
                    2 => (port.y + port.height - rect.y - rect.height) as f32 - border.bottom,
                    _ => (rect.x - port.x) as f32 - border.left,
                };
                distance - margin - padding
            });
            let at = if side == 1 || side == 2 { high - destination[axis] } else { destination[axis] - low };
            let mut positions: Vec<_> = positions.collect();
            let selected = choose(&mut positions, extent, high - low, at);
            let mut positions = positions.into_iter();
            targets.retain(|_| positions.next() == Some(selected));
        }
        targets.first().map(|(id, _)| *id)
    }
}

fn choose(positions: &mut [f32], size: f32, range: f32, at: f32) -> f32 {
    // Compress unreachable starts and ends into the outer eighths of the
    // scrollport, so the last marker can be selected at the scroll limit.
    let edge = (size / 8.0).min(range / 2.0);
    let end = range - edge;
    let min = positions.iter().copied().fold(edge, f32::min);
    let max = positions.iter().copied().fold(end, f32::max);
    for p in positions.iter_mut() {
        if *p < edge {
            *p = (*p - min) / (edge - min) * edge;
        } else if *p > end {
            *p = (*p - end) / (max - end) * edge + end;
        }
    }
    let mut before = f32::NEG_INFINITY;
    let mut after = f32::INFINITY;
    for &p in positions.iter() {
        if p <= at {
            before = before.max(p);
        } else {
            after = after.min(p);
        }
    }
    if before == f32::NEG_INFINITY || (before < at - size / 2.0 && after < at + size / 2.0) {
        after
    } else {
        before
    }
}

#[cfg(test)]
mod tests {
    use super::choose;

    #[test]
    fn distributes_unreachable_starts_and_ends_before_selecting() {
        let positions = [-10.0, 0.0, 40.0, 100.0, 110.0];
        for (at, expected) in [(0.0, 0.0), (5.0, 5.0), (40.0, 40.0), (95.0, 95.0), (100.0, 100.0)] {
            let mut candidates = positions;
            assert_eq!(choose(&mut candidates, 80.0, 100.0, at), expected);
        }
    }

    #[test]
    fn switches_only_when_the_previous_start_has_left_the_near_half() {
        let mut positions = [0.0, 80.0, 160.0];
        assert_eq!(choose(&mut positions, 100.0, 160.0, 50.0), 0.0);
        assert_eq!(choose(&mut positions, 100.0, 160.0, 51.0), 80.0);
    }
}
