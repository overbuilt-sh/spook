//! Surfaces that remember what is drawn on them, until somebody wants to see it.
//!
//! That is mostly the thread that draws frames, so scripts do not wait for the
//! pixels. What they draw over before that is never drawn.

use crate::surface::{
    Blend, Clip, Ink, Line, Matrix, Path, Pen, Picture, Shadow, Sheet, image_shape, outline,
};
use spook_css::Color;
use spook_css::color_space::Space;
use spook_text::OutlineCommand;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use tiny_skia::Pixmap;

/// About how many instructions may wait. Without an end, pages that draw faster
/// than we do would fall further and further behind.
const MOST_WORK: u64 = 1 << 30;
/// What each part of it counts at least, as it takes memory too.
const STEP_WORK: u64 = 1 << 12;
const LAYER_WORK: u64 = 1 << 23;
/// The same for each byte of pictures and clips, which 64 MB of may wait.
const BYTE_WORK: u64 = 16;

/// A picture that is drawn on step by step, as by a `<canvas>`.
pub struct Surface {
    size: [u32; 2],
    /// Whether it can be drawn on.
    is_usable: bool,
    is_opaque: bool,
    space: Space,
    /// What was there before the steps. Without it, nothing was.
    base: Option<Shot>,
    steps: Vec<Step>,
    /// How much work the steps are, and the layers below them that nobody was
    /// seen to have drawn.
    work: [u64; 2],
    /// The last picture and clip whose memory was counted there.
    counted: [usize; 2],
}

enum Step {
    Space(Space),
    Opaque(bool),
    Erase(Path, Option<Clip>),
    Pixels([usize; 4], Color),
    Fill(Path, bool, Tool),
    Stroke(Box<(Vec<OutlineCommand>, Line, Matrix)>, Tool),
    Write(Picture, [i32; 2], [u32; 4]),
}

/// A [`Pen`] of its own.
struct Tool {
    ink: Ink,
    transform: Matrix,
    alpha: f32,
    blend: Blend,
    shadow: Option<Shadow>,
    clip: Option<Clip>,
    smooth: bool,
}

impl Tool {
    fn new(pen: &Pen) -> Self {
        let Pen { ink, transform, alpha, blend, shadow, clip, smooth } = *pen;
        Self { ink: ink.clone(), transform, alpha, blend, shadow, clip: clip.cloned(), smooth }
    }

    fn pen(&self) -> Pen<'_> {
        Pen {
            ink: &self.ink,
            transform: self.transform,
            alpha: self.alpha,
            blend: self.blend,
            shadow: self.shadow,
            clip: self.clip.as_ref(),
            smooth: self.smooth,
        }
    }
}

impl Step {
    fn run(self, sheet: &mut Sheet) {
        match self {
            Self::Space(space) => sheet.set_space(space),
            Self::Opaque(is_opaque) => sheet.set_opaque(is_opaque),
            Self::Erase(path, clip) => sheet.erase(&path, clip.as_ref()),
            Self::Pixels(place, color) => sheet.fill_pixels(place, color),
            Self::Fill(path, even_odd, tool) => sheet.fill(&path, even_odd, &tool.pen()),
            Self::Stroke(line, tool) => {
                let (commands, line, transform) = *line;
                if let Some(path) = outline(&commands, &line, transform) {
                    sheet.fill(&path, false, &tool.pen());
                }
            }
            Self::Write(picture, at, part) => sheet.write(&picture, at, part),
        }
    }
}

/// What a surface showed at one moment, which whoever wants to see it first has
/// to draw.
#[derive(Clone)]
pub(crate) struct Shot(Arc<Layer>);

struct Layer {
    bytes: usize,
    state: Mutex<State>,
}

/// Steps on top of another layer, and later what came out of them.
struct State {
    base: Option<Shot>,
    steps: Vec<Step>,
    /// The blank one, until it is drawn.
    sheet: Sheet,
    is_drawn: bool,
}

