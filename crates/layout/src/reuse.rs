//! What stays from one layout of a document to the next. Elements in which
//! nothing changed keep their boxes, and those know what was laid out for them.

use crate::boxes::BoxNode;
use crate::generated::Reads;
use crate::replaced::Natural;
use crate::{Picture, Pictures};
use spook_css::hash::FastSet;
use spook_css::{Changes, ComputedStyle, Display, FontRequest, PARTS, StyleMap, WritingMode};
use spook_dom::{Document, Namespace, NodeId, Selects};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The boxes of elements that are gone are looked for once in so many times.
const SWEEP: u32 = 64;

/// An element that has a picture, and the address if that is from its style, with
/// whether the picture turns the way that the camera says.
type Asked = (NodeId, Option<(Rc<str>, bool)>);

#[derive(Default)]
pub struct Boxes {
    /// By the index of an element. Most nodes are text, or in a line, and have
    /// none.
    made: Vec<Option<Box<Made>>>,
    /// Which pictures were asked for, by which element, and how large they were.
    pictures: RefCell<HashMap<Asked, Option<Natural>>>,
    /// Elements that need another box, with all around them. Only used while
    /// these are looked for.
    changed: FastSet<NodeId>,
    window: [f32; 2],
    rounds: u32,
    /// Whether letters of several elements could share a glyph so far. Then
    /// colors can decide how wide text is.
    pub(crate) shares_glyphs: bool,
    /// Whether this has boxes for what `content-visibility: hidden` skips.
    pub(crate) has_skipped: bool,
}

/// The box of an element, and what else it depends on.
pub struct Made {
    pub id: NodeId,
    pub style: Rc<ComputedStyle>,
    pub node: Rc<BoxNode>,
    /// The writing mode around it.
    pub writing: WritingMode,
    pub has_vertical: bool,
    /// Whether an `<svg>` in it has boxes.
    pub has_foreign: bool,
    /// How many elements with a box and without one it is in.
    pub depth: [usize; 2],
    /// Values of counters from outside.
    pub reads: Reads,
}

/// What changed since the last layout.
#[derive(Default)]
pub struct Pending {
    /// Whether nothing stays as it was.
    pub all: bool,
    /// Elements that need another box.
    pub nodes: FastSet<NodeId>,
    /// Whether boxes may be somewhere else, or only look different.
    pub moves: bool,
    /// Whether pictures loaded, which may give them another size.
    pub pictures: bool,
    /// Elements that left the flow or came into it.
    pub strayed: Vec<NodeId>,
}

impl Pending {
    pub fn add(&mut self, document: &Document, changes: &Changes, styles: &StyleMap) {
        self.all |= changes.all;
        let is_svg = |id| document.element(id).is_some_and(|e| e.namespace == Namespace::Svg);
        let mut selects = Selects::default();
        for (id, old) in &changes.styles {
            let is_shown = |style: &&ComputedStyle| style.display != Display::None;
            let old = old.as_deref().filter(is_shown);
            let new = styles.get(id).map(|style| &**style).filter(is_shown);
            if old.is_none() && new.is_none() && !is_svg(*id) {
                continue;
            }
            self.insert(document, *id);
            if old.zip(new).is_some_and(|(old, new)| old.position.leaves_flow() != new.position.leaves_flow())
            {
                self.strayed.push(*id);
            }
            self.moves = self.moves || !old.zip(new).is_some_and(|(old, new)| old.takes_same_room(new));
        }
        for id in changes.children.iter().chain(&changes.elements) {
            // Those without a style, like shadow roots, may still show something.
            let mut is_shown = styles.get(id).is_none_or(|style| style.display != Display::None);
            // A control says which option is selected, wherever that is in it.
            // Others may use what is in a picture that does not show.
            let mut around = document.parent(*id);
            while let Some(select) = around.and_then(|around| selects.around(document, around)) {
                is_shown = true;
                if !self.nodes.insert(select) {
                    break;
                }
                around = document.parent(select);
            }
            if is_shown || is_svg(*id) {
                self.insert(document, *id);
            }
            self.moves |= is_shown;
        }
        self.moves |= self.all;
    }

    /// Adds elements that only look turned so far, but whose boxes do not know.
    pub fn add_turned(&mut self, document: &Document, nodes: impl IntoIterator<Item = NodeId>) {
        for id in nodes {
            self.insert(document, id);
            self.moves = true;
        }
    }

