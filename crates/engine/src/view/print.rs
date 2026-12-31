//! Draws a document on pages: <https://drafts.csswg.org/css-page-3/>

use super::View;
use crate::deck::Decks;
use crate::images::Image;
use crate::paint;
use crate::scroll::Tree;
use spook_css::page::PageFacts;
use spook_css::{ComputedStyle, PageStyle, Size, Viewport};
use spook_graphics::{DisplayItem, DisplayList};
use spook_layout::margins::{PageCounters, layout_margins};
use spook_layout::pages::{layout_pages, page_box};
use spook_layout::{FlowPicture, Input, Picture, Rect, Sources};
use spook_text::TextShaper;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// How often to start over because the first page is not as large as expected.
const MAX_TRIES: usize = 3;

/// A printed page.
pub struct Sheet {
    /// In CSS pixels.
    pub size: [f32; 2],
    pub list: Arc<DisplayList>,
}

/// What pages can differ in: whether they are the first one, on the left and
/// blank, and their name.
type Look = (bool, bool, bool, Option<String>);

/// What the pages of a document look like.
struct Looks<'a> {
    view: &'a View,
    root: Rc<ComputedStyle>,
    paper: [f32; 2],
    viewport: Viewport,
    known: RefCell<HashMap<Look, Rc<PageStyle>>>,
}

impl Looks<'_> {
    fn of(&self, page: PageFacts) -> Rc<PageStyle> {
        let look = (page.index == 0, page.is_left(), page.is_blank, page.name.map(str::to_owned));
        let fresh = || {
            let engine = self.view.sheets.borrow_mut().engine(self.view.root);
            let units = |font: &_, unit| self.view.fonts.unit(font, unit);
            engine.page_style(page, &self.root, self.paper, self.viewport, &units).into()
        };
        self.known.borrow_mut().entry(look).or_insert_with(fresh).clone()
    }
}

/// Where things are on a page.
struct Areas {
    /// Of the paper. A page that says how large its box is does not need more.
    size: [f32; 2],
    /// Where the borders are.
    outer: Rect,
    content: Rect,
    /// The content with the padding around it, from its corner.
    canvas: Rect,
}

/// <https://drafts.csswg.org/css-page-3/#page-model>
fn areas(page: &PageStyle) -> Areas {
    let style = &page.style;
    let (border, padding, margin) = (&style.border_width, &style.padding, &style.margin);
    // The start of the box, its length without margins, and that of the paper.
    let axis = |length: f32, own: &Size, [before, after]: [&Size; 2], inset: f32| {
        let margins = [before, after].map(|margin| margin.resolve(length));
        let [first, last] = margins.map(|margin| margin.unwrap_or(0.0));
        let Some(own) = own.resolve(length) else {
            return (first, (length - first - last).max(inset), length);
        };
        let own = if style.border_box { own.max(inset) } else { own + inset };
        let spare = length - own;
        let first = match margins {
            [None, None] => spare / 2.0,
            [None, Some(last)] => spare - last,
            [Some(first), None] => first,
            [Some(first), Some(last)] => return (first, own, (first + own + last).max(1.0)),
        };
        (first, own, length)
    };
    let [across, down] = page.size;
    let left = border.left + padding.left.resolve_size(across);
    let right = border.right + padding.right.resolve_size(across);
    let top = border.top + padding.top.resolve_size(down);
    let bottom = border.bottom + padding.bottom.resolve_size(down);
    let (x, width, paper_width) = axis(across, &style.width, [&margin.left, &margin.right], left + right);
    let (y, height, paper_height) = axis(down, &style.height, [&margin.top, &margin.bottom], top + bottom);
    let content = Rect {
        x: x + left,
        y: y + top,
        width: (width - left - right).max(1.0),
        height: (height - top - bottom).max(1.0),
    };
    let [before, above] = [left - border.left, top - border.top];
    let canvas = Rect {
        x: -before,
        y: -above,
        width: width - border.left - border.right,
        height: height - border.top - border.bottom,
    };
    Areas { canvas, size: [paper_width, paper_height], outer: Rect { x, y, width, height }, content }
}