impl State {
    fn draw(&mut self) {
        if std::mem::replace(&mut self.is_drawn, true) {
            return;
        }
        #[cfg(test)]
        tests::DRAWN.set(tests::DRAWN.get() + 1);
        if let Some(Shot(base)) = self.base.take() {
            // Nobody else needs the pixels if this is the last one that has them.
            self.sheet = match Arc::try_unwrap(base) {
                Ok(layer) => {
                    let mut state = layer.state.into_inner().unwrap_or_else(PoisonError::into_inner);
                    state.draw();
                    state.sheet
                }
                Err(base) => Shot(base).drawn().sheet.clone(),
            };
        }
        for step in std::mem::take(&mut self.steps) {
            step.run(&mut self.sheet);
        }
    }
}

impl Shot {
    fn new(base: Option<Self>, steps: Vec<Step>, sheet: Sheet, bytes: usize) -> Self {
        let state = Mutex::new(State { base, steps, sheet, is_drawn: false });
        Self(Arc::new(Layer { bytes, state }))
    }

    fn drawn(&self) -> MutexGuard<'_, State> {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.draw();
        state
    }

    /// Whether it is known that somebody has drawn it.
    fn is_drawn(&self) -> bool {
        match self.0.state.try_lock() {
            Ok(state) => state.is_drawn,
            Err(TryLockError::Poisoned(state)) => state.into_inner().is_drawn,
            Err(TryLockError::WouldBlock) => false,
        }
    }

    /// The pixels to show, as sRGB.
    pub fn pixels(&self) -> Option<Arc<Pixmap>> {
        self.drawn().sheet.pixels()
    }

    /// Whether nothing was drawn between two of the same surface.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// How much memory its pixels take once they are there.
    pub fn bytes(&self) -> usize {
        self.0.bytes
    }
}

impl Surface {
    pub fn new(width: u32, height: u32) -> Self {
        Self { is_usable: Sheet::fits(width, height), ..Self::unusable(width, height) }
    }

    /// A surface that cannot be drawn on.
    pub fn unusable(width: u32, height: u32) -> Self {
        Self {
            size: [width, height],
            is_usable: false,
            is_opaque: false,
            space: Space::Srgb,
            base: None,
            steps: Vec::new(),
            work: [0; 2],
            counted: [0; 2],
        }
    }

    /// A surface with a picture on it.
    pub fn showing(picture: Picture) -> Self {
        let ([width, height], space) = (picture.size(), picture.space());
        let bytes = picture.bytes().len();
        let base = Shot::new(None, Vec::new(), Sheet::showing(picture), bytes);
        Self { is_usable: true, space, base: Some(base), ..Self::unusable(width, height) }
    }

    /// Chooses the space of a surface that nothing was drawn on yet.
    pub fn set_space(&mut self, space: Space) {
        self.space = space;
        self.add(Step::Space(space), 0);
    }

    pub fn space(&self) -> Space {
        self.space
    }

    /// Chooses whether everything shows on black, so nothing is ever transparent.
    pub fn set_opaque(&mut self, is_opaque: bool) {
        self.is_opaque = is_opaque;
        let work = self.area();
        self.add(Step::Opaque(is_opaque), work);
    }

    pub fn width(&self) -> u32 {
        self.size[0]
    }

    pub fn height(&self) -> u32 {
        self.size[1]
    }

    /// Its size, if it can be drawn on.
    pub fn usable_size(&self) -> Option<[u32; 2]> {
        self.is_usable.then_some(self.size)
    }

    fn area(&self) -> u64 {
        u64::from(self.size[0]) * u64::from(self.size[1])
    }

    /// How much memory it takes, or will once it is drawn.
    pub fn bytes(&self) -> usize {
        if self.is_usable { self.area() as usize * 4 } else { 0 }
    }

