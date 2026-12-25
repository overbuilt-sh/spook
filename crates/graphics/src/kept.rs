//! Pictures of what takes long to draw and often looks the same in the next
//! frame, such as shadows, gradients and what is blurred.
//!
//! They are only made for what was there in earlier frames as well, and then
//! as a whole, so that they stay right when the page scrolls.

use crate::DisplayItem;
use crate::canvas::{Bounds, Canvas};
use crate::contents::within;
use crate::filter::{self, Edge};
use crate::scene::Moment;
use spook_css::filter::Filter;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, Transform};

/// How many bytes all of them can have.
const BUDGET: usize = 96 << 20;
/// The most pixels of a single one.
const MAX_AREA: f32 = 8e6;
/// In how many frames something was there before it gets a picture. What changes
/// all the time is often drawn twice, as there are two buffers.
const OFTEN: u32 = 2;
/// What has no picture yet is forgotten after this many frames without it.
const SOON: u64 = 8;
/// But what takes the longest stays for this long, and up to so many of them. It
/// may be behind something that only changes now and then.
const A_WHILE: Duration = Duration::from_secs(5);
const MAX_WAITING: usize = 64;
/// How long they stay without being drawn.
const PATIENCE: Duration = Duration::from_secs(30);
/// How many backdrops there can be, and how many bytes these can have. That is
/// enough for one behind a dialog that covers a large window.
const MAX_BACKDROPS: usize = 8;
const BACKDROP_BUDGET: usize = 48 << 20;

/// Shared by all threads that draw the same scenes.
#[derive(Default)]
pub struct Kept(Mutex<State>);

#[derive(Default)]
struct State {
    frame: u64,
    all: HashMap<u64, Entry>,
    /// The one that was used last is at the end.
    backdrops: Vec<Backdrop>,
}

/// What was behind something, and what filters made of it. As the first is
/// compared, it does not matter how it came to look like that.
#[derive(Clone)]
struct Backdrop {
    used: Instant,
    filters: Arc<[Filter<f32>]>,
    /// Without where it is, which makes no difference.
    transform: [f32; 4],
    behind: Arc<Pixmap>,
    result: Arc<Pixmap>,
}

impl Backdrop {
    fn size(&self) -> usize {
        self.behind.data().len() + self.result.data().len()
    }
}

struct Entry {
    /// The last frame that it was there in, and in how many before that.
    last: u64,
    count: u32,
    used: Instant,
    is_slow: bool,
    /// How many bytes the picture has, once somebody makes it.
    size: usize,
    picture: Arc<OnceLock<Option<Pixmap>>>,
    /// Some things are only told apart by where they are in memory, so that must
    /// not be used for others.
    _items: Vec<DisplayItem>,
}

/// Where a picture goes, and what it is.
pub struct Place {
    pub bounds: Bounds,
    pub picture: Arc<OnceLock<Option<Pixmap>>>,
}

impl Kept {
    /// Notes that a new frame begins, and makes room.
    pub fn begin(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.frame += 1;
        let frame = state.frame;
        // Most of what changes all the time never comes back.
        let is_slow = |entry: &Entry| entry.size == 0 && entry.is_slow;
        let may_wait = state.all.values().filter(|entry| is_slow(entry)).count() <= MAX_WAITING;
        let is_hopeful = |entry: &Entry| {
            let waits = may_wait && is_slow(entry) && entry.used.elapsed() < A_WHILE;
            entry.size > 0 || entry.last + SOON >= frame || waits
        };
        state.all.retain(|_, entry| is_hopeful(entry) && entry.used.elapsed() < PATIENCE);
        let mut size: usize = state.all.values().map(|entry| entry.size).sum();
        while size > BUDGET {
            let oldest = state.all.iter().filter(|(_, entry)| entry.size > 0);
            let Some((key, _)) = oldest.min_by_key(|(_, entry)| entry.used) else { return };
            let key = *key;
            size -= state.all.remove(&key).map_or(0, |entry| entry.size);
        }
    }

