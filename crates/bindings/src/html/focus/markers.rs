//! Keyboard navigation for generated scroll markers. The DOM focus anchor is
//! the scroller. Column indices are scoped to that scroller's latest layout.

use super::super::input::Key;
use crate::embedder::{Alignment, Behavior};
use crate::webidl::Cx;
use spook_css::{Display, MarkerMode, ScrollMarkerGroup};
use spook_dom::NodeId;
use spook_js::FastSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::html) enum Target {
    Element(NodeId),
    // Remember the first member so reflow cannot silently substitute a panel.
    Column(usize, Option<NodeId>),
}

pub(super) struct Group {
    style: ScrollMarkerGroup,
    targets: Vec<Target>,
    active: Target,
    forward: [u8; 2],
    excluded: Vec<NodeId>,
}

impl Group {
    pub(super) fn of(cx: &Cx, node: NodeId) -> Option<Self> {
        {
            let document = cx.world.document.borrow();
            if !document.is_connected(node) || document.is_inert(node) {
                return None;
            }
        }
        let view = cx.view_of(node);
        let host = view.layout_style(node)?;
        let style = host.scroll.marker_group;
        let parts = host.parts.as_deref();
        let group = parts.and_then(|p| p.scroll_marker_group.as_deref()).unwrap_or(&host);
        if !style.enabled() || !group.visible || group.display == Display::None {
            return None;
        }
        let forward = [group.writing.side(2), group.writing.side(if group.rtl { 3 } else { 1 })];
        let mut targets = Vec::new();
        let mut columns = Vec::new();
        let mut selected = None;
        if let Some(parts) = parts.filter(|p| p.marker_columns.0 != 0) {
            columns = view.marker_columns(node);
            let mut earlier = FastSet::<NodeId>::default();
            for (index, members) in columns.iter().enumerate() {
                // A continuing wrapper belongs to this tab too, but restarting
                // link navigation before it would revisit the previous column.
                let first = members.iter().copied().find(|id| !earlier.contains(id));
                earlier.extend(members.iter().copied());
                let current = parts.marker_columns.1 == Some(index);
                let marker = if current { &parts.current_column_marker } else { &parts.column_marker };
                if let Some(marker) = marker
                    && marker.generated.content.is_some()
                    && marker.display != Display::None
                    && marker.visible
                    && !host.marker_is_inert(marker)
                {
                    let target = Target::Column(index, first.or_else(|| members.first().copied()));
                    targets.push(target);
                    if current {
                        selected = Some(target);
                    }
                }
            }
        }
        // Marker order is flat tree order, independent of the reading order
        // of the slides. A nested scroll container owns its own descendants.
        let mut elements = Vec::new();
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
                && !host.marker_is_inert(marker)
                && !view.boxes(child).is_empty()
            {
                elements.push(child);
                targets.push(Target::Element(child));
            }
            if !own.skips_content() && !own.overflow_x.scrolls() && !own.overflow_y.scrolls() {
                let from = open.len();
                open.extend(cx.world.document.borrow().flat_children(child));
                open[from..].reverse();
            }
        }
        let first = *targets.first()?;
        let mut active = first;
        let mut excluded = Vec::new();
        if style.mode == MarkerMode::Tabs {
            active =
                selected.or_else(|| view.current_marker(&elements).map(Target::Element)).unwrap_or(first);
            // An element is eligible if any of its fragments are in the
            // selected column, even if it also occurs in an inactive one.
            let document = cx.world.document.borrow();
            let mut visible = FastSet::<NodeId>::default();
            if let Target::Column(index, _) = active {
                visible.extend(columns[index].iter().copied());
            }
            excluded.extend(columns.iter().flatten().copied().filter(|id| match active {
                Target::Column(..) => !visible.contains(id),
                Target::Element(panel) => !document.flat_ancestors(*id).any(|n| n == panel),
            }));
        }
        Some(Self { style, targets, active, forward, excluded })
    }

    pub(super) fn after(&self) -> bool {
        // In tabs mode the selected panel belongs to its marker's scope.
        self.style.after == Some(true) && self.style.mode != MarkerMode::Tabs
    }

    pub(super) fn inactive(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.targets.iter().copied().filter_map(|target| {
            let Target::Element(id) = target else { return None };
            (self.style.mode == MarkerMode::Tabs
                && matches!(self.active, Target::Element(_))
                && target != self.active)
                .then_some(id)
        })
    }

    pub(super) fn excluded(&self) -> &[NodeId] {
        &self.excluded
    }
}

