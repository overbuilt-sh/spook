//! A part of the interface, with the pixels it was last drawn to.

use super::Html;
use crate::commands::Command;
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
    actions: Vec<Command>,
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
            actions: Vec::new(),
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

    /// Shows a part that has controls.
    pub fn show(&mut self, html: Html, rect: [f32; 4], scale: f32) {
        self.actions = html.actions;
        self.set(html.text, rect, scale);
    }

    /// The same, but only as high as it has to be. `rect` has the most.
    pub fn show_all(&mut self, html: Html, rect: [f32; 4], scale: f32) {
        self.actions = html.actions;
        let [x, y, width, most] = rect;
        if (&html.text, width, scale) == (&self.html, self.rect[2], self.scale) {
            return self.set(html.text, [x, y, width, self.rect[3].min(most)], scale);
        }
        self.set(html.text.clone(), [x, y, width, 1.0], scale);
        let height = self.page.content_height().min(most);
        self.set(html.text, [x, y, width, height], scale);
    }

    /// What the control at a point of the window does.
    pub fn command_at(&mut self, x: f32, y: f32) -> Option<Command> {
        let place = self.id_at(x, y)?.strip_prefix("do-")?.parse::<usize>().ok()?;
        self.actions.get(place).cloned()
    }

    /// Where an element is in the window.
    pub fn rect_of(&mut self, id: &str) -> Option<[f32; 4]> {
        let [x, y, width, height] = self.page.element_rect(id)?;
        Some([self.rect[0] + x, self.rect[1] + y, width, height])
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

    /// Scrolls until this part of the page is seen.
    pub fn reveal(&mut self, [from, to]: [f32; 2]) {
        const SPACE: f32 = 5.0;
        let height = self.rect[3];
        let scroll = self.page.scroll();
        self.page.scroll_to(scroll.min(from - SPACE).max(to + SPACE - height).max(0.0));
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
