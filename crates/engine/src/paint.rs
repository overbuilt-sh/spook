//! Turns fragments into a display list, back to front.
//!
//! Painting order: <https://drafts.csswg.org/css2/zindex.html>. Boxes with
//! `z-index` and the like are painted as a unit. Within one, the blocks of a
//! page come first, then their text, then whatever is positioned.

use crate::hits::{Clip, HitMap, Space};
use crate::images::Image;
use spook_css::{Color, Display, Float, Position};
use spook_dom::Document;
use spook_graphics::{DisplayItem, DisplayList};
use spook_layout::{Fragment, FragmentContent, LayoutTree, Picture, Rect};
use std::collections::HashMap;

/// Finds a picture, if it has loaded.
pub type Pictures<'a> = &'a dyn Fn(Picture) -> Option<Image>;

pub struct Painting {
    /// What shows where nothing is painted.
    pub background: Color,
    pub list: DisplayList,
    pub hits: HitMap,
}

pub fn paint(document: &Document, tree: &LayoutTree, pictures: Pictures) -> Painting {
    let list = DisplayList::default();
    let Some(root) = &tree.root else {
        return Painting { background: Color::WHITE, list, hits: HitMap::default() };
    };
    // The canvas takes its background from <html>, or else from <body>.
    // https://drafts.csswg.org/css-backgrounds/#body-background
    let is_body = |f: &&Fragment| f.node.and_then(|n| document.element(n)).is_some_and(|e| e.name == "body");
    let source = Some(root)
        .filter(|f| f.style.background_color.a > 0)
        .or_else(|| root.children.iter().find(is_body).filter(|f| f.style.background_color.a > 0));
    let mut painter = Painter {
        document,
        pictures,
        canvas: source,
        list,
        hits: HitMap::default(),
        clip_of: HashMap::new(),
        pushed: Vec::new(),
        kept: 0,
        space: None,
        has_floats: false,
    };
    painter.stacking_context(Placed { fragment: root, x: 0.0, y: 0.0, around: Around::default() });
    let Painter { list, hits, .. } = painter;
    Painting { background: source.map_or(Color::WHITE, |f| f.style.background_color), list, hits }
}

/// The clips that apply to content, by how it is positioned.
#[derive(Clone, Copy, Default)]
struct Around {
    flow: Option<u32>,
    absolute: Option<u32>,
    fixed: Option<u32>,
    /// Whether something other than the window contains fixed boxes.
    holds_fixed: bool,
}

/// A fragment and where its parent is.
#[derive(Clone, Copy)]
struct Placed<'a> {
    fragment: &'a Fragment,
    x: f32,
    y: f32,
    around: Around,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Block,
    /// Text and inline boxes.
    Inline,
    /// Painted as a unit, at the time of the text around it.
    Atomic,
    /// The same, but before any text.
    Float,
    /// Painted after everything else, or before it.
    Layer,
}

fn kind(fragment: &Fragment) -> Kind {
    let style = &fragment.style;
    match (&fragment.content, style.display) {
        (FragmentContent::Text { .. }, _) => Kind::Inline,
        _ if style.position != Position::Static || style.is_stacking_context() => Kind::Layer,
        _ if style.is_item => Kind::Atomic,
        _ if style.float != Float::None => Kind::Float,
        (_, Display::Inline) => Kind::Inline,
        (_, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid) => Kind::Atomic,
        _ => Kind::Block,
    }
}

struct Painter<'a> {
    document: &'a Document,
    pictures: Pictures<'a>,
    /// The element whose background covers the whole canvas instead.
    canvas: Option<&'a Fragment>,
    list: DisplayList,
    hits: HitMap,
    /// Clips made so far, by the address of their fragment.
    clip_of: HashMap<(*const Fragment, bool), u32>,
    /// Clips in effect at the end of the display list. The first `kept` are
    /// outside of the current group and cannot be undone within it.
    pushed: Vec<u32>,
    kept: usize,
    space: Option<u32>,
    /// Whether any float was found so far.
    has_floats: bool,
}

impl<'a> Painter<'a> {
    /// The children of a fragment, ready to paint.
    fn children(&mut self, parent: Placed<'a>) -> impl Iterator<Item = Placed<'a>> + use<'a> {
        let Placed { fragment, x, y, mut around } = parent;
        if let Some(clip) = fragment.clip() {
            around.flow =
                Some(self.clip(fragment, false, around.flow, clip.rect.translate(x, y), clip.radii));
        }
        if matches!(fragment.content, FragmentContent::Box) && fragment.style.contains_absolute() {
            around.absolute = around.flow;
            if fragment.style.contains_fixed() {
                (around.fixed, around.holds_fixed) = (around.flow, true);
            }
        }
        let Rect { x, y, .. } = fragment.rect.translate(x, y);
        fragment.children.iter().map(move |child| Placed { fragment: child, x, y, around })
    }