pub(in crate::html) fn enter(cx: &Cx, node: NodeId, backwards: bool) {
    cx.world.input.marker.set(None);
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
    let clear = || {
        cx.world.input.marker.set(None);
        // Tab may still leave the host, but a stale activation must not
        // become a Space or arrow scroll on the host itself.
        matches!(
            key.key.as_str(),
            "Enter" | " " | "Home" | "End" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
        )
    };
    if focused != Some(node) || !cx.view_of(node).is_scroll_region(node) || !super::is_focusable(cx, node) {
        return clear();
    }
    let Some(group) = Group::of(cx, node) else {
        return clear();
    };
    if !group.targets.contains(&target) {
        return clear();
    }
    let links = group.style.mode != MarkerMode::Tabs;
    let target = if links { target } else { group.active };
    let Some(at) = group.targets.iter().position(|&n| n == target) else { return false };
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
            let side = match key.key.as_str() {
                "ArrowUp" => 0,
                "ArrowRight" => 1,
                "ArrowDown" => 2,
                _ => 3,
            };
            group.targets[(at + if group.forward.contains(&side) { 1 } else { count - 1 }) % count]
        }
        _ => return false,
    };
    activate(cx, node, next, links);
    true
}

pub(in crate::html) fn clicked_target(
    cx: &Cx,
    node: NodeId,
    target: NodeId,
    column: Option<usize>,
) -> Option<Target> {
    let Some(index) = column else { return Some(Target::Element(target)) };
    Group::of(cx, node)?.targets.into_iter().find(|t| matches!(t, Target::Column(i, _) if *i == index))
}

pub(in crate::html) fn click(cx: &mut Cx, node: NodeId, target: Target) {
    // Click handlers may have removed a marker or changed its group.
    let Some(group) = Group::of(cx, node) else { return };
    if !group.targets.contains(&target) {
        return;
    }
    let links = group.style.mode != MarkerMode::Tabs;
    if !links {
        if !super::is_focusable(cx, node) {
            return;
        }
        cx.world.input.focused_by_mouse.set(true);
        super::set(cx, Some(node), false);
        if cx.world.document.borrow().interaction().focused != Some(node) || !super::is_focusable(cx, node) {
            return;
        }
        if !Group::of(cx, node)
            .is_some_and(|g| g.style.mode == MarkerMode::Tabs && g.targets.contains(&target))
        {
            return;
        }
    }
    activate(cx, node, target, links);
}

fn activate(cx: &mut Cx, node: NodeId, next: Target, links: bool) {
    match next {
        Target::Element(id) => {
            cx.view_of(node).scroll_into_view(id, [Alignment::Start; 2], Behavior::Auto);
            cx.view_of(node).activate_marker(node, id);
        }
        Target::Column(index, _) => {
            if !cx.view_of(node).activate_column(node, index) {
                cx.world.input.marker.set(None);
                return;
            }
        }
    }
    if links {
        super::set(cx, None, false);
        if cx.world.document.borrow().interaction().focused.is_none()
            && Group::of(cx, node)
                .is_some_and(|g| g.style.mode != MarkerMode::Tabs && g.targets.contains(&next))
        {
            let start = &cx.world.input.start;
            match next {
                Target::Element(id) => start.set(Some(id)),
                Target::Column(_, Some(first)) => start.before(&cx.world.document.borrow(), first),
                Target::Column(_, None) => start.set(Some(node)),
            }
        }
    } else {
        cx.world.input.marker.set(Some((node, next)));
    }
}
