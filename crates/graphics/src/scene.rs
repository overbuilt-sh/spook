//! All that a window shows of a page at one moment.

use crate::later::Shot;
use crate::{DisplayItem, DisplayList, Look, Shift, Surface, Track};
use spook_css::Color;
use spook_media::{Picture, Screen};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use tiny_skia::{Pixmap, Transform};

/// What a view transition keeps of the old state: the viewport, or an element
/// by itself. Only the pixels survive capture.
#[derive(Clone)]
pub struct Snapshot {
    bitmap: Arc<crate::Bitmap>,
    rect: [f32; 4],
}

impl Snapshot {
    pub fn capture(
        scene: &Scene,
        rasterizer: &mut crate::Rasterizer,
        [width, height]: [f32; 2],
        scale: f32,
    ) -> Option<Self> {
        let [w, h] = [width, height].map(|side| (side * scale).round() as u32);
        // At most 64 MiB for the old viewport, even at high display scales.
        if !scale.is_finite() || scale <= 0.0 || u64::from(w) * u64::from(h) > 16 * 1024 * 1024 {
            return None;
        }
        let mut pixels = Pixmap::new(w, h)?;
        if !rasterizer.draw(scene, pixels.data_mut(), w, h, scale) {
            return None;
        }
        let bitmap = Arc::new(crate::Bitmap::of(pixels));
        Some(Self { bitmap, rect: [0.0, 0.0, w as f32 / scale, h as f32 / scale] })
    }

    /// Draws items over nothing, as far as they are in `area`, which has its left,
    /// top, right and bottom side in their units. `phase` is where the origin is
    /// between two pixels of the screen. `None` if there is nothing to see, or if
    /// it takes more than `most` pixels.
    pub fn piece(
        items: &[DisplayItem],
        rasterizer: &mut crate::Rasterizer,
        [left, top, right, bottom]: [f32; 4],
        (scale, phase): (f32, [f32; 2]),
        most: usize,
    ) -> Option<Self> {
        let [left, right] = [left, right].map(|x| x * scale + phase[0]);
        let [top, bottom] = [top, bottom].map(|y| y * scale + phase[1]);
        let (left, top) = (left.floor(), top.floor());
        let size = [right.ceil() - left, bottom.ceil() - top];
        if !size.iter().all(|side| side.is_finite() && *side >= 1.0) {
            return None;
        }
        let transform = Transform::from_row(scale, 0.0, 0.0, scale, phase[0] - left, phase[1] - top);
        let (pixels, [x, y]) =
            rasterizer.small_piece(items, &with_bounds(items), transform, size, most as f32)?;
        let (pixels, [across, down]) = trimmed(pixels)?;
        let corner = [x + left + across as f32 - phase[0], y + top + down as f32 - phase[1]];
        let size = [pixels.width() as f32, pixels.height() as f32];
        let [x, y, width, height] = [corner[0], corner[1], size[0], size[1]].map(|length| length / scale);
        Some(Self { bitmap: Arc::new(crate::Bitmap::of(pixels)), rect: [x, y, width, height] })
    }

    /// Draws it where it was in the units that it was captured in.
    pub fn item(&self) -> DisplayItem {
        let rect = self.rect;
        DisplayItem::Image { bitmap: self.bitmap.clone(), rect, tiling: crate::Tiling::once(rect) }
    }

    /// The same pixels somewhere else.
    pub fn moved(&self, [x, y]: [f32; 2]) -> Self {
        let [left, top, width, height] = self.rect;
        Self { bitmap: self.bitmap.clone(), rect: [left + x, top + y, width, height] }
    }

    /// How many pixels it keeps.
    pub fn pixels(&self) -> usize {
        self.bitmap.width() as usize * self.bitmap.height() as usize
    }

    /// Both viewports are opaque. Leaving the live one opaque underneath
    /// gives the same sum as blending two complementary fades with plus-lighter.
    pub fn draw(&self, over: &mut DisplayList, opacity: f32) {
        if opacity <= 0.0 {
            return;
        }
        over.items.extend([DisplayItem::PushOpacity(opacity), self.item(), DisplayItem::Pop]);
    }
}

