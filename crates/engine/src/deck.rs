//! The controls of films and sounds, which lie over the lower end of the
//! picture. Where they are painted is where the element is, so that whatever
//! covers it covers them too.

mod captions;

use spook_bindings::media_controls::{Act, Look};
use spook_css::{Color, ComputedStyle, FontFamily, FontRequest, FontStyle};
use spook_dom::NodeId;
use spook_graphics::{DisplayItem, LineCap, LineJoin, Radii, Stroke, StrokeShape};
use spook_text::{Fonts, OutlineCommand, TextShaper};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long they stay on a film that plays after the mouse was over it.
pub const STAY: Duration = Duration::from_millis(2500);

/// All sizes are for a page that is not zoomed.
const HEIGHT: f32 = 40.0;
const BUTTON: f32 = 36.0;
const EDGE: f32 = 6.0;
const VOLUME: f32 = 56.0;
const LETTER: f32 = 6.6;

/// `[x, y, width, height]`
type Area = [f32; 4];

#[derive(Clone, Copy)]
pub struct Film {
    pub picture: Area,
    pub radii: Radii,
    pub viewport: spook_css::Viewport,
}

#[derive(Default)]
pub struct Decks {
    pub controls: HashMap<NodeId, Deck>,
    captions: HashMap<NodeId, captions::Caption>,
}

impl Decks {
    pub fn set_captions(&mut self, node: NodeId, cues: Vec<captions::TrackCue>) -> bool {
        if cues.is_empty() {
            return self.captions.remove(&node).is_some();
        }
        if let Some(caption) = self.captions.get_mut(&node) {
            let controls = self.controls.get(&node).is_some_and(|deck| deck.shows);
            return caption.update(cues, controls);
        }
        self.captions.insert(node, captions::Caption::new(cues));
        true
    }

    pub fn controls_hidden(&self, node: NodeId) {
        if let Some(caption) = self.captions.get(&node) {
            caption.controls_hidden();
        }
    }

    pub fn draw(
        &self,
        node: NodeId,
        area: Area,
        style: &ComputedStyle,
        film: Option<Film>,
        fonts: &Fonts,
        items: &mut Vec<DisplayItem>,
    ) {
        let deck = self.controls.get(&node);
        if let Some(film) = film
            && let Some(caption) = self.captions.get(&node)
        {
            // Native controls span the element. Letterboxing can put some or
            // all of their height below the actual video viewport.
            let [_, y, _, height] = film.picture;
            let bottom = area[1] + area[3];
            let bar_top = bottom - (HEIGHT * style.scale).min(area[3]);
            let overlap = (y + height - bar_top).max(0.0).min(height);
            let bar = if deck.is_some_and(|deck| deck.shows) { overlap } else { 0.0 };
            // Rounded corners belong to the element, not the inset picture.
            let inset = film.picture != area;
            if inset {
                items.push(DisplayItem::PushClip { rect: area, radii: film.radii });
            }
            let radii = if inset { Radii::default() } else { film.radii };
            caption.draw_fitted(film.picture, (radii, film.viewport), (bar, overlap), style, fonts, items);
            if inset {
                items.push(DisplayItem::Pop);
            }
        }
        if let Some(deck) = deck {
            deck.draw(area, style, fonts, items);
        }
    }
}

/// The controls of one element.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Deck {
    pub look: Look,
    pub shows: bool,
    /// When the mouse was over it.
    pub used: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Play,
    Line,
    Mute,
    Volume,
    Fullscreen,
    /// Between all others.
    Nothing,
}

/// Where the parts are, from the corner of the element's content. Some are left
/// out if there is no room.
struct Places {
    bar: Area,
    play: Area,
    line: Option<Area>,
    time: Option<Area>,
    mute: Option<Area>,
    volume: Option<Area>,
    fullscreen: Option<Area>,
}

impl Deck {
    fn time(&self) -> String {
        let text = |seconds: f64| {
            let seconds = seconds.max(0.0) as u64;
            let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
            if hours > 0 {
                format!("{hours}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes}:{seconds:02}")
            }
        };
        let [start, end] = self.look.range;
        let position = text(self.look.position);
        if end > start { format!("{position} / {}", text(end)) } else { position }
    }

    fn places(&self, [width, height]: [f32; 2], zoom: f32) -> Places {
        let high = (HEIGHT * zoom).min(height);
        let top = height - high;
        let (mut left, mut right) = (EDGE * zoom, width - EDGE * zoom);
        let button = BUTTON * zoom;
        // From the most important to the least.
        let mut room = right - left - button;
        let mut fits = |wanted: bool, size: f32| {
            let fits = wanted && size <= room;
            room -= if fits { size } else { 0.0 };
            fits
        };
        let has_line = fits(true, 60.0 * zoom);
        let has_screen = fits(self.look.is_film, button);
        let has_mute = fits(self.look.has_sound, button);
        let time = (self.time().len() as f32 * LETTER + 8.0) * zoom;
        let has_time = fits(true, time);
        let has_volume = has_mute && fits(true, (VOLUME + 120.0) * zoom);
        let play = [left, top, button, high];
        left += button;
        let mut take = |is_there: bool, size: f32| {
            right -= if is_there { size } else { 0.0 };
            is_there.then_some([right, top, size, high])
        };
        let fullscreen = take(has_screen, button);
        let volume = take(has_volume, VOLUME * zoom);
        let mute = take(has_mute, button);
        let time = take(has_time, time);
        let line = has_line.then_some([left, top, right - left, high]);
        Places { bar: [0.0, top, width, high], play, line, time, mute, volume, fullscreen }
    }

