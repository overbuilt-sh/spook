//! Selecting the current generated scroll marker:
//! <https://drafts.csswg.org/css-overflow-5/#scroll-marker-selection>

use super::{Display, Document, Laid, NodeId, StyleMap, View};

impl View {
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
        let selected = {
            let document = self.document.borrow();
            let styles = self.styles.borrow();
            let map = styles.map();
            let mut pinned = self.marker_targets.borrow_mut();
            pinned.retain(|host, (_, destination)| {
                map.get(host).is_some_and(|s| s.scroll.marker_group.enabled())
                    && self.destination(Some(*host)) == *destination
            });
            let mut selected = Vec::new();
            for host in map.marker_hosts() {
                let target = pinned.get(&host).map(|(target, _)| *target);
                let current = self.select_marker(&document, map, &laid, host, target);
                if target != current {
                    pinned.remove(&host);
                }
                selected.extend(current);
            }
            selected
        };
        // One feedback pass per update: a marker rule can itself change layout.
        let changed = self.styles.borrow_mut().select_markers(selected);
        if changed {
            self.container_changes.set(self.container_changes.get() + 1);
            self.update_containers();
        }
        self.marker_stamp.set(Some((laid.number, self.scrolls.get(), self.restyled.get())));
    }

    fn select_marker(
        &self,
        document: &Document,
        map: &StyleMap,
        laid: &Laid,
        host: NodeId,
        pinned: Option<NodeId>,
    ) -> Option<NodeId> {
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
                if pinned == Some(id) {
                    return Some(id);
                }
                targets.push((id, place.rect));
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
                let margin = map[id].scroll.margin.get(side).resolve(0.0);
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