/// The same items with rectangles around paths, as nothing else says where those
/// go. What draws an icon would otherwise count as large as the window.
fn with_bounds(items: &[DisplayItem]) -> Cow<'_, [DisplayItem]> {
    if !items.iter().any(|item| matches!(item, DisplayItem::Path { .. })) {
        return Cow::Borrowed(items);
    }
    let bounds = |item: &DisplayItem| {
        let DisplayItem::Path { path, transform: [a, b, c, d, e, f], stroke, .. } = item else {
            return Some(item.clone());
        };
        let mut sides = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for [x, y] in path.iter().flat_map(|command| command.points()) {
            let (x, y) = (a * x + c * y + e, b * x + d * y + f);
            sides = [sides[0].min(x), sides[1].min(y), sides[2].max(x), sides[3].max(y)];
        }
        let around = stroke.as_ref().map_or(0.0, |stroke| {
            let tip = stroke.shape.miter_limit.max(1.5) * stroke.shape.width / 2.0;
            tip * a.hypot(*b).max(c.hypot(*d))
        });
        let [left, top] = [sides[0] - around, sides[1] - around];
        let rect = [left, top, sides[2] + around - left, sides[3] + around - top];
        let color = Color { r: 0, g: 0, b: 0, a: 255 };
        let is_finite = rect.iter().all(|side| side.is_finite());
        is_finite.then_some(DisplayItem::Rect { rect, radii: Default::default(), color })
    };
    items.iter().filter_map(bounds).collect()
}

/// Leaves out empty rows and columns around a picture, and says how many of them
/// were on the left and at the top. `None` if it is empty.
fn trimmed(picture: Pixmap) -> Option<(Pixmap, [u32; 2])> {
    let (width, height) = (picture.width(), picture.height());
    let row = |y: u32| {
        let start = (y * width) as usize;
        &picture.pixels()[start..start + width as usize]
    };
    let is_solid = |pixel: &tiny_skia::PremultipliedColorU8| pixel.alpha() > 0;
    let mut sides = [width, height, 0, 0];
    for y in 0..height {
        let row = row(y);
        let Some(first) = row.iter().position(is_solid) else { continue };
        let last = row.iter().rposition(is_solid).unwrap_or(first);
        let [left, top, right, _] = sides;
        sides = [left.min(first as u32), top.min(y), right.max(last as u32 + 1), y + 1];
    }
    let [left, top, right, bottom] = sides;
    if right <= left || bottom <= top {
        return None;
    }
    if [left, top, right, bottom] == [0, 0, width, height] {
        return Some((picture, [0; 2]));
    }
    let area = tiny_skia::IntRect::from_ltrb(left as i32, top as i32, right as i32, bottom as i32)?;
    let part = picture.clone_rect(area)?;
    Some((part, [left, top]))
}

/// A page as it was at one moment. It can be drawn on another thread, as
/// nothing that the page does later changes it.
#[derive(Clone)]
pub struct Scene {
    pub list: Arc<DisplayList>,
    /// What does not scroll and is above everything else.
    pub over: DisplayList,
    pub moment: Moment,
    /// How groups in it go on by themselves.
    pub tracks: Vec<Track>,
    pub background: Color,
    /// The CSS pixel shown at the top left.
    pub scroll: [f32; 2],
}

impl Scene {
    /// Whether it keeps so many pixels of its own that nobody should keep it for
    /// long. Pages have to copy these before they change them, for as long as
    /// the scene is there.
    pub fn is_heavy(&self) -> bool {
        const MOST: usize = 4 << 20;
        self.moment.surfaces.values().map(Shot::bytes).sum::<usize>() > MOST
    }

    pub fn new(list: Arc<DisplayList>, background: Color, scroll: [f32; 2]) -> Self {
        let (moment, over) = (Moment::of(&list), DisplayList::default());
        Self { moment, list, over, tracks: Vec::new(), background, scroll }
    }

    /// Goes to a later time. Returns when something looks different after that,
    /// if ever.
    pub fn play(&mut self, now: Instant) -> Option<Instant> {
        for track in &self.tracks {
            self.moment.looks.insert(track.id, track.at(now));
        }
        self.tracks.iter().filter_map(|track| track.next(now)).min()
    }
}

/// What lists only refer to: how far things have moved, how groups look, and
/// what is on surfaces.
#[derive(Clone, Default)]
pub struct Moment {
    shifts: HashMap<usize, [f32; 2]>,
    looks: HashMap<u64, Look>,
    surfaces: HashMap<usize, Shot>,
    films: Vec<(Screen, Option<Arc<Picture>>)>,
}

fn address<T>(thing: &T) -> usize {
    std::ptr::from_ref(thing).addr()
}