    fn add(&mut self, step: Step, work: u64) {
        if !self.is_usable {
            return;
        }
        self.steps.push(step);
        self.work[1] += STEP_WORK + work;
        if self.work[0] + self.work[1] <= MOST_WORK {
            return;
        }
        if self.base.as_ref().is_none_or(Shot::is_drawn) {
            self.work[0] = 0;
        }
        if self.work[0] + self.work[1] > MOST_WORK {
            drop(self.shot().drawn());
            self.work[0] = 0;
        }
    }

    /// What it shows now.
    pub(crate) fn shot(&mut self) -> Shot {
        if let Some(base) = &self.base
            && self.steps.is_empty()
        {
            return base.clone();
        }
        let [width, height] = self.size;
        let sheet = if self.is_usable { Sheet::new(width, height) } else { Sheet::unusable(width, height) };
        let shot = Shot::new(self.base.take(), std::mem::take(&mut self.steps), sheet, self.bytes());
        self.work = [self.work[0] + self.work[1] + LAYER_WORK, 0];
        self.counted = [0; 2];
        self.base = Some(shot.clone());
        shot
    }

    /// Does something with the pixels, once they are all there.
    fn look<T>(&mut self, look: impl FnOnce(&Sheet) -> T) -> T {
        let found = look(&self.shot().drawn().sheet);
        self.work[0] = 0;
        found
    }

    /// The pixels to show, as sRGB.
    #[cfg(test)]
    pub(crate) fn pixels(&mut self) -> Option<Arc<Pixmap>> {
        self.shot().pixels()
    }

    /// What it shows now, to draw elsewhere.
    pub fn picture(&mut self) -> Option<Picture> {
        self.look(Sheet::picture)
    }

    pub fn clear(&mut self) {
        // Nobody will see what was there, unless there is a shot of it.
        self.base = None;
        self.steps.clear();
        (self.work, self.counted) = ([0; 2], [0; 2]);
        if self.space != Space::Srgb {
            self.set_space(self.space);
        }
        if self.is_opaque {
            self.set_opaque(true);
        }
    }

    /// Makes a path transparent.
    pub fn erase(&mut self, path: Path, clip: Option<&Clip>) {
        let work = self.area_of(&path) + self.memory_of(None, clip);
        self.add(Step::Erase(path, clip.cloned()), work);
    }

    /// Fills whole pixels, from left and top to right and bottom, with a color that hides what was there.
    pub fn fill_pixels(&mut self, [left, top, right, bottom]: [usize; 4], color: Color) {
        let [width, height] = self.size.map(|side| side as usize);
        let (right, bottom) = (right.min(width), bottom.min(height));
        if left < right && top < bottom {
            let work = (right - left) as u64 * (bottom - top) as u64;
            self.add(Step::Pixels([left, top, right, bottom], color), work);
        }
    }

    /// Fills a path that is given in pixels.
    pub fn fill(&mut self, path: Path, even_odd: bool, pen: &Pen) {
        let work = self.work_of(pen, self.area_of(&path), path.len());
        self.add(Step::Fill(path, even_odd, Tool::new(pen)), work);
    }

    /// Draws a line along a path that is given in pixels, as [`outline`] has it.
    pub fn stroke(&mut self, commands: &[OutlineCommand], line: &Line, transform: Matrix, pen: &Pen) {
        // Most are thin. Dashes can be many more than what they are made of.
        let length = if line.dash.is_empty() { 0 } else { self.area() };
        let work = self.work_of(pen, length, 16 * commands.len());
        self.add(Step::Stroke(Box::new((commands.to_vec(), line.clone(), transform)), Tool::new(pen)), work);
    }

    /// Draws a part of a picture into a rectangle. The pen's ink does not
    /// matter, and its transform is for the rectangle.
    pub fn draw(&mut self, picture: &Picture, from: [f32; 4], to: [f32; 4], pen: &Pen) {
        if let Some((path, ink)) = image_shape(picture, from, to, pen.transform) {
            self.fill(path, false, &Pen { ink: &ink, ..*pen });
        }
    }

