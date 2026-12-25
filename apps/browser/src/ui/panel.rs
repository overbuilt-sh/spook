//! A part of the interface, with the pixels it was last drawn to.

use super::Html;
use crate::accessible::SurfaceId;
use crate::commands::Command;
use crate::pages::next_id;
use spook_compositor::{Canvas, Corners, Picture};
use spook_engine::accessibility::{Id, Steady, Update};
use spook_engine::{Modifiers, Page};
use std::fmt::Write;

pub struct Panel {
    page: Page,
    html: String,
    /// In logical pixels, from the corner of the window.
    pub rect: [f32; 4],
    scale: f32,
    pixels: Vec<u8>,
    /// Counts how often it was drawn.
    version: u64,
    size: (u32, u32),
    is_stale: bool,
    mouse: Option<(f32, f32)>,
    actions: Vec<Command>,
    /// What screen readers know it as, what they know of it, and which element
    /// has the focus for them.
    pub surface: SurfaceId,
    steady: Steady,
    focus: Option<String>,
    is_read: bool,
    /// The control that the keys are for, which is shown with a line around it.
    pub stop: Option<String>,
}

impl Panel {
    pub fn new(page: Page) -> Self {
        Self {
            page,
            html: String::new(),
            rect: [0.0; 4],
            scale: 1.0,
            pixels: Vec::new(),
            version: 0,
            size: (0, 0),
            is_stale: true,
            mouse: None,
            actions: Vec::new(),
            surface: next_id(),
            steady: Steady::default(),
            focus: None,
            is_read: false,
            stop: None,
        }
    }

    /// Shows this HTML at a place in the window.
    pub fn set(&mut self, html: String, rect: [f32; 4], scale: f32) {
        let html = self.marked(html);
        self.set_marked(html, rect, scale);
    }

    fn marked(&self, mut html: String) -> String {
        if let Some(stop) = &self.stop {
            // Tabs have no room around them.
            let room = if stop.starts_with("tab-") { -2 } else { 1 };
            let _ = write!(
                html,
                "<style>#{stop}{{outline:2px solid var(--accent);outline-offset:{room}px}}</style>"
            );
        }
        html
    }

    fn set_marked(&mut self, html: String, rect: [f32; 4], scale: f32) {
        let [x, y, width, height] = rect;
        let size = ((width * scale).round().max(1.0) as u32, (height * scale).round().max(1.0) as u32);
        if (size, scale) != (self.size, self.scale) {
            (self.size, self.scale, self.is_stale) = (size, scale, true);
            self.page.set_scale(scale);
            self.page.resize(width.max(1.0), height.max(1.0));
            self.is_read = false;
        }
        self.rect = [x, y, width, height];
        if html != self.html {
            let scroll = self.page.scroll();
            self.page.load_html(&html, None);
            self.html = html;
            self.page.scroll_to(scroll);
            (self.is_stale, self.is_read) = (true, false);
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
        let text = self.marked(html.text);
        let [x, y, width, most] = rect;
        if (&text, width, scale) == (&self.html, self.rect[2], self.scale) {
            return self.set_marked(text, [x, y, width, self.rect[3].min(most)], scale);
        }
        self.set_marked(text.clone(), [x, y, width, 1.0], scale);
        let height = self.page.content_height().min(most);
        self.set_marked(text, [x, y, width, height], scale);
    }

    /// What the control at a point of the window does.
    pub fn command_at(&mut self, x: f32, y: f32) -> Option<Command> {
        let id = self.id_at(x, y)?;
        self.command_of(&id)
    }

    /// What the control with this id does.
    pub fn command_of(&self, id: &str) -> Option<Command> {
        self.actions.get(id.strip_prefix("do-")?.parse::<usize>().ok()?).cloned()
    }

    /// These attributes of the elements that have the first of them.
    pub fn elements<const N: usize>(&self, names: [&str; N]) -> Vec<[Option<String>; N]> {
        self.page.attributes(names)
    }

    pub fn scroll(&self) -> f32 {
        self.page.scroll()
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
        self.is_read = false;
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.page.scroll_by(delta);
        self.is_read = false;
    }

    pub fn has(&mut self, id: &str) -> bool {
        self.page.element_rect(id).is_some()
    }

    /// Says what changed for screen readers since the last time, if anything
    /// did. `focus` is the element that has the focus.
    pub fn read(&mut self, focus: Option<&str>) -> Option<Update> {
        if self.is_read && self.focus.as_deref() == focus {
            return None;
        }
        (self.is_read, self.focus) = (true, focus.map(str::to_owned));
        Some(self.page.read_steady(&mut self.steady, focus))
    }

    /// Has the next time say everything.
    pub fn forget_read(&mut self) {
        (self.is_read, self.steady) = (false, Steady::default());
    }

    /// The middle of something that [`Self::read`] told about, in the window.
    pub fn center_of(&self, id: Id) -> Option<(f32, f32)> {
        let [x, y, width, height] = self.steady.tree().area(id)?;
        Some((self.rect[0] + x + width / 2.0, self.rect[1] + y + height / 2.0))
    }

    /// Draws what changed, and puts it in the window.
    pub fn draw(&mut self, canvas: &mut dyn Canvas, corners: Corners) {
        if self.needs_drawing() {
            let (width, height) = self.size;
            self.pixels.resize(width as usize * height as usize * 4, 0);
            self.page.render(&mut self.pixels, width, height, self.scale);
            self.version += 1;
            self.is_stale = false;
        }
        let place = [self.rect[0] * self.scale, self.rect[1] * self.scale];
        let Self { surface: id, version, size, pixels, .. } = self;
        canvas.put(
            Picture { id: *id, version: *version, size: *size, pixels, changed: None },
            place,
            *size,
            corners,
        );
    }
}