    /// What is at a point, if it is on them.
    pub fn part_at(&self, size: [f32; 2], zoom: f32, point: [f32; 2]) -> Option<Part> {
        let is_in = |[x, y, width, height]: Area| {
            (x..x + width).contains(&point[0]) && (y..y + height).contains(&point[1])
        };
        let places = self.places(size, zoom);
        if !self.shows || !is_in(places.bar) {
            return None;
        }
        let parts = [
            (Some(places.play), Part::Play),
            (places.line, Part::Line),
            (places.mute, Part::Mute),
            (places.volume, Part::Volume),
            (places.fullscreen, Part::Fullscreen),
        ];
        let found = parts.into_iter().find(|(area, _)| area.is_some_and(is_in));
        Some(found.map_or(Part::Nothing, |(_, part)| part))
    }

    /// What the mouse does with a part, if it is pressed or moved to a point.
    pub fn act(&self, part: Part, size: [f32; 2], zoom: f32, point: [f32; 2]) -> Act {
        let places = self.places(size, zoom);
        let share = |area: Option<Area>| {
            let [start, length] = track(area.unwrap_or(places.bar), zoom);
            f64::from((point[0] - start) / length.max(1.0)).clamp(0.0, 1.0)
        };
        match part {
            Part::Play => Act::Toggle,
            Part::Line => Act::Seek(share(places.line)),
            Part::Mute => Act::Mute,
            Part::Volume => Act::Volume(share(places.volume)),
            Part::Fullscreen | Part::Nothing => Act::Touch,
        }
    }

    pub fn draw(&self, area: Area, style: &ComputedStyle, fonts: &Fonts, items: &mut Vec<DisplayItem>) {
        if !self.shows {
            return;
        }
        let zoom = style.scale;
        let [x, y, width, height] = area;
        let places = self.places([width, height], zoom);
        let moved = |[left, top, width, height]: Area| [x + left, y + top, width, height];
        let is_dark = self.look.is_film || style.dark;
        let ink = if is_dark { Color::WHITE } else { Color::rgb(32, 33, 36) };
        let faint = |a: u8| Color { a, ..ink };
        items.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
        let (back, round) = match (self.look.is_film, is_dark) {
            (true, _) => (Color { r: 0, g: 0, b: 0, a: 150 }, 0.0),
            (_, true) => (Color::rgb(48, 49, 52), 8.0),
            _ => (Color::rgb(241, 243, 244), 8.0),
        };
        let radii = Radii::round(round * zoom);
        items.push(DisplayItem::Rect { rect: moved(places.bar), radii, color: back });

        let play = if self.look.is_playing {
            vec![filled(&[
                &[[7.0, 5.0], [10.0, 5.0], [10.0, 19.0], [7.0, 19.0]],
                &[[14.0, 5.0], [17.0, 5.0], [17.0, 19.0], [14.0, 19.0]],
            ])]
        } else {
            vec![filled(&[&[[7.0, 5.0], [19.0, 12.0], [7.0, 19.0]]])]
        };
        icon(moved(places.play), zoom, ink, play, items);
        if let Some(area) = places.line {
            let [start, end] = self.look.range;
            let share =
                |at: f64| if end > start { ((at - start) / (end - start)).clamp(0.0, 1.0) } else { 0.0 };
            let there = share(self.look.buffered);
            slider(
                moved(area),
                zoom,
                [faint(70), faint(120), ink],
                [there, share(self.look.position)],
                items,
            );
        }
        if let Some(area) = places.time {
            let [x, y, width, height] = moved(area);
            let font = FontRequest {
                families: [FontFamily::SystemUi, FontFamily::SansSerif].into(),
                weight: 400,
                style: FontStyle::Normal,
                stretch: 100,
                options: None,
                size: 12.0 * zoom,
                letter_spacing: 0.0,
                word_spacing: 0.0,
                vertical: None,
                ..style.font()
            };
            let shaped = fonts.shape(&font, &self.time());
            let origin = [x + (width - shaped.width) / 2.0, (y + height / 2.0 + 4.0 * zoom).round()];
            items.push(DisplayItem::Text { shaped, origin, size: font.size, color: ink, blur: None });
        }
        if let Some(area) = places.mute {
            let speaker =
                filled(&[&[[4.0, 9.0], [8.0, 9.0], [13.0, 4.5], [13.0, 19.5], [8.0, 15.0], [4.0, 15.0]]]);
            let rest = if self.look.volume > 0.0 {
                vec![lines(&[&[[16.0, 9.0], [17.5, 12.0], [16.0, 15.0]]])]
            } else {
                vec![lines(&[&[[16.0, 9.5], [21.0, 14.5]], &[[21.0, 9.5], [16.0, 14.5]]])]
            };
            icon(moved(area), zoom, ink, std::iter::once(speaker).chain(rest).collect(), items);
        }
        if let Some(area) = places.volume {
            slider(moved(area), zoom, [faint(70), faint(70), ink], [0.0, self.look.volume], items);
        }
        if let Some(area) = places.fullscreen {
            let corners = lines(&[
                &[[5.0, 9.5], [5.0, 5.0], [9.5, 5.0]],
                &[[14.5, 5.0], [19.0, 5.0], [19.0, 9.5]],
                &[[19.0, 14.5], [19.0, 19.0], [14.5, 19.0]],
                &[[9.5, 19.0], [5.0, 19.0], [5.0, 14.5]],
            ]);
            icon(moved(area), zoom, ink, vec![corners], items);
        }
        items.push(DisplayItem::Pop);
    }
}

