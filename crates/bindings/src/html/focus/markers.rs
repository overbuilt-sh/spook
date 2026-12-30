//! Keyboard navigation for generated scroll markers. The DOM focus anchor is
//! the scroller; the originating element identifies a marker within the group.

use super::super::input::Key;
use crate::embedder::{Alignment, Behavior};
use crate::webidl::Cx;
use spook_css::{Display, MarkerMode, ScrollMarkerGroup};
use spook_dom::NodeId;

pub(super) struct Group {
    style: ScrollMarkerGroup,
    targets: Vec<NodeId>,
    active: NodeId,
    rtl: bool,
}

impl Group {
    pub(super) fn of(cx: &Cx, node: NodeId) -> Option<Self> {
        let view = cx.view_of(node);
        let host = view.layout_style(node)?;
        let style = host.scroll.marker_group;
        if !style.enabled()
            || host
                .parts
                .as_ref()
                .and_then(|p| p.scroll_marker_group.as_ref())
                .is_some_and(|p| p.display == Display::None || !p.visible)
        {
            return None;
        }
        // Marker order is flat tree order, independent of the reading order
        // of the slides. A nested scroll container owns its own descendants.
        let mut targets = Vec::new();
        let mut open: Vec<_> = cx.world.document.borrow().flat_children(node).collect();
        open.reverse();
        while let Some(child) = open.pop() {
            let Some(own) = view.layout_style(child) else { continue };
            if own.display == Display::None || cx.world.document.borrow().is_inert(child) {
                continue;
            }
            if let Some(marker) = own.parts.as_ref().and_then(|p| p.scroll_marker.as_ref())
                && marker.generated.content.is_some()
                && marker.display != Display::None
                && marker.visible
                && !view.boxes(child).is_empty()
            {
                targets.push(child);
            }
            if !own.overflow_x.scrolls() && !own.overflow_y.scrolls() {
                let from = open.len();
                open.extend(cx.world.document.borrow().flat_children(child));
                open[from..].reverse();
            }
        }
        let mut active = *targets.first()?;
        if style.mode == MarkerMode::Tabs {
            if let Some((owner, target)) = cx.world.input.marker.get()
                && owner == node
                && targets.contains(&target)
            {
                active = target;
            } else if let Some(port) = view.boxes(node).first() {
                // Approximate the current target by its distance from the
                // scrollport's start edges, including after manual scrolling.
                let mut nearest = f64::INFINITY;
                for &target in &targets {
                    let Some(rect) = view.boxes(target).first().copied() else { continue };
                    let mut dx = rect.x - port.x;
                    if host.rtl {
                        dx += rect.width - port.width;
                    }
                    let distance = dx.hypot(rect.y - port.y);
                    if distance < nearest {
                        nearest = distance;
                        active = target;
                    }
                }
            }
        }
        Some(Self { style, targets, active, rtl: host.rtl })
    }

    pub(super) fn after(&self) -> bool {
        // In tabs mode the selected panel belongs to its marker's scope.
        self.style.after == Some(true) && self.style.mode != MarkerMode::Tabs
    }

    pub(super) fn inactive(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.targets
            .iter()
            .copied()
            .filter(|&target| self.style.mode == MarkerMode::Tabs && target != self.active)
    }
}

pub(in crate::html) fn enter(cx: &Cx, node: NodeId, backwards: bool) {
    let Some(group) = Group::of(cx, node) else { return };
    if !cx.view_of(node).is_scroll_region(node) {
        return;
    }
    let target = if backwards && group.style.mode != MarkerMode::Tabs {
        *group.targets.last().unwrap()
    } else {
        group.active
    };
    cx.world.input.marker.set(Some((node, target)));
}

pub(in crate::html) fn press(cx: &mut Cx, focused: Option<NodeId>, key: &Key) -> bool {
    let Some((node, target)) = cx.world.input.marker.get() else { return false };
    if focused != Some(node) {
        return false;
    }
    if !cx.view_of(node).is_scroll_region(node) {
        cx.world.input.marker.set(None);
        return false;
    }
    let Some(group) = Group::of(cx, node) else { return false };
    let Some(at) = group.targets.iter().position(|&n| n == target) else { return false };
    let links = group.style.mode != MarkerMode::Tabs;
    let count = group.targets.len();
    let next = match key.key.as_str() {
        "Tab" if links => {
            let index = if key.modifiers.shift { at.wrapping_sub(1) } else { at + 1 };
            let Some(&next) = group.targets.get(index) else { return false };
            cx.world.input.marker.set(Some((node, next)));
            return true;
        }
        "Enter" | " " => target,
        "Home" if !links => group.targets[0],
        "End" if !links => group.targets[count - 1],
        "ArrowRight" | "ArrowLeft" | "ArrowDown" | "ArrowUp" if !links => {
            let forward = match key.key.as_str() {
                "ArrowRight" => !group.rtl,
                "ArrowLeft" => group.rtl,
                _ => key.key == "ArrowDown",
            };
            group.targets[(at + if forward { 1 } else { count - 1 }) % count]
        }
        _ => return false,
    };
    activate(cx, node, next, links);
    true
}

pub(in crate::html) fn click(cx: &mut Cx, node: NodeId, target: NodeId) {
    // Click handlers may have removed a marker or changed its group.
    let Some(group) = Group::of(cx, node) else { return };
    if !group.targets.contains(&target) {
        return;
    }
    let links = group.style.mode != MarkerMode::Tabs;
    if !links {
        super::set(cx, Some(node), false);
        if cx.world.document.borrow().interaction().focused != Some(node) {
            return;
        }
    }
    activate(cx, node, target, links);
}

fn activate(cx: &mut Cx, node: NodeId, next: NodeId, links: bool) {
    cx.view_of(node).scroll_into_view(next, [Alignment::Start; 2], Behavior::Auto);
    if links {
        super::set(cx, None, false);
        if cx.world.document.borrow().interaction().focused.is_none() {
            cx.world.input.start.set(Some(next));
        }
    } else {
        cx.world.input.marker.set(Some((node, next)));
    }
}