    /// Colors in the surface's space that are not multiplied with their alpha. What is outside is transparent.
    pub fn read(&mut self, x: i32, y: i32, width: u32, height: u32) -> Vec<u8> {
        self.look(|sheet| sheet.read(x, y, width, height))
    }

    /// Replaces pixels by `[x, y, width, height]` of a picture that is put at a
    /// place.
    pub fn write(&mut self, picture: &Picture, at: [i32; 2], part: [u32; 4]) {
        let [width, height] = picture.size();
        let work = 10 * u64::from(part[2].min(width)) * u64::from(part[3].min(height));
        let work = work + BYTE_WORK * picture.bytes().len() as u64;
        self.add(Step::Write(picture.clone(), at, part), work);
    }

    /// A PNG file, which says what space it has unless that is sRGB.
    pub fn to_png(&mut self) -> Option<Vec<u8>> {
        self.look(Sheet::to_png)
    }

    /// A JPEG file, with a quality from 0 to 1. What is transparent gets darker,
    /// as if it was on black.
    pub fn to_jpeg(&mut self, quality: f64) -> Option<Vec<u8>> {
        self.look(|sheet| sheet.to_jpeg(quality))
    }

    /// How many pixels are around a path.
    fn area_of(&self, path: &Path) -> u64 {
        let bounds = path.bounds();
        let length = |from: f32, to: f32, side: u32| to.min(side as f32) - from.max(0.0);
        let across = length(bounds.left(), bounds.right(), self.size[0]);
        let down = length(bounds.top(), bounds.bottom(), self.size[1]);
        (across.max(0.0) * down.max(0.0)) as u64
    }

    /// About how many instructions it takes to draw so many pixels and points.
    fn work_of(&mut self, pen: &Pen, pixels: u64, points: usize) -> u64 {
        let has_shadow = pen.shadow.is_some_and(|shadow| shadow.shows());
        let pixels = match pen.ink {
            _ if has_shadow || pen.blend != Blend::OVER => 100 * self.area(),
            Ink::Color(_) => pixels,
            _ => 20 * pixels,
        };
        pixels + 100 * points as u64 + self.memory_of(Some(pen.ink), pen.clip)
    }

    /// Counts the memory of what the next step keeps. Most use the same as the
    /// one before.
    fn memory_of(&mut self, ink: Option<&Ink>, clip: Option<&Clip>) -> u64 {
        let picture = match ink {
            Some(Ink::Pattern { picture, .. } | Ink::Picture { picture, .. }) => Some(picture.bytes()),
            _ => None,
        };
        let (held, mut work) = ([picture, clip.map(Clip::bytes)], 0);
        for (bytes, counted) in held.into_iter().zip(&mut self.counted) {
            if let Some(bytes) = bytes
                && *counted != bytes.as_ptr().addr()
            {
                *counted = bytes.as_ptr().addr();
                work += BYTE_WORK * bytes.len() as u64;
            }
        }
        work
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::filled;
    use crate::{LineCap, LineJoin};
    use std::cell::Cell;

    thread_local! {
        /// How many layers this thread has drawn.
        pub static DRAWN: Cell<usize> = const { Cell::new(0) };
    }

    const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    fn corners(from: [f32; 2], to: [f32; 2]) -> Vec<OutlineCommand> {
        let rest = [[to[0], from[1]], to, [from[0], to[1]]].map(OutlineCommand::Line);
        [OutlineCommand::Move(from)].into_iter().chain(rest).chain([OutlineCommand::Close]).collect()
    }

    fn pen(ink: &Ink) -> Pen<'_> {
        Pen {
            ink,
            transform: IDENTITY,
            alpha: 0.75,
            blend: Blend::OVER,
            shadow: None,
            clip: None,
            smooth: true,
        }
    }

