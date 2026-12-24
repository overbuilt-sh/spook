//! All that a window shows of a page at one moment.

use crate::{DisplayItem, DisplayList, Look, Shift, Surface, Track};
use spook_css::Color;
use spook_media::{Picture, Screen};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use tiny_skia::Pixmap;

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
        self.moment.surfaces.values().flatten().map(|pixels| pixels.data().len()).sum::<usize>() > MOST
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
    surfaces: HashMap<usize, Option<Arc<Pixmap>>>,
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
                    moment.surfaces.insert(address(&**surface), pixels(surface));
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

    pub(crate) fn pixels(&self, surface: &Mutex<Surface>) -> Option<Arc<Pixmap>> {
        self.surfaces.get(&address(surface)).cloned().unwrap_or_else(|| pixels(surface))
    }
}

fn pixels(surface: &Mutex<Surface>) -> Option<Arc<Pixmap>> {
    surface.lock().unwrap_or_else(PoisonError::into_inner).pixels()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rasterizer;
    use crate::surface::Picture;

    #[test]
    fn scenes_stay_as_they_were() {
        let red = Color { r: 255, g: 0, b: 0, a: 255 };
        let shift = Arc::<Shift>::default();
        let blue = Picture::from_bytes([1, 1], &[0, 0, 255, 255]).unwrap();
        let surface = Arc::new(Mutex::new(Surface::showing(blue)));
        let mut list = DisplayList::default();
        list.items = vec![
            DisplayItem::Surface { surface: surface.clone(), rect: [4.0, 0.0, 4.0, 4.0] },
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