impl Moment {
    fn of(list: &DisplayList) -> Self {
        let mut moment = Self::default();
        let now = Instant::now();
        for item in list.references() {
            match item {
                DisplayItem::PushShift(shift) | DisplayItem::PushUnshift(shift) => {
                    moment.shifts.insert(address(&**shift), shift.get());
                }
                DisplayItem::PushLive(_, live) => {
                    moment.looks.entry(live.id).or_insert_with(|| live.get());
                }
                DisplayItem::Surface { surface, .. } => {
                    moment.surfaces.insert(address(&**surface), shot(surface));
                }
                DisplayItem::Film { screen, .. }
                    if !moment.films.iter().any(|(known, _)| known == screen) =>
                {
                    moment.films.push((screen.clone(), screen.picture(now)));
                }
                _ => {}
            }
        }
        moment
    }

    /// Has something elsewhere than it was.
    pub fn set_shift(&mut self, shift: &Shift, to: [f32; 2]) {
        self.shifts.insert(address(shift), to);
    }

    /// How far something moved then, or by now if the list has it deeper inside.
    pub(crate) fn shift(&self, shift: &Shift) -> [f32; 2] {
        self.shifts.get(&address(shift)).copied().unwrap_or_else(|| shift.get())
    }

    /// Shows the pictures of films that are due by now. Returns whether there are
    /// others than before.
    pub fn play(&mut self, now: Instant) -> bool {
        let mut has_changed = false;
        for (screen, shown) in &mut self.films {
            let picture = screen.picture(now);
            has_changed |= picture.as_ref().map(Arc::as_ptr) != shown.as_ref().map(Arc::as_ptr);
            *shown = picture;
        }
        has_changed
    }

    /// Shows the same pictures of films and canvases as another moment, for those
    /// that are in both. They go on by themselves, so two scenes that are made one
    /// after the other can have others, although their lists are the same.
    pub fn see_as(&mut self, other: &Self) {
        for (screen, shown) in &mut self.films {
            if let Some((_, picture)) = other.films.iter().find(|(known, _)| known == screen) {
                shown.clone_from(picture);
            }
        }
        for (surface, shown) in &mut self.surfaces {
            if let Some(shot) = other.surfaces.get(surface) {
                shown.clone_from(shot);
            }
        }
    }

    pub fn has_films(&self) -> bool {
        !self.films.is_empty()
    }

    /// When a film has another picture, if one plays.
    pub fn next_picture(&self, now: Instant) -> Option<Instant> {
        self.films.iter().filter_map(|(screen, _)| screen.next(now)).min()
    }

    pub(crate) fn picture(&self, screen: &Screen) -> Option<Arc<Picture>> {
        match self.films.iter().find(|(known, _)| known == screen) {
            Some((_, picture)) => picture.clone(),
            None => screen.picture(Instant::now()),
        }
    }

    /// What an item did then.
    pub(crate) fn item<'a>(&self, item: &'a DisplayItem) -> Cow<'a, DisplayItem> {
        match item {
            DisplayItem::PushLive(part, live) => match self.looks.get(&live.id) {
                Some(look) => Cow::Owned(look.push(*part)),
                None => item.now(),
            },
            _ => Cow::Borrowed(item),
        }
    }

    /// What a surface showed then, which may not be drawn yet.
    pub(crate) fn surface(&self, surface: &Mutex<Surface>) -> Shot {
        self.surfaces.get(&address(surface)).cloned().unwrap_or_else(|| shot(surface))
    }
}

