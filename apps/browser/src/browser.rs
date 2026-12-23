//! The browser itself, independent of the window it is shown in.

use crate::title_bar::TitleBar;
use crate::toolbar;
use spook_engine::{Page, Waker, parse_address};
use std::time::Duration;

/// Space around the pane that holds the page, and the radius of its corners.
pub const MARGIN: f32 = 8.0;
pub const RADIUS: f32 = 11.0;
/// The strip at the top of the pane with the address and controls.
pub const HEADER_HEIGHT: f32 = 42.0;
const BORDER: f32 = 1.0;

pub struct Browser {
    pub tabs: Vec<Page>,
    pub active: usize,
    /// What is in the address bar, while it has focus.
    pub editing: Option<Edit>,
    /// The control under the cursor.
    pub hovered: Option<Command>,
    /// Everything but the page, as HTML and as the pixels it was last drawn to.
    toolbar: Page,
    toolbar_html: String,
    toolbar_pixels: Vec<u8>,
    toolbar_scale: f32,
    title_bar: TitleBar,
    size: (f32, f32),
    page_pixels: Vec<u8>,
}

/// Text being edited, with the caret always at the end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    /// All of it is selected, so typing replaces it.
    pub selected: bool,
}

impl From<&str> for Edit {
    fn from(text: &str) -> Self {
        Self { text: text.to_owned(), selected: false }
    }
}

impl Edit {
    pub fn insert(&mut self, text: &str) {
        self.replace_selection();
        self.text.extend(text.chars().filter(|c| !c.is_control()));
    }

    pub fn backspace(&mut self) {
        if !self.replace_selection() {
            self.text.pop();
        }
    }

    fn replace_selection(&mut self) -> bool {
        if self.selected {
            self.text.clear();
        }
        std::mem::take(&mut self.selected)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    NewTab,
    CloseTab(usize),
    SelectTab(usize),
    Back,
    Forward,
    Reload,
    Stop,
    EditAddress,
}

impl Browser {
    pub fn new(waker: Waker) -> Self {
        let mut first = Page::new(800.0, 600.0);
        first.set_waker(waker);
        first.load_html(&toolbar::new_tab(), None);
        Self {
            toolbar: first.sibling(),
            tabs: vec![first],
            active: 0,
            editing: None,
            hovered: None,
            toolbar_html: String::new(),
            toolbar_pixels: Vec::new(),
            toolbar_scale: 0.0,
            title_bar: TitleBar::default(),
            size: (800.0, 600.0),
            page_pixels: Vec::new(),
        }
    }

    pub fn page(&mut self) -> &mut Page {
        &mut self.tabs[self.active]
    }

    /// The window's size in logical pixels.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    pub fn title_bar(&self) -> TitleBar {
        self.title_bar
    }

    pub fn resize(&mut self, width: f32, height: f32, title_bar: TitleBar) {
        self.size = (width, height);
        self.title_bar = title_bar;
        self.toolbar.resize(width, height);
        let [_, _, width, height] = self.page_area();
        for tab in &mut self.tabs {
            tab.resize(width, height);
        }
    }

    fn pane(&self) -> [f32; 4] {
        let top = self.title_bar.height;
        [MARGIN, top, (self.size.0 - 2.0 * MARGIN).max(1.0), (self.size.1 - top - MARGIN).max(1.0)]
    }

    fn page_area(&self) -> [f32; 4] {
        let [x, y, width, height] = self.pane();
        let top = BORDER + HEADER_HEIGHT;
        [x + BORDER, y + top, (width - 2.0 * BORDER).max(1.0), (height - top - BORDER).max(1.0)]
    }

    /// Converts a point in the window to one in the page, if it is over it.
    fn to_page(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let [left, top, width, height] = self.page_area();
        let (x, y) = (x - left, y - top);
        (x >= 0.0 && y >= 0.0 && x < width && y < height).then_some((x, y))
    }

    pub fn poll(&mut self) -> bool {
        self.tabs.iter_mut().fold(false, |changed, tab| tab.poll() | changed)
    }