    /// Draws the same on both, which depends only on the number.
    fn draw(number: u32, surface: &mut Surface, sheet: &mut Sheet) {
        let random = |salt: u32| number.wrapping_add(salt).wrapping_mul(2_654_435_761) >> 16;
        let place = |salt: u32| [random(salt) % 400, random(salt + 1) % 300].map(|at| at as f32 / 10.0);
        let color = Color { r: random(1) as u8, g: random(2) as u8, b: random(3) as u8, a: random(4) as u8 };
        let commands = corners(place(5), place(7));
        let Some(path) = filled(&commands) else { return };
        let solid = Ink::Color(color);
        let stops = Arc::new(vec![(0.0, color), (1.0, Color::BLACK)]);
        let fade = Ink::Linear { from: place(9), to: place(11), stops };
        let clip = Clip::new([40, 30], filled(&corners([3.0, 4.0], [33.3, 22.2])).as_ref(), false, None);
        let shadow = Some(Shadow { color, offset: [2.0, 3.0], blur: 4.0 });
        match random(13) % 11 {
            0..3 => {
                surface.fill(path.clone(), false, &pen(&solid));
                sheet.fill(&path, false, &pen(&solid));
            }
            3 => {
                let pen = Pen { clip: clip.as_ref(), shadow, ..pen(&fade) };
                surface.fill(path.clone(), true, &pen);
                sheet.fill(&path, true, &pen);
            }
            4 => {
                let pen = Pen { blend: Blend::named("multiply").unwrap(), ..pen(&fade) };
                surface.fill(path.clone(), false, &pen);
                sheet.fill(&path, false, &pen);
            }
            5 | 6 => {
                let dash = if number.is_multiple_of(2) { vec![3.0, 2.0] } else { Vec::new() };
                let (cap, join) = (LineCap::Round, LineJoin::Bevel);
                let line = Line { width: 2.5, cap, join, miter: 10.0, dash, dash_offset: 1.0 };
                let turned = [1.5, 0.5, 0.0, 1.0, 2.0, 0.0];
                surface.stroke(&commands, &line, turned, &pen(&solid));
                if let Some(path) = outline(&commands, &line, turned) {
                    sheet.fill(&path, false, &pen(&solid));
                }
            }
            7 => {
                surface.erase(path.clone(), clip.as_ref());
                sheet.erase(&path, clip.as_ref());
            }
            8 => {
                let at = [random(20) as usize % 50, random(21) as usize % 40];
                surface.fill_pixels([at[0], at[1], at[0] + 9, at[1] + 7], color);
                sheet.fill_pixels([at[0], at[1], at[0] + 9, at[1] + 7], color);
            }
            9 => {
                let picture = Picture::from_rgba(3, 3, &[color.r, color.g, 9, color.a].repeat(9)).unwrap();
                let at = place(30).map(|at| at as i32 - 2);
                surface.write(&picture, at, [0, 1, 3, 9]);
                sheet.write(&picture, at, [0, 1, 3, 9]);
            }
            _ if number.is_multiple_of(5) => {
                surface.clear();
                sheet.clear();
            }
            _ => {
                let picture = sheet.picture().unwrap();
                let (from, to) = ([3.0, 3.0, 9.0, 9.0], [1.0, 2.0, 30.0, 20.0]);
                surface.draw(&picture, from, to, &pen(&solid));
                sheet.draw(&picture, from, to, &pen(&solid));
            }
        }
    }