fn shot(surface: &Mutex<Surface>) -> Shot {
    surface.lock().unwrap_or_else(PoisonError::into_inner).shot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rasterizer;
    use crate::surface::Picture;

    #[test]
    fn view_transition_cross_fade() {
        let mut list = DisplayList::default();
        list.items.push(DisplayItem::Rect {
            rect: [2.0, 0.0, 1.0, 1.0],
            radii: Default::default(),
            color: Color { r: 255, g: 0, b: 0, a: 255 },
        });
        list.finish();
        let old = Scene::new(Arc::new(list), Color::WHITE, [2.0, 0.0]);
        let mut rasterizer = Rasterizer::default();
        assert!(Snapshot::capture(&old, &mut rasterizer, [8192.0; 2], 2.0).is_none());
        let picture = Snapshot::capture(&old, &mut rasterizer, [2.0, 1.0], 2.0).unwrap();
        let weak = Arc::downgrade(&picture.bitmap);
        assert_eq!(picture.bitmap.width(), 4.0);
        let blue = Color { r: 0, g: 0, b: 255, a: 255 };
        for opacity in [1.0, 0.5, 0.0] {
            let mut live = Scene::new(Arc::default(), blue, [0.0; 2]);
            picture.draw(&mut live.over, opacity);
            live.over.finish();
            let mut pixels = [0; 32];
            assert!(rasterizer.draw(&live, &mut pixels, 4, 2, 2.0));
            let red = (opacity * 255.0).round() as u8;
            assert!(pixels[0].abs_diff(red) <= 1);
            assert_eq!(pixels[1], 0);
            assert!(pixels[2].abs_diff(255 - red) <= 1);
            assert_eq!(pixels[3], 255);
            assert_eq!(pixels[10], 255);
        }
        drop(picture);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn films_that_go_on_are_no_difference_at_the_same_moment() {
        use spook_media::{Append, News, Player, Ready};
        use std::time::Duration;

        let limit = Duration::from_secs(20);
        let (tell, news) = std::sync::mpsc::channel();
        let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
        let film = include_bytes!("../../media/tests/flash-vp9-opus.webm");
        player.append(0, film.to_vec(), Append::default());
        player.finish();
        while news.recv_timeout(limit).unwrap() != News::Ready(Ready::Enough) {}
        let list = |left: f32| {
            let mut list = DisplayList::default();
            list.items.push(DisplayItem::Film { screen: player.screen(), rect: [left, 0.0, 64.0, 48.0] });
            list.finish();
            Arc::new(list)
        };
        let scene = |left| Scene::new(list(left), Color::WHITE, [0.0; 2]);
        let is_same = |old: &Scene, new: &Scene| Rasterizer::default().is_same(old, new, [100, 100], 1.0);
        let old = scene(0.0);
        player.play();
        let start = Instant::now();
        let mut new = scene(0.0);
        while is_same(&old, &new) {
            assert!(start.elapsed() < limit, "it stands still");
            std::thread::sleep(Duration::from_millis(5));
            new = scene(0.0);
        }
        new.moment.see_as(&old.moment);
        assert!(is_same(&old, &new));
        // Anything else still is one.
        let mut moved = scene(9.0);
        moved.moment.see_as(&old.moment);
        assert!(!is_same(&old, &moved));
    }

    #[test]
    fn pieces_keep_only_what_shows() {
        let color = Color { r: 0, g: 0, b: 255, a: 255 };
        let rect = [-3.0, 2.0, 5.0, 4.0];
        let items = [DisplayItem::Rect { rect, radii: Default::default(), color }];
        let mut rasterizer = Rasterizer::default();
        let mut piece = |area, scale, most| {
            Snapshot::piece(&items, &mut rasterizer, area, (scale, [0.0; 2]), most)
                .map(|piece| (piece.rect, piece.pixels()))
        };
        let around = [-50.0, -50.0, 50.0, 50.0];
        assert_eq!(piece(around, 1.0, 1000), Some((rect, 20)));
        assert_eq!(piece(around, 2.0, 1000), Some((rect, 80)));
        assert_eq!(piece([0.0, 0.0, 50.0, 50.0], 1.0, 1000), Some(([0.0, 2.0, 2.0, 4.0], 8)));
        assert_eq!(piece(around, 2.0, 40), None);
        assert_eq!(piece([10.0, 10.0, 50.0, 50.0], 1.0, 1000), None);
    }

    #[test]
    fn scenes_stay_as_they_were() {
        let red = Color { r: 255, g: 0, b: 0, a: 255 };
        let shift = Arc::<Shift>::default();
        let blue = Picture::from_bytes([1, 1], &[0, 0, 255, 255]).unwrap();
        let surface = Arc::new(Mutex::new(Surface::showing(blue)));
        let mut list = DisplayList::default();
        list.items = vec![
            DisplayItem::Surface { surface: surface.clone(), rect: [4.0, 0.0, 4.0, 4.0], is_sharp: false },
            DisplayItem::PushShift(shift.clone()),
            DisplayItem::Rect { rect: [0.0, 0.0, 2.0, 2.0], radii: Default::default(), color: red },
            DisplayItem::Pop,
        ];
        list.finish();
        let draw = |scene: &Scene| {
            let mut pixels = vec![0; 8 * 4 * 4];
            assert!(Rasterizer::default().draw(scene, &mut pixels, 8, 4, 1.0));
            pixels
        };
        let list = Arc::new(list);
        let scene = Scene::new(list.clone(), Color::WHITE, [0.0; 2]);
        let before = draw(&scene);
        assert_eq!((&before[..4], &before[16..20]), (&[255, 0, 0, 255][..], &[0, 0, 255, 255][..]));
        shift.set([0.0, 2.0]);
        surface.lock().unwrap().clear();
        assert!(draw(&scene) == before);
        let after = draw(&Scene::new(list, Color::WHITE, [0.0; 2]));
        assert_eq!((&after[..4], &after[16..20]), (&[255; 4][..], &[255; 4][..]));
    }
}