    /// Returns true if that closed the last tab.
    pub fn run(&mut self, command: Command) -> bool {
        self.editing = None;
        match command {
            Command::NewTab => {
                let mut page = self.page().sibling();
                page.load_html(&toolbar::new_tab(), None);
                self.tabs.push(page);
                self.active = self.tabs.len() - 1;
                self.editing = Some(Edit::default());
            }
            Command::CloseTab(index) if index < self.tabs.len() => {
                if self.tabs.len() == 1 {
                    return true;
                }
                self.tabs.remove(index);
                if index < self.active || self.active == self.tabs.len() {
                    self.active -= 1;
                }
            }
            Command::SelectTab(index) if index < self.tabs.len() => self.active = index,
            Command::CloseTab(_) | Command::SelectTab(_) => {}
            Command::Back => self.page().go_back(),
            Command::Forward => self.page().go_forward(),
            Command::Reload => self.page().reload(),
            Command::Stop => self.page().stop(),
            Command::EditAddress => {
                let text = self.page().url().map(ToString::to_string).unwrap_or_default();
                self.editing = Some(Edit { selected: !text.is_empty(), text });
            }
        }
        false
    }

    /// Goes to what was typed in the address bar.
    pub fn submit_address(&mut self) {
        if let Some(url) = self.editing.as_ref().and_then(|edit| parse_address(&edit.text)) {
            self.editing = None;
            self.page().navigate(url);
        }
    }

    /// Handles a click, returning a command if it was on a control.
    pub fn click(&mut self, x: f32, y: f32) -> Option<Command> {
        let Some((x, y)) = self.to_page(x, y) else { return self.control_at(x, y) };
        self.editing = None;
        self.page().click(x, y);
        None
    }

    pub fn control_at(&mut self, x: f32, y: f32) -> Option<Command> {
        toolbar::command(&self.toolbar.element_id_at(x, y)?)
    }

    /// Whether dragging from here should move the window.
    pub fn is_handle(&mut self, x: f32, y: f32) -> bool {
        y < self.title_bar.height && self.control_at(x, y).is_none()
    }

    /// Notes where the cursor is. Returns whether that changes how the window
    /// looks, and whether there is something to click.
    pub fn hover(&mut self, x: f32, y: f32) -> (bool, bool) {
        let (hovered, link) = match self.to_page(x, y) {
            Some((x, y)) => (None, self.page().link_at(x, y).is_some()),
            None => (self.control_at(x, y), false),
        };
        let changed = std::mem::replace(&mut self.hovered, hovered) != hovered;
        (changed, link || hovered.is_some())
    }

    /// Draws the window as tightly packed RGBA.
    pub fn draw(&mut self, pixels: &mut [u8], width: u32, height: u32, scale: f32) {
        let html = toolbar::html(self);
        let resized = self.toolbar_pixels.len() != pixels.len() || self.toolbar_scale != scale;
        if resized || html != self.toolbar_html {
            self.toolbar.load_html(&html, None);
            self.toolbar_html = html;
            self.toolbar_scale = scale;
            self.toolbar_pixels.resize(pixels.len(), 0);
            // Only the controls at the top change while the size stays the same.
            let controls = ((self.title_bar.height + BORDER + HEADER_HEIGHT) * scale).ceil() as u32;
            let rows = if resized { height } else { controls.min(height) };
            let pane = self.pane().map(|n| n * scale);
            let target = &mut self.toolbar_pixels[..rows as usize * width as usize * 4];
            self.toolbar.render(target, width, rows, scale);
            draw_shadow(target, width as usize, pane, RADIUS * scale, scale);
        }
        pixels.copy_from_slice(&self.toolbar_pixels);

        let [left, top, right, bottom] = {
            let [x, y, w, h] = self.page_area();
            [x, y, x + w, y + h].map(|n| (n * scale).round() as u32)
        };
        let (right, bottom) = (right.min(width), bottom.min(height));
        if right <= left || bottom <= top {
            return;
        }
        let (w, h) = (right - left, bottom - top);
        let mut page_pixels = std::mem::take(&mut self.page_pixels);
        page_pixels.resize(w as usize * h as usize * 4, 0);
        if self.page().render(&mut page_pixels, w, h, scale) {
            let row_length = w as usize * 4;
            // The header is above, so only the bottom corners are round.
            let radius = (RADIUS - BORDER) * scale;
            let shape = [0.0, -radius, w as f32, h as f32 + radius];
            for (y, row) in page_pixels.chunks_exact(row_length).enumerate() {
                let start = ((top as usize + y) * width as usize + left as usize) * 4;
                let target = &mut pixels[start..start + row_length];
                if ((h as usize - y) as f32) > radius {
                    target.copy_from_slice(row);
                    continue;
                }
                let colors = target.as_chunks_mut::<4>().0.iter_mut().zip(row.as_chunks::<4>().0);
                for (x, (to, from)) in colors.enumerate() {
                    let distance = distance([x as f32 + 0.5, y as f32 + 0.5], shape, radius);
                    blend(to, *from, (0.5 - distance).clamp(0.0, 1.0));
                }
            }
        }
        self.page_pixels = page_pixels;
        if let Some((_, elapsed)) = self.page().loading() {
            draw_progress(pixels, width as usize, [left, top, right], elapsed, scale);
        }
    }
}