    /// Works out which clips apply to an absolutely positioned box.
    fn position(&mut self, placed: &mut Placed<'a>) {
        let Placed { fragment, x, y, around } = placed;
        around.flow = match fragment.style.position {
            Position::Absolute => around.absolute,
            Position::Fixed => around.fixed,
            _ => return,
        };
        let Some(edges) = &fragment.style.clip else { return };
        let rect = fragment.rect.translate(*x, *y);
        let [top, right, bottom, left] = **edges;
        let (left, top) = (left.unwrap_or(0.0), top.unwrap_or(0.0));
        let area = Rect {
            x: rect.x + left,
            y: rect.y + top,
            width: (right.unwrap_or(rect.width) - left).max(0.0),
            height: (bottom.unwrap_or(rect.height) - top).max(0.0),
        };
        around.flow = Some(self.clip(fragment, true, around.flow, area, Default::default()));
    }

    /// Makes a clip for the content of a fragment, or for all of it. The same
    /// fragment always gets the same one.
    fn clip(
        &mut self,
        fragment: &Fragment,
        whole: bool,
        parent: Option<u32>,
        rect: Rect,
        radii: [[f32; 2]; 4],
    ) -> u32 {
        let (clips, space) = (&mut self.hits.clips, self.space);
        *self.clip_of.entry((std::ptr::from_ref(fragment), whole)).or_insert_with(|| {
            let rect = [rect.x, rect.y, rect.width, rect.height];
            clips.push(Clip { parent, rect, radii, space });
            clips.len() as u32 - 1
        })
    }

    /// Everything positioned that belongs to the stacking context of `placed`.
    fn layers(&mut self, placed: Placed<'a>, out: &mut Vec<Placed<'a>>) {
        for mut child in self.children(placed) {
            let kind = kind(child.fragment);
            let layer = kind == Kind::Layer;
            self.has_floats |= kind == Kind::Float;
            if layer {
                self.position(&mut child);
                out.push(child);
            }
            if !layer || !child.fragment.style.is_stacking_context() {
                self.layers(child, out);
            }
        }
    }

    fn stacking_context(&mut self, placed: Placed<'a>) {
        let style = &placed.fragment.style;
        self.use_clip(placed.around.flow);
        let start = self.list.items.len();
        let space = self.space;
        if style.position == Position::Fixed && !placed.around.holds_fixed {
            self.hits.spaces.push(Space::Fixed);
            self.space = Some(self.hits.spaces.len() as u32 - 1);
            self.list.items.push(DisplayItem::PushFixed);
        }
        if style.opacity < 1.0 {
            self.list.items.push(DisplayItem::PushOpacity(style.opacity));
        }
        let groups = self.list.items.len() - start;
        let kept = std::mem::replace(&mut self.kept, self.pushed.len());

        let mut layers = Vec::new();
        self.layers(placed, &mut layers);
        let z = |placed: &Placed| placed.fragment.style.z_index.unwrap_or(0);
        // The sort is stable, so equals stay in tree order.
        layers.sort_by_key(z);
        let below = layers.partition_point(|layer| z(layer) < 0);
        self.decorate(placed);
        self.paint_layers(&layers[..below]);
        self.blocks(placed);
        self.floats(placed);
        self.inlines(placed);
        self.paint_layers(&layers[below..]);

        self.pop_clips(self.kept);
        self.kept = kept;
        self.space = space;
        self.list.items.extend((0..groups).map(|_| DisplayItem::Pop));
    }