    /// Adds all that has text in one of the fonts for which `is_other` holds.
    pub fn add_fonts(
        &mut self,
        document: &Document,
        styles: &StyleMap,
        is_other: &dyn Fn(&FontRequest) -> bool,
    ) {
        let mut known: HashMap<_, bool> = HashMap::new();
        let mut is_other = |style: &ComputedStyle| {
            let look = (style.font_weight as u16, style.font_style, style.font_stretch as u16);
            // The styles keep these lists where they are.
            let families = Rc::as_ptr(&style.font_family).cast::<()>();
            *known.entry((families, look)).or_insert_with(|| is_other(&style.font()))
        };
        for (id, style) in styles.iter() {
            let parts = style.parts.as_deref();
            let mut parts = PARTS.iter().filter_map(|part| parts?.get(*part));
            if is_other(style) || parts.any(|part| is_other(part)) {
                self.insert(document, id);
                self.moves = true;
            }
        }
    }

    /// Also what is around the element now, as it may be somewhere else before
    /// the next layout.
    fn insert(&mut self, document: &Document, id: NodeId) {
        self.nodes.insert(id);
        self.nodes.extend(document.flat_parent(id));
    }

    /// Whether nothing looks different.
    pub fn is_empty(&self) -> bool {
        !self.pictures && self.is_only_pictures()
    }

    /// Whether at most pictures loaded.
    pub fn is_only_pictures(&self) -> bool {
        !self.all && !self.moves && self.nodes.is_empty()
    }
}

impl Boxes {
    /// Those that also have what `content-visibility: hidden` skips.
    pub fn with_skipped() -> Self {
        Self { has_skipped: true, ..Self::default() }
    }

    /// Whether text can get another width as only its color changes.
    pub fn shares_glyphs(&self) -> bool {
        self.shares_glyphs
    }

    /// Whether some picture has another size than in the last layout.
    pub fn is_picture_resized(&self, styles: &StyleMap, pictures: Pictures) -> bool {
        self.pictures.borrow().iter().any(|((id, address), size)| {
            styles.get(id).is_some() && size_of(pictures, *id, address.as_ref()) != *size
        })
    }

    /// Gets ready for another layout.
    pub(crate) fn begin(
        &mut self,
        document: &Document,
        styles: &StyleMap,
        pending: &Pending,
        pictures: Pictures,
        window: [f32; 2],
    ) {
        self.changed.clear();
        let is_resized = std::mem::replace(&mut self.window, window) != window;
        if pending.all {
            self.made.clear();
            self.shares_glyphs = false;
            return self.pictures.get_mut().clear();
        }
        if is_resized {
            // Lengths in attributes of formulas may depend on the window.
            let is_formula = |id| document.element(id).is_some_and(|e| e.namespace == Namespace::MathMl);
            let made = self.made.iter().flatten().map(|made| made.id);
            for id in made.filter(|id| is_formula(*id)).collect::<Vec<_>>() {
                self.forget(document, id);
            }
        }
        pending.nodes.iter().for_each(|id| self.forget(document, *id));
        if pending.pictures {
            let mut other = Vec::new();
            self.pictures.get_mut().retain(|(id, address), size| {
                let is_there = styles.get(id).is_some();
                if is_there && size_of(pictures, *id, address.as_ref()) != *size {
                    other.push(*id);
                }
                is_there
            });
            other.into_iter().for_each(|id| self.forget(document, id));
        }
        self.rounds += 1;
        if self.rounds.is_multiple_of(SWEEP) {
            for made in &mut self.made {
                made.take_if(|made| styles.get(&made.id).is_none());
            }
        }
    }

    /// Forgets the box of an element that changed, and those around it.
    fn forget(&mut self, document: &Document, id: NodeId) {
        let mut next = Some(id);
        while let Some(id) = next.filter(|id| self.changed.insert(*id)) {
            if let Some(made) = self.made.get_mut(id.index()) {
                *made = None;
            }
            next = document.flat_parent(id);
        }
    }

    pub fn find(&self, id: NodeId) -> Option<&Made> {
        let made = self.made.get(id.index())?.as_deref()?;
        (made.id == id).then_some(made)
    }

    pub fn keep(&mut self, made: Made) {
        let index = made.id.index();
        if self.made.len() <= index {
            self.made.resize_with(index + 1, || None);
        }
        self.made[index] = Some(Box::new(made));
    }

    /// The size of the picture of an element, or of one that its style names.
    pub fn picture(
        &self,
        pictures: Pictures,
        document: &Document,
        id: NodeId,
        address: Option<(Rc<str>, bool)>,
    ) -> Option<Natural> {
        let may_show = |name| matches!(name, "img" | "embed" | "object" | "video" | "input" | "canvas");
        if address.is_none() && !document.element(id).is_some_and(|element| may_show(element.name.as_str())) {
            return None;
        }
        let size = size_of(pictures, id, address.as_ref());
        self.pictures.borrow_mut().insert((id, address), size);
        size
    }
}

fn size_of(pictures: Pictures, id: NodeId, address: Option<&(Rc<str>, bool)>) -> Option<Natural> {
    pictures(address.map_or(Picture::Element(id), |(address, turns)| Picture::of_style(address, *turns)))
}
