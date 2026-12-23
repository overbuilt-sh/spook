//! A part of the interface, with the pixels it was last drawn to.

use crate::draw::{Canvas, Corners};
use spook_engine::{Modifiers, Page};

pub struct Panel {
    page: Page,
    html: String,
    /// In logical pixels, from the corner of the window.
    pub rect: [f32; 4],
    scale: f32,
    pixels: Vec<u8>,
    size: (u32, u32),
    is_stale: bool,
    mouse: Option<(f32, f32)>,
}

impl Panel {
    pub fn new(page: Page) -> Self {
        Self {
            page,
            html: String::new(),
            rect: [0.0; 4],
            scale: 1.0,
            pixels: Vec::new(),
            size: (0, 0),
            is_stale: true,
            mouse: None,
        }
    }

    /// Shows this HTML at a place in the window.
    pub fn set(&mut self, html: String, rect: [f32; 4], scale: f32) {
        let [x, y, width, height] = rect;
        let size = ((width * scale).round().max(1.0) as u32, (height * scale).round().max(1.0) as u32);
        if (size, scale) != (self.size, self.scale) {
            (self.size, self.scale, self.is_stale) = (size, scale, true);
            self.page.set_scale(scale);
            self.page.resize(width.max(1.0), height.max(1.0));
        }
        self.rect = [x, y, width, height];
        if html != self.html {
            let scroll = self.page.scroll();
            self.page.load_html(&html, None);
            self.html = html;
            self.page.scroll_to(scroll);
            self.is_stale = true;
            // The new document does not know yet what the mouse is over.
            if let Some((x, y)) = self.mouse {
                self.page.mouse_moved(x, y, Modifiers::default());
            }
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let [left, top, width, height] = self.rect;
        x >= left && y >= top && x < left + width && y < top + height
    }

    /// Notes where the mouse is, in the window, or that it is elsewhere.
    pub fn point(&mut self, at: Option<(f32, f32)>) {
        let at = at.map(|(x, y)| (x - self.rect[0], y - self.rect[1]));
        if at == self.mouse {
            return;
        }
        self.mouse = at;
        match at {
            Some((x, y)) => self.page.mouse_moved(x, y, Modifiers::default()),
            None => self.page.mouse_left(),
        }
    }

    pub fn needs_drawing(&self) -> bool {
        self.is_stale || self.page.needs_drawing()
    }

    /// The id of the element at a point of the window, or of one around it.
    pub fn id_at(&mut self, x: f32, y: f32) -> Option<String> {
        if !self.contains(x, y) {
            return None;
        }
        self.page.element_id_at(x - self.rect[0], y - self.rect[1])
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.page.scroll_by(delta);
    }

    /// Draws what changed, and puts it in the window.
    pub fn draw(&mut self, canvas: &mut Canvas, corners: Corners) {
        if self.needs_drawing() {
            let (width, height) = self.size;
            self.pixels.resize(width as usize * height as usize * 4, 0);
            self.page.render(&mut self.pixels, width, height, self.scale);
            self.is_stale = false;
        }
        let place = [self.rect[0] * self.scale, self.rect[1] * self.scale];
        canvas.put(&self.pixels, self.size, place, self.size, corners);
    }
}