/// A line along the top of the page. How much is left to load is unknown, so it
/// slows down as it goes and never reaches the end.
fn draw_progress(
    pixels: &mut [u8],
    width: usize,
    [left, top, right]: [u32; 3],
    elapsed: Duration,
    scale: f32,
) {
    let done = 1.0 - 0.9 * (-elapsed.as_secs_f32() / 1.5).exp();
    let end = left as usize + ((right - left) as f32 * done) as usize;
    let thickness = (2.0 * scale).round() as usize;
    for row in pixels.chunks_exact_mut(width * 4).skip(top as usize).take(thickness) {
        row[left as usize * 4..end * 4].as_chunks_mut::<4>().0.fill([124, 92, 255, 255]);
    }
}

/// How far a point is outside a rounded `[x, y, width, height]`; negative
/// inside.
fn distance([px, py]: [f32; 2], [x, y, width, height]: [f32; 4], radius: f32) -> f32 {
    let dx = (px - x - width / 2.0).abs() - width / 2.0 + radius;
    let dy = (py - y - height / 2.0).abs() - height / 2.0 + radius;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn blend(to: &mut [u8; 4], from: [u8; 4], amount: f32) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = (f32::from(from) * amount + f32::from(*to) * (1.0 - amount)).round() as u8;
    }
}