    fn paint_layers(&mut self, layers: &[Placed<'a>]) {
        for layer in layers {
            if layer.fragment.style.is_stacking_context() {
                self.stacking_context(*layer);
            } else {
                self.unit(*layer);
            }
        }
    }

    /// Paints a box like a stacking context, without the layers it leaves to
    /// the real one around it.
    fn unit(&mut self, placed: Placed<'a>) {
        self.decorate(placed);
        self.blocks(placed);
        self.floats(placed);
        self.inlines(placed);
    }

    /// The backgrounds and borders of blocks.
    fn blocks(&mut self, parent: Placed<'a>) {
        for child in self.children(parent) {
            if kind(child.fragment) == Kind::Block {
                self.decorate(child);
                self.blocks(child);
            }
        }
    }

    fn floats(&mut self, parent: Placed<'a>) {
        if !self.has_floats {
            return;
        }
        for child in self.children(parent) {
            match kind(child.fragment) {
                Kind::Block => self.floats(child),
                Kind::Float => self.unit(child),
                _ => {}
            }
        }
    }

    /// The text inside blocks, and what flows with it.
    fn inlines(&mut self, parent: Placed<'a>) {
        for child in self.children(parent) {
            match kind(child.fragment) {
                Kind::Block => self.inlines(child),
                Kind::Inline => {
                    self.decorate(child);
                    self.inlines(child);
                }
                Kind::Atomic => self.unit(child),
                Kind::Float | Kind::Layer => {}
            }
        }
    }

    fn pop_clips(&mut self, count: usize) {
        while self.pushed.len() > count {
            self.pushed.pop();
            self.list.items.push(DisplayItem::Pop);
        }
    }

    /// Makes sure that exactly `clip` and those around it are in effect.
    fn use_clip(&mut self, clip: Option<u32>) {
        if self.pushed.last().copied() == clip {
            return;
        }
        let around = |clip: &u32| self.hits.clips[*clip as usize].parent;
        let mut wanted: Vec<u32> = std::iter::successors(clip, around).collect();
        wanted.reverse();
        let common = self.pushed.iter().zip(&wanted).take_while(|(a, b)| a == b).count();
        self.pop_clips(common.max(self.kept));
        for clip in wanted.split_off(common) {
            if !self.pushed.contains(&clip) {
                let Clip { rect, radii, .. } = self.hits.clips[clip as usize];
                self.list.items.push(DisplayItem::PushClip { rect, radii });
                self.pushed.push(clip);
            }
        }
    }

    /// Draws what an element shows in place of its children.
    fn picture(&mut self, placed: Placed<'a>, content: Rect, address: Option<&str>) {
        let Placed { fragment, around, .. } = placed;
        let Some(node) = fragment.node else { return };
        let area = [content.x, content.y, content.width, content.height];
        self.use_clip(around.flow);
        let items = &mut self.list.items;
        if let Some(image) = (self.pictures)(address.map_or(Picture::Element(node), Picture::Address)) {
            image.draw(area, items);
        } else if self.document.element(node).is_some_and(|e| e.name == "svg") {
            let clip =
                fragment.clip().map(|_| DisplayItem::PushClip { rect: area, radii: Default::default() });
            let clips = usize::from(clip.is_some());
            items.extend(clip);
            spook_svg::render(self.document, node, area, fragment.style.color, items);
            items.extend((0..clips).map(|_| DisplayItem::Pop));
        }
    }

    /// Paints a box itself, without its children.
    fn decorate(&mut self, placed: Placed<'a>) {
        let Placed { fragment, x, y, around } = placed;
        let style = &fragment.style;
        if !style.visible {
            return;
        }
        let rect = fragment.rect.translate(x, y);
        let area = [rect.x, rect.y, rect.width, rect.height];
        if let Some(node) = fragment.node.filter(|_| style.pointer_events) {
            self.hits.add(area, node, around.flow, self.space);
        }
        match &fragment.content {
            FragmentContent::Box | FragmentContent::Replaced { .. } => {
                let radii = fragment.corner_radii();
                let shown = self.canvas.is_none_or(|canvas| !std::ptr::eq(canvas, fragment));
                if style.background_color.a > 0 && shown && rect.width > 0.0 && rect.height > 0.0 {
                    self.use_clip(around.flow);
                    self.list.items.push(DisplayItem::Rect {
                        rect: area,
                        radii,
                        color: style.background_color,
                    });
                }
                let (widths, colors, styles) = (fragment.border, style.border_color, style.border_style);
                let widths = [widths.top, widths.right, widths.bottom, widths.left];
                if widths.iter().any(|w| *w > 0.0) {
                    self.use_clip(around.flow);
                    self.list.items.push(DisplayItem::Border {
                        rect: area,
                        radii,
                        widths,
                        colors: [colors.top, colors.right, colors.bottom, colors.left],
                        styles: [styles.top, styles.right, styles.bottom, styles.left],
                    });
                }
                if let FragmentContent::Replaced { area, address } = &fragment.content {
                    self.picture(placed, area.translate(rect.x, rect.y), address.as_deref());
                }
            }
            FragmentContent::Text { shaped, metrics } => {
                self.use_clip(around.flow);
                let baseline = rect.y + metrics.ascent;
                let thickness = (style.font_size / 16.0).max(1.0);
                let mut line = |y: f32| {
                    let rect = [rect.x, y, rect.width, thickness];
                    let radii = Default::default();
                    self.list.items.push(DisplayItem::Rect { rect, radii, color: style.color });
                };
                if style.underline {
                    line(baseline + style.font_size * 0.1);
                }
                if style.line_through {
                    line(baseline - style.font_size * 0.28);
                }
                self.list.items.push(DisplayItem::Text {
                    shaped: shaped.clone(),
                    origin: [rect.x, baseline],
                    size: style.font_size,
                    color: style.color,
                });
            }
            FragmentContent::OutOfFlow(_) => {}
        }
    }
}