impl View {
    /// Has animations stop following how far the page is scrolled while it is
    /// on paper, or go on with that afterwards.
    pub fn follow_paper(&self) {
        self.sample(true);
    }

    fn looks_of_pages(&self, paper: [f32; 2]) -> Option<Looks<'_>> {
        self.update_styles();
        let document = self.document.borrow();
        let root = document.children(self.root).find(|node| document.element(*node).is_some())?;
        let root = self.styles.borrow().map().get(&root)?.clone();
        // Units in the rules for pages cannot depend on those.
        let viewport = Viewport { width: paper[0], height: paper[1], ..self.viewport.get() };
        Some(Looks { view: self, root, paper, viewport, known: RefCell::default() })
    }

    /// The size of the area for content on the first page, which is what media
    /// queries and units ask about.
    pub fn print_viewport(&self, paper: [f32; 2]) -> Viewport {
        let screen = self.viewport.get();
        let [width, height] = match self.looks_of_pages(paper) {
            Some(looks) => {
                let area = areas(&looks.of(PageFacts::default())).content;
                [area.width, area.height]
            }
            None => paper,
        };
        Viewport { width, height, ..screen }
    }

    /// Draws all pages. The viewport has to be the one for that, and `paper` is
    /// the size of pages that do not have another one.
    pub fn print(&self, paper: [f32; 2]) -> Vec<Sheet> {
        let before = self.viewport.get();
        for last in (0..MAX_TRIES).map(|index| index + 1 == MAX_TRIES) {
            if let Ok(sheets) = self.print_once(paper, last) {
                self.viewport.set(before);
                return sheets;
            }
        }
        self.viewport.set(before);
        Vec::new()
    }

    /// Changes the viewport and draws nothing if the first page turns out to
    /// have another size, unless this is the last time.
    fn print_once(&self, paper: [f32; 2], is_last: bool) -> Result<Vec<Sheet>, ()> {
        let Some(looks) = self.looks_of_pages(paper) else {
            return Ok(vec![Sheet { size: paper, list: Arc::default() }]);
        };
        let viewport = self.viewport.get();
        let document = &*self.document.borrow();
        self.web_fonts.borrow().activate();
        let sheets = self.with_scene(document, |scene, find| {
            let pictures = |picture: Picture| find(picture).as_ref().map(Image::natural_size);
            let foreign = |node, size| scene.foreign(node, size);
            let draw = |picture: &FlowPicture| crate::backgrounds::opacity(picture, find, &self.fonts);
            let sources =
                Sources { shaper: &*self.fonts, pictures: &pictures, foreign: &foreign, draw: &draw };
            let size = |page: PageFacts| {
                let area = areas(&looks.of(page)).content;
                [area.width, area.height]
            };
            let (styles, counters) = (self.styles.borrow(), self.counter_styles.borrow());
            let input = Input {
                scrolls: None,
                document,
                root: self.root,
                styles: styles.map(),
                counter_styles: &counters,
                viewport,
                sources,
            };
            let pages = layout_pages(&input, &size);
            let starts_left = looks.root.starts_left();
            let facts = |index: usize| {
                let page = &pages[index];
                PageFacts { index, name: page.name.as_deref(), is_blank: page.is_blank, starts_left }
            };
            let [width, height] = size(facts(0));
            if !is_last && (width, height) != (viewport.width, viewport.height) {
                self.viewport.set(Viewport { width, height, ..viewport });
                return Err(());
            }
            let first = pages[0].tree.root.as_ref();
            if first.is_none() {
                return Ok(vec![(paper, Vec::new(), Vec::new(), Arc::default(), Vec::new())]);
            }
            let canvas = first.and_then(|root| paint::canvas_source(document, root));
            let mut sheets = Vec::with_capacity(pages.len());
            let mut counters = PageCounters::new(&looks.root, pages.len());
            for (index, page) in pages.iter().enumerate() {
                let look = looks.of(facts(index));
                let Areas { size: paper, outer, content: area, canvas: canvas_area } = areas(&look);
                let mut items = Vec::new();
                let mut open = Vec::new();
                let mut push = |item: DisplayItem, items: &mut Vec<DisplayItem>| {
                    items.push(item.clone());
                    open.push(item);
                };
                let [across, down] = paper;
                let size = match look.turns {
                    0 => paper,
                    turns => {
                        let transform = match turns {
                            1 => [0.0, 1.0, -1.0, 0.0, down, 0.0],
                            _ => [0.0, -1.0, 1.0, 0.0, 0.0, across],
                        };
                        push(DisplayItem::PushTransform(transform), &mut items);
                        [down, across]
                    }
                };
                let own_box = page_box(&look.style, outer);
                counters.turn_to(&look.style);
                let in_margins = layout_margins(&input, &look, &counters, outer, paper);
                // Only what turns the paper is open yet.
                let mut above = items.clone();
                let turns = above.len();
                let paint =
                    |tree, paper: paint::Paper, [width, height]: [f32; 2], items: &mut Vec<DisplayItem>| {
                        let viewport = Viewport { width, height, ..viewport };
                        let movers = Tree::new(document, tree, viewport);
                        movers.place([0.0; 2], &mut Default::default());
                        let decks = Decks::default();
                        let source = paint::Source {
                            decks: &decks,
                            tree,
                            movers: &movers,
                            finds: None,
                            selected: None,
                            turning: None,
                            paper: Some(paper),
                            loaded: Default::default(),
                            old: None,
                            touched: None,
                        };
                        let painting = paint::paint(document, source, viewport, find, &self.fonts, scene);
                        if !painting.is_clear {
                            let Rect { x, y, width, height } = paper.area;
                            let rect = [x, y, width, height];
                            let (radii, color) = (Default::default(), painting.background);
                            items.push(DisplayItem::Rect { rect, radii, color });
                        }
                        painting.list
                    };
                let all = Rect { x: 0.0, y: 0.0, width: across, height: down };
                let own = paint(&own_box, paint::Paper { canvas: None, area: all }, paper, &mut items);
                items.extend_from_slice(&own.items);
                for own in &in_margins {
                    let paper_area = paint::Paper { canvas: None, area: all };
                    let list = if own.z_index < 0 { &mut items } else { &mut above };
                    // Whatever is behind it shows.
                    let own = paint(&own.tree, paper_area, paper, &mut Vec::new());
                    list.extend_from_slice(&own.items);
                }
                above.extend((0..turns).map(|_| DisplayItem::Pop));
                push(DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, area.x, area.y]), &mut items);
                // Nothing goes into the margins.
                let rect = [canvas_area.x, canvas_area.y, canvas_area.width, canvas_area.height];
                push(DisplayItem::PushClip { rect, radii: Default::default() }, &mut items);
                let content = paint(
                    &page.tree,
                    paint::Paper { canvas, area: canvas_area },
                    [area.width, area.height],
                    &mut items,
                );
                sheets.push((size, items, open, content, above));
            }
            Ok(sheets)
        });
        // Text says which fonts it needs.
        self.web_fonts.borrow_mut().start();
        let sheets = sheets?;
        // Documents inside of this one need the pictures as well.
        let whole = sheets.into_iter().map(|(size, mut items, mut open, content, above)| {
            // Nothing scrolls, so nothing has to stay where it is either.
            self.draw_list(&content, Some([0.0; 2]), &mut items, &mut open);
            items.extend(open.iter().map(|_| DisplayItem::Pop));
            items.extend(above);
            let mut list = DisplayList::default();
            list.items = items;
            list.finish();
            Sheet { size, list: list.into() }
        });
        Ok(whole.collect())
    }
}