/// Darkens the pixels around `pane` a little, as if it floated.
fn draw_shadow(pixels: &mut [u8], width: usize, pane: [f32; 4], radius: f32, scale: f32) {
    const STRENGTH: f32 = 0.055;
    let reach = 7.0 * scale;
    let [x, y, w, h] = pane;
    let first = (y - reach).max(0.0) as usize;
    for (row_index, row) in pixels.chunks_exact_mut(width * 4).enumerate().skip(first) {
        let py = row_index as f32 + 0.5;
        // Rows through the middle of the pane only have shadow at the sides.
        let beside = py > y + radius && py < y + h - radius;
        let (skip_from, skip_to) = if beside { (x.ceil(), (x + w).floor()) } else { (0.0, 0.0) };
        for (column, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let px = column as f32 + 0.5;
            if px > skip_from && px < skip_to {
                continue;
            }
            let distance = distance([px, py - 1.0 * scale], pane, radius);
            // The part of the shadow under the pane is never seen.
            if distance < reach && self::distance([px, py], pane, radius) >= 0.0 {
                let fade = 1.0 - distance.max(0.0) / reach;
                blend(pixel, [0, 0, 0, 255], STRENGTH * fade * fade);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn browser() -> Browser {
        let mut browser = Browser::new(Arc::new(|| {}));
        browser.resize(900.0, 600.0, TitleBar { height: 44.0, inset: 90.0 });
        browser.draw(&mut vec![0; 900 * 600 * 4], 900, 600, 1.0);
        browser
    }

    /// Scans the toolbar for a control, as the layout decides where it is.
    fn click_on(browser: &mut Browser, command: Command) {
        browser.draw(&mut vec![0; 900 * 600 * 4], 900, 600, 1.0);
        let points = (0..84).step_by(4).flat_map(|y| (0..900).step_by(4).map(move |x| (x, y)));
        for (x, y) in points {
            if browser.click(x as f32, y as f32) == Some(command) {
                browser.run(command);
                return;
            }
        }
        panic!("{command:?} is not in the toolbar");
    }

    #[test]
    fn tabs_open_switch_and_close_from_the_toolbar() {
        let mut browser = browser();
        click_on(&mut browser, Command::NewTab);
        assert_eq!((browser.tabs.len(), browser.active), (2, 1));
        assert_eq!(browser.editing, Some(Edit::default()));
        click_on(&mut browser, Command::SelectTab(0));
        assert_eq!(browser.active, 0);
        click_on(&mut browser, Command::CloseTab(0));
        assert_eq!((browser.tabs.len(), browser.active), (1, 0));
        assert!(browser.run(Command::CloseTab(0)));
    }

    #[test]
    fn page_titles_cannot_inject_controls() {
        let mut browser = browser();
        browser.page().load_html("<title>&lt;b id=new&gt;\"x</title>", None);
        assert!(!toolbar::html(&browser).contains("<b id=new"));
    }

    /// `cargo test -p spook-browser -- --ignored` writes the window's raw RGBA
    /// pixels, 1800 by 1200, to the path in SPOOK_WINDOW.
    #[test]
    #[ignore = "writes a file for people to look at"]
    fn picture() {
        let mut browser = browser();
        browser.run(Command::NewTab);
        browser.run(Command::NewTab);
        browser.editing = Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html").into());
        browser.submit_address();
        browser.page().wait();
        browser.run(Command::NewTab);
        browser.run(Command::SelectTab(if std::env::var("SPOOK_NEW").is_ok() { 3 } else { 2 }));
        if std::env::var("SPOOK_EDIT").is_ok() {
            browser.run(Command::EditAddress);
        }
        let mut pixels = vec![0; 1800 * 1200 * 4];
        browser.draw(&mut pixels, 1800, 1200, 2.0);
        std::fs::write(std::env::var("SPOOK_WINDOW").unwrap(), pixels).unwrap();
    }

    /// `cargo test --release -p spook-browser -- --ignored --nocapture timing`
    #[test]
    #[ignore = "prints timings"]
    fn timing() {
        let mut browser = browser();
        let html = "<p>Some <a href=x>text</a> that fills the page and goes on for a while.".repeat(400);
        browser.page().load_html(&html, None);
        let mut pixels = vec![0; 1800 * 1200 * 4];
        let mut time = |name: &str, step: &dyn Fn(&mut Browser, usize)| {
            let mut times: Vec<_> = (0..40)
                .map(|n| {
                    let start = std::time::Instant::now();
                    step(&mut browser, n);
                    browser.draw(&mut pixels, 1800, 1200, 2.0);
                    start.elapsed()
                })
                .collect();
            times.sort();
            println!("{name}: median {:.2?}, slowest {:.2?}", times[20], times[39]);
        };
        time("nothing changed", &|_, _| ());
        time("scroll", &|b, n| _ = b.page().scroll_by(n as f32));
        time("hover", &|b, n| b.hovered = (n % 2 == 0).then_some(Command::NewTab));
        time("resize", &|b, n| {
            b.resize(900.0, 600.0 + (n % 2) as f32, TitleBar { height: 44.0, inset: 90.0 })
        });
    }

    #[test]
    fn typed_addresses_navigate() {
        let mut browser = browser();
        browser.editing = Some("not an address".into());
        browser.submit_address();
        assert!(browser.editing.is_some());
        browser.editing = Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html").into());
        browser.submit_address();
        browser.page().wait();
        assert_eq!(browser.page().title(), "Hello from Spook");

        // Focusing the field selects the address, so typing replaces it.
        click_on(&mut browser, Command::EditAddress);
        let edit = browser.editing.as_mut().unwrap();
        assert!(edit.selected && edit.text.ends_with("welcome.html"));
        edit.insert("ab\n");
        edit.backspace();
        assert_eq!(*edit, "a".into());
    }
}
