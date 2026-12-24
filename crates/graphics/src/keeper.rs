//! Decides which decoded pictures stay in memory.
//!
//! All of them together have a budget. What is near the visible part of a page
//! is always ready, so that nothing is decoded while a page scrolls. This all
//! happens on a thread of its own.

use crate::bitmap::{Bitmap, Need, forget_pictures};
use crate::{DisplayItem, Scene, damage};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// How often to look for pictures that nobody needs, while there may be any.
const TIDY: Duration = Duration::from_secs(2);
/// How far pictures can be from what is visible to be ready, in times its size.
const NEAR: f32 = 2.0;

/// A picture that a scene has.
pub struct Shown {
    bitmap: Weak<Bitmap>,
    /// How far from the visible part it is, and what drawing it there takes.
    /// `None` if that is too far.
    near: Option<(f32, Need)>,
}

/// The pictures in a scene that is drawn with this size, in device pixels.
pub fn pictures(scene: &Scene, [width, height]: [u32; 2], scale: f32) -> Vec<Shown> {
    let mut shown = Vec::new();
    let [width, height] = [width as f32, height as f32];
    damage::each_place(scene, scale, |item, transform| {
        let distance = damage::drawn(item, transform).map_or(0.0, |[left, top, right, bottom]| {
            let across = (left - width).max(-right).max(0.0) / width.max(1.0);
            let down = (top - height).max(-bottom).max(0.0) / height.max(1.0);
            across.max(down)
        });
        let near = (distance <= NEAR).then_some(distance);
        if let DisplayItem::Image { bitmap, tiling, .. } = item {
            let near = near.map(|distance| (distance, Need::new(bitmap, tiling, transform)));
            shown.push(Shown { bitmap: Arc::downgrade(bitmap), near });
        } else {
            within(item, near, &mut shown);
        }
    });
    shown
}

/// Pictures that something else is made of.
fn within(item: &DisplayItem, near: Option<f32>, shown: &mut Vec<Shown>) {
    let mut all = |items: &[DisplayItem]| {
        for item in items {
            if let DisplayItem::Image { bitmap, .. } = item {
                let near = near.map(|distance| (distance, Need::Original));
                shown.push(Shown { bitmap: Arc::downgrade(bitmap), near });
            }
            within(item, near, shown);
        }
    };
    match item {
        DisplayItem::Drawing { items, .. } => all(items),
        DisplayItem::PushMask(layers) => layers.iter().for_each(|layer| all(&layer.items)),
        _ => {}
    }
}

enum Order {
    Show(u64, Vec<Shown>),
    Look,
}

/// Has a thread that decodes pictures before they are needed, and forgets them
/// when they are not.
pub struct Keeper {
    orders: Sender<Order>,
}

impl Keeper {
    pub fn start() -> std::io::Result<Self> {
        let (orders, inbox) = channel();
        std::thread::Builder::new().name("pictures".into()).spawn(move || run(&inbox))?;
        Ok(Self { orders })
    }

    /// Replaces what a window or a part of it shows.
    pub fn show(&self, place: u64, pictures: Vec<Shown>) {
        // This only fails once the thread is gone. Then all pictures stay.
        let _ = self.orders.send(Order::Show(place, pictures));
    }

    /// There are new pictures, which may not be shown.
    pub fn look(&self) {
        let _ = self.orders.send(Order::Look);
    }
}

fn run(inbox: &Receiver<Order>) {
    let mut places: HashMap<u64, Vec<Shown>> = HashMap::new();
    let mut due: Option<Instant> = None;
    loop {
        let first = match due {
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
        };
        let mut next = match first {
            Ok(order) => Some(order),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // What came last counts, also if it comes while pictures are decoded.
        while let Some(order) = next.take() {
            due.get_or_insert_with(|| Instant::now() + TIDY);
            follow(order, &mut places);
            inbox.try_iter().for_each(|order| follow(order, &mut places));
            for (bitmap, need) in near(&places) {
                bitmap.prepare(need);
                next = inbox.try_recv().ok();
                if next.is_some() {
                    break;
                }
            }
        }
        if due.is_some_and(|due| due <= Instant::now()) {
            let near = near(&places);
            let shown: Vec<_> = places.values().flatten().filter_map(|it| it.bitmap.upgrade()).collect();
            due = forget_pictures(&shown, &near).then(|| Instant::now() + TIDY);
        }
    }
}

fn follow(order: Order, places: &mut HashMap<u64, Vec<Shown>>) {
    match order {
        Order::Show(place, pictures) if pictures.is_empty() => _ = places.remove(&place),
        Order::Show(place, pictures) => _ = places.insert(place, pictures),
        Order::Look => {}
    }
}

/// What should be ready, nearest first.
fn near(places: &HashMap<u64, Vec<Shown>>) -> Vec<(Arc<Bitmap>, Need)> {
    let all = places.values().flatten();
    let mut near: Vec<_> =
        all.filter_map(|it| it.near.and_then(|(at, need)| Some((at, it.bitmap.upgrade()?, need)))).collect();
    near.sort_by(|(one, ..), (other, ..)| one.total_cmp(other));
    near.into_iter().map(|(_, bitmap, need)| (bitmap, need)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::tests::picture;
    use crate::{DisplayList, Tiling};
    use spook_css::Color;

    #[test]
    fn pictures_near_the_visible_part_are_found() {
        let bitmaps = [0; 5].map(|_| Arc::new(picture(8)));
        let mut list = DisplayList::default();
        list.items = bitmaps
            .iter()
            .zip(0..)
            .map(|(bitmap, at)| {
                let rect = [0.0, at as f32 * 100.0, 4.0, 4.0];
                DisplayItem::Image { bitmap: bitmap.clone(), rect, tiling: Tiling::once(rect) }
            })
            .collect();
        list.finish();
        let list = Arc::new(list);
        let near = |scroll: f32| -> Vec<bool> {
            let scene = Scene::new(list.clone(), Color::WHITE, [0.0, scroll]);
            pictures(&scene, [100, 100], 2.0).iter().map(|shown| shown.near.is_some()).collect()
        };
        // Two times 50 CSS pixels around what is visible.
        assert_eq!(near(0.0), [true, true, false, false, false]);
        assert_eq!(near(300.0), [false, false, true, true, true]);
    }
}