    /// What filters make of what is behind something. That is often the same
    /// while something in front of it changes, such as the text of a field.
    pub fn backdrop(&self, behind: Pixmap, filters: &[Filter<f32>], transform: Transform) -> Arc<Pixmap> {
        let key = [transform.sx, transform.kx, transform.ky, transform.sy];
        let is_like = |one: &Backdrop| {
            (one.behind.width(), one.behind.height()) == (behind.width(), behind.height())
                && one.transform == key
                && *one.filters == *filters
        };
        let lock = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Others do not have to wait until all pixels are compared.
        let likely: Vec<Backdrop> =
            lock().backdrops.iter().rev().filter(|one| is_like(one)).cloned().collect();
        let found = likely.into_iter().find(|one| one.behind.data() == behind.data());
        let new = match found {
            Some(one) => Backdrop { used: Instant::now(), ..one },
            None => Backdrop {
                used: Instant::now(),
                filters: filters.into(),
                transform: key,
                behind: Arc::new(behind.clone()),
                result: Arc::new(filter::apply(behind, filters, transform, Edge::Mirror)),
            },
        };
        let result = new.result.clone();
        if new.size() > BACKDROP_BUDGET {
            return result;
        }
        let mut state = lock();
        state.backdrops.retain(|one| !Arc::ptr_eq(&one.behind, &new.behind));
        state.backdrops.push(new);
        while state.backdrops.len() > MAX_BACKDROPS
            || state.backdrops.iter().map(Backdrop::size).sum::<usize>() > BACKDROP_BUDGET
        {
            state.backdrops.remove(0);
        }
        result
    }

    /// When the first backdrop was not used for long enough to let go of it.
    pub fn backdrops_end(&self) -> Option<Instant> {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.backdrops.iter().map(|one| one.used + A_WHILE).min()
    }

    /// Lets go of the backdrops whose time has come by then, or of all.
    pub fn end_backdrops(&self, by: Option<Instant>) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.backdrops.retain(|one| by.is_some_and(|by| by < one.used + A_WHILE));
    }

    /// How many bytes the backdrops have.
    pub fn backdrop_bytes(&self) -> usize {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.backdrops.iter().map(Backdrop::size).sum()
    }

    /// How many backdrops there are.
    #[cfg(test)]
    pub fn backdrops(&self) -> usize {
        self.0.lock().unwrap().backdrops.len()
    }

    /// How many pictures there are.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.0.lock().unwrap().all.values().filter(|entry| entry.picture.get().is_some()).count()
    }

    /// The picture of some items, or of a part of them, if they were there often
    /// enough. Whoever gets it first has to draw it.
    pub fn find(
        &self,
        canvas: &Canvas,
        moment: &Moment,
        items: &[DisplayItem],
        part: Option<Bounds>,
    ) -> Option<Place> {
        // What can move by itself often rests, and looks the same while it does.
        let now: Vec<DisplayItem>;
        let items = if items.iter().any(|item| matches!(item, DisplayItem::PushLive(..))) {
            now = items.iter().map(|item| moment.item(item).into_owned()).collect();
            &now
        } else {
            items
        };
        if !items.iter().all(is_steady) {
            return None;
        }
        let bounds = match part {
            Some(part) => Some(part).filter(|part| canvas.shows(*part))?,
            None => canvas.extent(items)?,
        };
        let [width, height] = [bounds[2] - bounds[0], bounds[3] - bounds[1]];
        if width * height > MAX_AREA {
            return None;
        }
        let t = canvas.transform;
        let mut hasher = DefaultHasher::new();
        // Pictures move by whole pixels only. Shadows are drawn at those anyway.
        let snapped = part.and_then(|part| snapped(canvas, items, part));
        let within_pixel =
            if snapped.is_some() { [0.0; 2] } else { [t.tx - t.tx.floor(), t.ty - t.ty.floor()] };
        within(snapped.as_ref().map_or(items, std::slice::from_ref), &mut hasher);
        [t.sx, t.kx, t.ky, t.sy, within_pixel[0], within_pixel[1]].map(f32::to_bits).hash(&mut hasher);
        if let Some([left, top, right, bottom]) = part {
            // What was snapped is relative to the part.
            let (x, y) = if snapped.is_some() { (left, top) } else { (t.tx.floor(), t.ty.floor()) };
            [left - x, top - y, right - x, bottom - y].map(f32::to_bits).hash(&mut hasher);
        }
        let key = hasher.finish();
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let frame = state.frame;
        let entry = state.all.entry(key).or_insert_with(|| Entry {
            last: frame,
            count: 0,
            used: Instant::now(),
            is_slow: matches!(items.first(), Some(DisplayItem::PushFilters(_) | DisplayItem::PushMask(_))),
            size: 0,
            picture: Arc::default(),
            _items: items.to_vec(),
        });
        entry.used = Instant::now();
        if entry.last != frame {
            (entry.last, entry.count) = (frame, entry.count + 1);
        }
        if entry.count < OFTEN {
            return None;
        }
        entry.size = (width * height) as usize * 4;
        Some(Place { bounds, picture: entry.picture.clone() })
    }
}

