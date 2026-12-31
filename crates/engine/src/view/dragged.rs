//! The picture of what the mouse drags, which follows it above the page.

use super::*;
use crate::view::transition::moved;
use spook_graphics::{Rasterizer, Snapshot};

/// A picture that has more pixels gets coarser.
const MOST_PIXELS: usize = 4 << 20;
/// Selected text has one area for each piece in a line.
const MOST_AREAS: usize = 200;
/// What is below stays visible.
const OPACITY: f32 = 0.6;

pub(super) struct Dragged {
    picture: Snapshot,
    /// Which parts of the picture show, as places in the window.
    areas: Vec<[f32; 4]>,
    /// The place in it that the mouse holds.
    from: [f32; 2],
    /// Where the mouse is.
    to: [f32; 2],
}

/// The rectangle around all of them, as its left, top, right and bottom side.
fn around(areas: &[[f32; 4]]) -> Option<[f32; 4]> {
    let sides = areas.iter().map(|[x, y, width, height]| [*x, *y, x + width, y + height]);
    sides.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

impl View {
    /// The view of the whole window does it.
    fn with_window<T>(&self, run: impl FnOnce(&Self) -> T) -> T {
        match self.around.as_ref().and_then(|(around, _)| around.upgrade()) {
            Some(around) => around.with_window(run),
            None => run(self),
        }
    }

    /// Keeps what some areas of the window of this document show now.
    fn picture_of(&self, areas: &[Rect], from: [f64; 2]) -> Option<Dragged> {
        let Viewport { width, height, .. } = self.current_viewport();
        let is_shown = |area: &&Rect| area.width > 0.0 && area.height > 0.0;
        let shown = areas.iter().filter(is_shown);
        let mut areas: Vec<[f32; 4]> =
            shown.map(|area| [area.x, area.y, area.width, area.height].map(|side| side as f32)).collect();
        let [left, top, right, bottom] = around(&areas)?;
        // Pages may keep a picture for this outside of the window. Only the part
        // that the user sees is kept of what is much larger.
        if right - left > 2.0 * width || bottom - top > 2.0 * height {
            areas.retain_mut(|area| {
                let [x, y, wide, high] = *area;
                let (left, top) = (x.max(0.0), y.max(0.0));
                *area = [left, top, (x + wide).min(width) - left, (y + high).min(height) - top];
                area[2] > 0.0 && area[3] > 0.0
            });
        }
        areas.truncate(MOST_AREAS);
        let whole = around(&areas)?;
        let frame = self.frame();
        let list = if self.has_embedded() { self.drawing() } else { frame.painting.list.clone() };
        let scroll = self.page_scroll();
        let mut items = Vec::with_capacity(list.items.len() + 2);
        items.push(moved(scroll.map(|side| -side)));
        items.extend(list.items.iter().map(|item| match item {
            DisplayItem::PushFixed => moved(scroll),
            item => item.clone(),
        }));
        items.push(DisplayItem::Pop);
        let mut rasterizer = Rasterizer::new(self.fonts.glyphs());
        let scale = self.scale.get();
        let picture = [1.0, 0.5, 0.25].into_iter().find_map(|quality| {
            Snapshot::piece(&items, &mut rasterizer, whole, (scale * quality, [0.0; 2]), MOST_PIXELS)
        })?;
        let [x, y] = self.corner();
        for area in &mut areas {
            *area = [area[0] + x, area[1] + y, area[2], area[3]];
        }
        let from = [from[0] as f32 + x, from[1] as f32 + y];
        Some(Dragged { picture: picture.moved([x, y]), areas, from, to: from })
    }

    pub(super) fn keep_dragged(&self, areas: &[Rect], from: [f64; 2]) {
        let dragged = self.picture_of(areas, from);
        self.with_window(|window| *window.dragged.borrow_mut() = dragged);
    }

    pub(super) fn drag_to(&self, to: Option<[f64; 2]>) {
        self.with_window(|window| {
            let mut dragged = window.dragged.borrow_mut();
            let is_new = match (dragged.as_mut(), to) {
                (Some(dragged), Some(to)) => {
                    let to = to.map(|side| side as f32);
                    std::mem::replace(&mut dragged.to, to) != to
                }
                (Some(_), None) => {
                    *dragged = None;
                    true
                }
                (None, _) => false,
            };
            if is_new {
                window.signal.wake();
            }
        });
    }

    pub(super) fn set_drop_caret(&self, at: Option<Point>) {
        self.with_window(|window| {
            if window.drop_caret.replace(at) != at {
                window.signal.wake();
            }
        });
    }

    /// Where the mouse has something that shows, if it drags anything, and where
    /// a caret says that text would land.
    pub fn dragged_to(&self) -> (Option<[f32; 2]>, Option<Point>) {
        (self.dragged.borrow().as_ref().map(|dragged| dragged.to), self.drop_caret.get())
    }

    pub fn draw_dragged(self: &Rc<Self>, over: &mut DisplayList) {
        self.draw_picture(over);
        if let Some((rect, color)) = self.drop_caret.get().and_then(|at| self.caret_for(at)) {
            over.items.push(DisplayItem::Rect { rect, radii: Default::default(), color });
            over.finish();
        }
    }

    /// Where a caret is in the window for a place in a text, and its color.
    fn caret_for(self: &Rc<Self>, (node, at): Point) -> Option<([f32; 4], Color)> {
        if !self.document.borrow().contains(node) {
            return None;
        }
        let view = self.view_of(node);
        let is_field = view.document.borrow().element(node).is_some_and(|e| e.is_text_control());
        let [x, y, width, height] = if is_field {
            let frame = view.frame();
            let own = view.boxes(node).first().copied()?;
            let document = view.document.borrow();
            let fragment = frame.laid.find(&document, node)?;
            let [x, y, width, height] = controls::caret_at(&document, fragment, &view.fonts(), at)?;
            [own.x as f32 + x, own.y as f32 + y, width, height]
        } else {
            let rect = view.text_rect(&view.laid(), (node, at))?.0;
            // It lies down in vertical text.
            [rect.x, rect.y, rect.width.max(1.0), rect.height.max(1.0)].map(|side| side as f32)
        };
        let parent = view.document.borrow().parent(node);
        let style = view.style_of(node).or_else(|| view.style_of(parent?))?;
        let [left, top] = view.corner();
        // On whole pixels, to be sharp.
        let rect = [(x + left).floor(), y + top, width, height];
        Some((rect, style.svg.color(SvgProperty::CaretColor, style.color)))
    }

    fn draw_picture(&self, over: &mut DisplayList) {
        let dragged = self.dragged.borrow();
        let Some(Dragged { picture, areas, from, to }) = &*dragged else { return };
        let scale = self.scale.get();
        // By whole pixels, to stay sharp.
        let [x, y] = [0, 1].map(|axis: usize| ((to[axis] - from[axis]) * scale).round() / scale);
        let item = picture.moved([x, y]).item();
        over.items.push(DisplayItem::PushOpacity(OPACITY));
        for [left, top, width, height] in areas {
            let rect = [left + x, top + y, *width, *height];
            over.items.push(DisplayItem::PushClip { rect, radii: Default::default() });
            over.items.push(item.clone());
            over.items.push(DisplayItem::Pop);
        }
        over.items.push(DisplayItem::Pop);
        over.finish();
    }
}
