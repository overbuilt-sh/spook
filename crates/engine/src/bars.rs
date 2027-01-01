//! Scrollbars. They lie over the content, show while something scrolls and
//! can be dragged: <https://drafts.csswg.org/css-scrollbars-1/>

use crate::view::View;
use crate::view::resizing::GRIP;
use spook_css::background::BoxArea;
use spook_css::scroll::BarWidth;
use spook_css::{BarLook, Color, Edges};
use spook_dom::NodeId;
use spook_graphics::{DisplayItem, DisplayList, Radii};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long bars stay after something moved, and then take to disappear.
const STAY: Duration = Duration::from_millis(900);
const FADE: Duration = Duration::from_millis(200);
const FRAME: Duration = Duration::from_millis(16);
/// How far from the edge the mouse finds a bar.
const REACH: f32 = 14.0;
/// The space around a thumb.
const GAP: f32 = 2.0;
const SHORTEST: f32 = 28.0;
/// Pages do not get thicker ones, as these lie over the content.
const THICKEST: f32 = 20.0;

/// `[x, y, width, height]`
type Area = [f32; 4];

/// A bar that shows, or recently did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recent {
    pub node: Option<NodeId>,
    pub axis: usize,
    pub since: Instant,
    /// Whether the mouse is over it.
    pub is_wide: bool,
}

impl Recent {
    /// How much of it can still be seen, from 0 to 1.
    fn strength(&self, now: Instant) -> f32 {
        let age = now.saturating_duration_since(self.since).saturating_sub(STAY);
        1.0 - (age.as_secs_f32() / FADE.as_secs_f32()).min(1.0)
    }

    /// When it looks different.
    pub fn changes_at(&self, now: Instant) -> Option<Instant> {
        match now.saturating_duration_since(self.since) {
            age if age < STAY => Some(self.since + STAY + FRAME),
            age if age < STAY + FADE => Some(now + FRAME),
            _ => None,
        }
    }
}

/// Places are relative to the window of the page.
pub struct Bar {
    pub view: Rc<View>,
    pub recent: Recent,
    /// The box that it scrolls, and what of that shows.
    port: Area,
    clip: Area,
    range: [f32; 2],
    /// Where the thumb starts and how long it is, along the axis.
    thumb: [f32; 2],
    /// Where it can be.
    track: [f32; 2],
    width: BarWidth,
    colors: [Color; 2],
    has_own_colors: bool,
    /// What the page says about it in the old way.
    look: BarLook,
}

pub fn intersect(a: Area, b: Area) -> Area {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    let (right, bottom) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    [x, y, (right - x).max(0.0), (bottom - y).max(0.0)]
}

fn contains([x, y, width, height]: Area, point: [f32; 2]) -> bool {
    point[0] >= x && point[1] >= y && point[0] < x + width && point[1] < y + height
}

/// All that show in a document and those inside of it. `window` is where its
/// window is, and `clip` what of it can be seen.
pub fn all(view: &Rc<View>, window: Area, clip: Area) -> Vec<Bar> {
    let mut bars: Vec<Bar> =
        view.recent_bars().into_iter().filter_map(|recent| Bar::new(view, recent, window, clip)).collect();
    for (child, [x, y, width, height]) in view.shown_children() {
        let inside = [window[0] + x, window[1] + y, width, height];
        bars.extend(all(&child, inside, intersect(clip, inside)));
    }
    bars
}

impl Bar {
    fn new(view: &Rc<View>, recent: Recent, window: Area, clip: Area) -> Option<Self> {
        let axis = recent.axis;
        let (area, seen, range, offset, style) = view.scrolled_area(recent.node)?;
        let on_page = |[x, y, width, height]: Area| [x + window[0], y + window[1], width, height];
        let (port, clip) = (on_page(area), intersect(clip, on_page(seen)));
        let width = style.scroll.bar_width;
        let [least, most] = range[axis];
        if width == BarWidth::None || most <= least || clip[2] <= 0.0 || clip[3] <= 0.0 {
            return None;
        }
        let look = view.bar_look(recent.node);
        if look.is_hidden[axis] {
            return None;
        }
        // Two of them do not share the corner.
        let corner = if range[1 - axis][1] > range[1 - axis][0] { REACH } else { GAP };
        // Nor do they cover the one that the box can be resized with.
        let grip = if style.resizes() == [false; 2] { 0.0 } else { GRIP * style.scale };
        let (before, after) = match (style.resizes_on_left(), axis) {
            (false, _) => (GAP, corner.max(grip)),
            (true, 0) => (GAP.max(grip), corner),
            (true, _) => (GAP, corner),
        };
        let track = [port[axis] + before, (port[axis + 2] - before - after).max(0.0)];
        let size = port[axis + 2];
        let length = (track[1] * size / (size + most - least)).max(SHORTEST).min(track[1]);
        let share = (offset[axis] - least) / (most - least);
        let thumb = [track[0] + share * (track[1] - length), length];
        let Color { r, g, b, .. } = style.color;
        let is_dark = u32::from(r) + u32::from(g) + u32::from(b) > 3 * 128;
        let shade = if is_dark { 255 } else { 0 };
        let usual = [120, 26].map(|a| Color { r: shade, g: shade, b: shade, a });
        let colors = style.scrollbar_color.as_deref().copied();
        Some(Self {
            view: view.clone(),
            recent,
            port,
            clip,
            range: [least, most],
            thumb,
            track,
            width,
            colors: colors.unwrap_or(usual),
            has_own_colors: colors.is_some(),
            look,
        })
    }