/// A shadow with the pixels that it is for, seen from the corner of a part.
fn snapped(canvas: &Canvas, items: &[DisplayItem], [x, y, ..]: Bounds) -> Option<DisplayItem> {
    let [DisplayItem::Shadow { shape, edge, color, blur, inset }] = items else { return None };
    let from_part = |rect: [f32; 4]| {
        let [left, top, right, bottom] = canvas.snap(rect);
        [left - x, top - y, right - x, bottom - y]
    };
    canvas.is_upright().then(|| DisplayItem::Shadow {
        shape: (from_part(shape.0), shape.1),
        edge: (from_part(edge.0), edge.1),
        color: *color,
        blur: *blur,
        inset: *inset,
    })
}

/// Whether something only depends on itself, and not on what is around it or on
/// the time. It must also be known where it draws.
fn is_steady(item: &DisplayItem) -> bool {
    match item {
        DisplayItem::Surface { .. }
        | DisplayItem::Film { .. }
        | DisplayItem::Backdrop { .. }
        | DisplayItem::Embedded(..)
        | DisplayItem::Path { .. }
        | DisplayItem::PushFixed
        | DisplayItem::PushShift(_)
        | DisplayItem::PushUnshift(_)
        | DisplayItem::PushLive(..)
        | DisplayItem::PushEffects(_) => false,
        DisplayItem::Drawing { items, .. } => items.iter().all(is_steady),
        DisplayItem::PushMask(layers) => layers.iter().all(|layer| layer.items.iter().all(is_steady)),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, shade: u8) -> Pixmap {
        let mut picture = Pixmap::new(width, 40).unwrap();
        for (at, pixel) in picture.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(&[if at % 7 < 3 { shade } else { 0 }, shade / 2, 0, 255]);
        }
        picture
    }

    #[test]
    fn backdrops_are_only_made_again_if_they_change() {
        let kept = Kept::default();
        let blur = [Filter::Blur(4.0)];
        let (here, there) =
            (Transform::from_scale(2.0, 2.0), Transform::from_row(2.0, 0.0, 0.0, 2.0, 9.0, 5.0));
        let fresh = |shade| filter::apply(picture(60, shade), &blur, here, Edge::Mirror);
        let first = kept.backdrop(picture(60, 200), &blur, here);
        assert_eq!(first.data(), fresh(200).data());
        assert!(Arc::ptr_eq(&first, &kept.backdrop(picture(60, 200), &blur, there)));
        // Other pixels, filters and sizes are something else.
        assert_eq!(kept.backdrop(picture(60, 90), &blur, here).data(), fresh(90).data());
        assert!(!Arc::ptr_eq(&first, &kept.backdrop(picture(60, 200), &[Filter::Blur(5.0)], here)));
        assert!(!Arc::ptr_eq(&first, &kept.backdrop(picture(60, 200), &blur, Transform::identity())));
        assert!(Arc::ptr_eq(&first, &kept.backdrop(picture(60, 200), &blur, here)));
        assert_eq!(kept.backdrops(), 4);
    }

    #[test]
    fn backdrops_end_after_a_while() {
        let kept = Kept::default();
        assert_eq!(kept.backdrops_end(), None);
        let blur = [Filter::Blur(1.0)];
        kept.backdrop(picture(20, 10), &blur, Transform::identity());
        kept.backdrop(picture(20, 20), &blur, Transform::identity());
        let first = kept.backdrops_end().unwrap();
        kept.end_backdrops(Some(first - Duration::from_millis(1)));
        assert_eq!(kept.backdrops(), 2);
        // The other one has its own time.
        kept.backdrop(picture(20, 10), &blur, Transform::identity());
        assert!(kept.backdrops_end().unwrap() >= first);
        kept.end_backdrops(Some(first + A_WHILE));
        assert_eq!((kept.backdrops_end(), kept.backdrop_bytes()), (None, 0));
        kept.backdrop(picture(20, 10), &blur, Transform::identity());
        kept.end_backdrops(None);
        assert_eq!(kept.backdrops(), 0);
    }

    #[test]
    fn backdrops_have_a_limit() {
        let kept = Kept::default();
        let blur = [Filter::Blur(1.0)];
        for shade in 0..20 {
            kept.backdrop(picture(20, 10 * shade), &blur, Transform::identity());
        }
        assert_eq!(kept.backdrops(), MAX_BACKDROPS);
        // One that is too large by itself is not kept at all.
        kept.backdrop(Pixmap::new(3000, 2200).unwrap(), &blur, Transform::identity());
        assert_eq!(kept.backdrops(), MAX_BACKDROPS);
        // Large ones take the place of several others.
        kept.backdrop(Pixmap::new(3000, 2097).unwrap(), &blur, Transform::identity());
        assert_eq!(kept.backdrops(), 1);
    }
}
