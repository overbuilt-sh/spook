//! Scrolling a picture of a page while the page itself is busy.

use crate::hits::HitMap;
use crate::scroll::{Gesture, Offsets, Tree, WheelTarget, clamp};
use spook_css::Overflow;
use spook_css::scroll::Overscroll;
use spook_dom::NodeId;
use spook_graphics::Scene;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

/// What is needed to scroll a [`Scene`] on another thread, just as its page
/// would. The page does the same as soon as it can, and has the last word.
#[derive(Clone)]
pub struct Ahead {
    pub(crate) hits: Arc<HitMap>,
    pub(crate) movers: Arc<Tree>,
    pub(crate) overflow: [Overflow; 2],
    pub(crate) offsets: Offsets,
    pub(crate) groups: Offsets,
    pub(crate) scroll: [f32; 2],
    /// Other documents in this one, which scroll on their own.
    pub(crate) embedded: Vec<NodeId>,
    /// Where scripts may keep the wheel from scrolling, so that only the page
    /// knows whether it does.
    pub(crate) blocked: Arc<HashSet<NodeId>>,
    pub(crate) gesture: Option<Gesture<WheelTarget>>,
}

impl Ahead {
    /// The same as [`crate::Page::wheel_started`].
    pub fn wheel_started(&mut self, at: Instant) {
        Gesture::start(&mut self.gesture, at);
    }

    /// The same as [`crate::Page::wheel_turned`]. Returns whether anything
    /// moved.
    pub fn wheel_turned(&mut self, x: f32, y: f32, by: [f32; 2], at: Instant) -> bool {
        let (hits, movers) = (&self.hits, &self.movers);
        let shifts = movers.shifts_with_groups(self.scroll, &mut self.offsets, Some(&self.groups));
        let hit = hits.find(
            [x, y],
            self.scroll,
            |mover, _| shifts[mover as usize],
            |live| live.get().transform,
            |node, _, link, marker| Some((node, link, marker.and_then(|m| m.host()))),
        );
        if hit.is_some_and(|(node, ..)| self.embedded.contains(&node) || self.blocked.contains(&node)) {
            return false;
        }
        let group = hit.and_then(|(_, _, group)| group);
        let around = hit.and_then(|(node, link, group)| match movers.of_node(node) {
            _ if group.is_some() => match group.and_then(|host| movers.group(host)) {
                Some((i, _)) => movers.movers[i as usize].around.mover,
                None => hits.mover(link),
            },
            Some((index, _)) => Some(index),
            None => hits.mover(link),
        });
        let (by, mut gesture) = Gesture::turn(self.gesture.take(), by, at);
        let mut moved = false;
        for (axis, by) in by.into_iter().enumerate().filter(|(_, by)| *by != 0.0) {
            let held = gesture.as_ref().and_then(|gesture| gesture.targets[axis]);
            let latch = gesture.is_some();
            let Some(target) = held.or_else(|| {
                if let Some(host) = group {
                    match movers.group_wheel(host, axis, by, latch, Some(&self.groups)) {
                        Ok(target) => return Some(target),
                        Err(Overscroll::Auto) => {}
                        Err(_) => return None,
                    }
                }
                self.find_scroller(around, axis, by, latch).map(WheelTarget::Box)
            }) else {
                continue;
            };
            let (range, offset) = match target {
                WheelTarget::Group(host) => {
                    let Some((_, scroller)) = movers.group(host) else { continue };
                    (scroller.range, self.groups.entry(host).or_default())
                }
                WheelTarget::Box(Some(node)) => {
                    let Some((_, scroller)) = self.movers.of_node(node) else { continue };
                    (scroller.range, self.offsets.entry(node).or_default())
                }
                WheelTarget::Box(None) => (self.movers.range, &mut self.scroll),
            };
            let before = *offset;
            offset[axis] += by;
            *offset = clamp(*offset, range);
            moved |= *offset != before;
            if let Some(gesture) = &mut gesture {
                gesture.targets[axis] = Some(target);
            }
        }
        self.gesture = gesture;
        moved
    }

    /// What scrolls along an axis, from the inside out. `None` in it stands for
    /// the page.
    fn find_scroller(
        &self,
        around: Option<u32>,
        axis: usize,
        by: f32,
        latch: bool,
    ) -> Option<Option<NodeId>> {
        let offset = |node| self.offsets.get(&node).copied().unwrap_or_default();
        match self.movers.find_scroller(around, axis, by, latch, offset) {
            Ok(node) => Some(Some(node)),
            Err(Overscroll::Auto) => {
                let [least, most] = self.movers.range[axis];
                let from = self.scroll[axis];
                let goes = (from + by).clamp(least, most) != from;
                (goes && self.overflow[axis].is_user_scrollable()).then_some(None)
            }
            Err(_) => None,
        }
    }

    /// Moves what is in a scene of the same page to where it should be by now.
    pub fn apply(&mut self, scene: &mut Scene) {
        let shifts = self.movers.shifts_with_groups(self.scroll, &mut self.offsets, Some(&self.groups));
        for (mover, shift) in self.movers.movers.iter().zip(shifts) {
            scene.moment.set_shift(&mover.shift, shift);
        }
        scene.scroll = self.scroll;
    }
}