    #[test]
    fn pictures_are_the_same_whenever_they_are_drawn() {
        for (space, is_opaque) in [(Space::Srgb, false), (Space::Srgb, true), (Space::DisplayP3, false)] {
            // How many steps there are between two looks.
            for between in [1, 7, 1000] {
                let (mut surface, mut sheet) = (Surface::new(40, 30), Sheet::new(40, 30));
                surface.set_space(space);
                sheet.set_space(space);
                surface.set_opaque(is_opaque);
                sheet.set_opaque(is_opaque);
                let mut shots = Vec::new();
                for number in 0..150 {
                    draw(number, &mut surface, &mut sheet);
                    if number.is_multiple_of(11) {
                        shots.push((surface.shot(), sheet.pixels().unwrap().data().to_vec()));
                    }
                    if number.is_multiple_of(between) {
                        assert_eq!(surface.read(0, 0, 40, 30), sheet.read(0, 0, 40, 30), "{number}");
                    }
                }
                assert!(surface.picture().unwrap().bytes() == sheet.picture().unwrap().bytes());
                // Those from the middle do not know what was drawn later.
                let middle = shots.split_off(shots.len() / 2);
                for (shot, pixels) in middle.into_iter().chain(shots) {
                    assert!(shot.pixels().unwrap().data() == pixels);
                }
            }
        }
    }

    #[test]
    fn only_what_is_seen_is_drawn() {
        let (mut surface, ink) = (Surface::new(40, 30), Ink::Color(Color::WHITE));
        let path = filled(&corners([0.0, 0.0], [20.0, 20.0])).unwrap();
        DRAWN.set(0);
        for _ in 0..50 {
            surface.clear();
            (0..10).for_each(|_| surface.fill(path.clone(), false, &pen(&ink)));
            surface.shot();
        }
        let (shot, same) = (surface.shot(), surface.shot());
        assert!(DRAWN.get() == 0 && shot.is_same(&same));
        std::thread::spawn(move || assert!(shot.pixels().is_some() && DRAWN.get() == 1)).join().unwrap();
        // That was done for everybody.
        surface.read(0, 0, 1, 1);
        assert_eq!(DRAWN.get(), 0);
        surface.fill(path, false, &pen(&ink));
        assert!(!surface.shot().is_same(&same));
    }

    #[test]
    fn work_does_not_pile_up() {
        let (mut surface, ink) = (Surface::new(40, 30), Ink::Color(Color::WHITE));
        let path = filled(&corners([0.0, 0.0], [20.0, 20.0])).unwrap();
        for _ in 0..300_000 {
            surface.fill(path.clone(), false, &pen(&ink));
            assert!(surface.work.iter().sum::<u64>() <= MOST_WORK);
        }
        // Layers that nobody looks at are no way around that.
        DRAWN.set(0);
        for _ in 0..3000 {
            surface.fill(path.clone(), false, &pen(&ink));
            surface.shot();
        }
        assert!(DRAWN.get() >= 1000, "{}", DRAWN.get());
        // Clips that are as large as the surface count more, as they take more memory.
        let mut surface = Surface::new(1000, 1000);
        DRAWN.set(0);
        for _ in 0..200 {
            let clip = Clip::new([1000, 1000], Some(&path), false, None);
            surface.fill(path.clone(), false, &Pen { clip: clip.as_ref(), ..pen(&ink) });
            assert!(surface.work.iter().sum::<u64>() <= MOST_WORK);
        }
        assert_eq!(DRAWN.get(), 200 / 67);
    }

    #[test]
    fn nothing_is_drawn_where_that_is_not_possible() {
        let ink = Ink::Color(Color::WHITE);
        for mut surface in [Surface::new(0, 10), Surface::new(100_000, 1), Surface::unusable(10, 10)] {
            surface.set_opaque(true);
            surface.fill_pixels([0, 0, 5, 5], Color::WHITE);
            let path = filled(&corners([0.0, 0.0], [20.0, 20.0])).unwrap();
            surface.fill(path, false, &pen(&ink));
            surface.clear();
            assert!(surface.picture().is_none() && surface.pixels().is_none() && surface.bytes() == 0);
            assert!(surface.usable_size().is_none() && surface.to_png().is_none());
            assert_eq!(surface.read(0, 0, 1, 1), [0; 4]);
        }
    }
}