/// Where the knob of a slider can be: the start and the length.
fn track([x, _, width, _]: Area, zoom: f32) -> [f32; 2] {
    [x + 8.0 * zoom, (width - 16.0 * zoom).max(0.0)]
}

/// Draws a line up to two places on it, and a knob at the last.
fn slider(area: Area, zoom: f32, colors: [Color; 3], [there, at]: [f64; 2], items: &mut Vec<DisplayItem>) {
    let [start, length] = track(area, zoom);
    let (middle, thick) = (area[1] + area[3] / 2.0, 4.0 * zoom);
    for (share, color) in [1.0, there, at].into_iter().zip(colors) {
        let rect = [start, middle - thick / 2.0, length * share as f32, thick];
        items.push(DisplayItem::Rect { rect, radii: Radii::round(thick / 2.0), color });
    }
    let radius = 6.0 * zoom;
    let rect = [start + length * at as f32 - radius, middle - radius, 2.0 * radius, 2.0 * radius];
    items.push(DisplayItem::Rect { rect, radii: Radii::round(radius), color: colors[2] });
}

/// A shape on a field of 24 by 24, and whether it is only lines.
type Shape = (Vec<OutlineCommand>, bool);

fn shape(parts: &[&[[f32; 2]]], end: Option<OutlineCommand>) -> Vec<OutlineCommand> {
    let path = |points: &&[[f32; 2]]| {
        let points = points.iter().enumerate();
        let path = points.map(|(at, point)| match at {
            0 => OutlineCommand::Move(*point),
            _ => OutlineCommand::Line(*point),
        });
        path.chain(end).collect::<Vec<_>>()
    };
    parts.iter().flat_map(path).collect()
}

fn filled(parts: &[&[[f32; 2]]]) -> Shape {
    (shape(parts, Some(OutlineCommand::Close)), false)
}

fn lines(parts: &[&[[f32; 2]]]) -> Shape {
    (shape(parts, None), true)
}

/// Draws shapes in the middle of an area.
fn icon(area: Area, zoom: f32, color: Color, shapes: Vec<Shape>, items: &mut Vec<DisplayItem>) {
    let [x, y] = [0, 1].map(|axis| area[axis] + area[axis + 2] / 2.0 - 12.0 * zoom);
    let stroke = || Stroke {
        brush: color.into(),
        shape: StrokeShape { cap: LineCap::Round, join: LineJoin::Round, ..StrokeShape::plain(2.0) },
    };
    items.extend(shapes.into_iter().map(|(path, is_line)| DisplayItem::Path {
        path: path.into(),
        transform: [zoom, 0.0, 0.0, zoom, x, y],
        fill: (!is_line).then(|| color.into()),
        even_odd: false,
        stroke: is_line.then(stroke),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deck(is_film: bool) -> Deck {
        let look = Look { is_film, has_sound: true, range: [0.0, 3725.0], position: 61.0, ..Look::default() };
        Deck { look, shows: true, used: None }
    }

    #[test]
    fn parts_do_not_overlap_and_leave_when_there_is_no_room() {
        let mut last = 0;
        for width in 1..900 {
            let mut runs = Vec::new();
            for x in 0..width {
                let part = deck(true).part_at([width as f32, 200.0], 1.0, [x as f32 + 0.5, 190.0]).unwrap();
                if runs.last() != Some(&part) {
                    runs.push(part);
                }
            }
            let count = runs.iter().filter(|part| **part != Part::Nothing).count();
            assert!(width < 60 || count >= last, "{width}: {runs:?}");
            last = count;
        }
        assert_eq!(last, 5);
        assert_eq!(deck(true).part_at([400.0, 200.0], 1.0, [200.0, 150.0]), None);
        assert_eq!(deck(true).time(), "1:01 / 1:02:05");
    }

    #[test]
    fn the_knob_goes_to_the_mouse() {
        let deck = deck(false);
        let share = |x| match deck.act(Part::Line, [300.0, 40.0], 1.0, [x, 20.0]) {
            Act::Seek(share) => share,
            other => panic!("{other:?}"),
        };
        assert_eq!((share(-50.0), share(1000.0)), (0.0, 1.0));
        assert!(share(80.0) > 0.0 && share(80.0) < share(100.0));
    }
}