    /// An area along the bar, from the edge of the box.
    fn area(&self, [start, length]: [f32; 2], from: f32, thickness: f32) -> Area {
        let [x, y, width, height] = self.port;
        match self.recent.axis {
            0 => [start, y + height - from - thickness, length, thickness],
            _ => [x + width - from - thickness, start, thickness, length],
        }
    }

    /// Whether the mouse can grab it at a point.
    pub fn is_at(&self, point: [f32; 2]) -> bool {
        contains(self.area(self.track, 0.0, REACH), point) && contains(self.clip, point)
    }

    /// How far from the start of the thumb a point is. Elsewhere on the bar the
    /// thumb goes to the mouse.
    pub fn grab(&self, point: [f32; 2]) -> f32 {
        let along = point[self.recent.axis] - self.thumb[0];
        if (0.0..self.thumb[1]).contains(&along) { along } else { self.thumb[1] / 2.0 }
    }

    /// How far to scroll for the thumb to follow the mouse.
    pub fn follow(&self, point: [f32; 2], grab: f32) -> f32 {
        let room = (self.track[1] - self.thumb[1]).max(1.0);
        let share = ((point[self.recent.axis] - grab - self.track[0]) / room).clamp(0.0, 1.0);
        self.range[0] + share * (self.range[1] - self.range[0])
    }

    fn draw(&self, now: Instant, items: &mut Vec<DisplayItem>) {
        let strength = self.recent.strength(now);
        let is_wide = self.recent.is_wide && self.width == BarWidth::Auto;
        let thickness = match self.width {
            BarWidth::Thin => 4.0,
            _ if is_wide => 10.0,
            _ => 6.0,
        };
        let faded = |color: Color| Color { a: (f32::from(color.a) * strength).round() as u8, ..color };
        let axis = self.recent.axis;
        // The bar with its track, and the thumb in it.
        let own = self.look.thickness[axis].map(|own| own.min(THICKEST));
        let whole = own.unwrap_or(if self.width == BarWidth::Thin { thickness + 2.0 * GAP } else { REACH });
        let (from, thickness) = match own {
            Some(own) if self.look.thumb.is_some() => (0.0, own),
            // A thumb that the page says nothing about leaves some room.
            Some(own) => (own / 6.0, own * 2.0 / 3.0),
            None => (GAP, thickness),
        };
        let mut rect = self.area(self.thumb, from, thickness);
        let (mut radii, [mut thumb, mut track]) = (Radii::round(thickness / 2.0), self.colors);
        let mut shows_track = is_wide && own.is_none() || self.has_own_colors;
        if let Some(own) = self.look.track {
            (track, shows_track) = (own, true);
        }
        if let Some(style) = &self.look.thumb {
            thumb = style.background_color;
            if own.is_some() {
                radii = style.corner_radii(rect[2], rect[3]);
                // A border is there to keep it away from the edges, in the color
                // of the track or none.
                let Edges { top, right, bottom, left } = style.border_width;
                let is_under = style.background.clips.first() == Some(&BoxArea::Border);
                if !is_under || style.border_color.top.a > 0 {
                    radii = radii.inset([top, right, bottom, left]);
                    let [x, y, width, height] = rect;
                    rect = [
                        x + left,
                        y + top,
                        (width - left - right).max(0.0),
                        (height - top - bottom).max(0.0),
                    ];
                }
            }
        }
        if let Some(hovered) = self.look.hovered.filter(|color| self.recent.is_wide && color.a > 0) {
            thumb = hovered;
        }
        items.push(DisplayItem::PushClip { rect: self.clip, radii: Default::default() });
        if shows_track {
            let rect = self.area([self.port[axis], self.port[axis + 2]], 0.0, whole);
            items.push(DisplayItem::Rect { rect, radii: Default::default(), color: faded(track) });
        }
        items.push(DisplayItem::Rect { rect, radii, color: faded(thumb) });
        items.push(DisplayItem::Pop);
    }
}

pub fn drawing(bars: &[Bar], now: Instant) -> DisplayList {
    let mut list = DisplayList::default();
    bars.iter().for_each(|bar| bar.draw(now, &mut list.items));
    list
}

/// Identifies how the bars look now, apart from where they are.
pub fn looks(view: &View, now: Instant) -> Vec<(Option<NodeId>, usize, bool, u8)> {
    let look = |recent: Recent| {
        (recent.node, recent.axis, recent.is_wide, (recent.strength(now) * 255.0).round() as u8)
    };
    let own = view.recent_bars().into_iter().map(look);
    own.chain(view.shown_children().iter().flat_map(|(child, _)| looks(child, now))).collect()
}
