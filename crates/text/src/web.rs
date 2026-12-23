//! Fonts that a page brings along.

use crate::FontData;
use crate::database::{Look, stretch_distance, weight_distance};
use spook_css::font::FontFace;
use std::cell::RefCell;
use std::rc::Rc;

/// A `@font-face` rule and what it loads.
pub struct WebFace {
    pub rule: Rc<FontFace>,
    /// Different for all faces that the same [`Fonts`](crate::Fonts) knows.
    pub(crate) id: usize,
    state: RefCell<State>,
}

enum State {
    /// No text needed it yet.
    Unused,
    Wanted,
    Loading,
    /// `None` if none of its sources work.
    Done(Option<FontData>),
}

impl WebFace {
    pub(crate) fn new(rule: Rc<FontFace>, id: usize) -> Self {
        Self { rule, id, state: RefCell::new(State::Unused) }
    }

    /// Whether some text needs the font, which is only true once.
    pub fn start(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let is_wanted = matches!(*state, State::Wanted);
        if is_wanted {
            *state = State::Loading;
        }
        is_wanted
    }

    pub fn finish(&self, data: Option<FontData>) {
        *self.state.borrow_mut() = State::Done(data);
    }

    pub fn is_loading(&self) -> bool {
        matches!(*self.state.borrow(), State::Wanted | State::Loading)
    }

    pub fn is_unused(&self) -> bool {
        matches!(*self.state.borrow(), State::Unused)
    }

    pub fn is_usable(&self) -> bool {
        matches!(*self.state.borrow(), State::Done(Some(_)))
    }

    pub fn is_done(&self) -> bool {
        matches!(*self.state.borrow(), State::Done(_))
    }

    /// Asks for the font.
    pub fn want(&self) {
        let mut state = self.state.borrow_mut();
        if matches!(*state, State::Unused) {
            *state = State::Wanted;
        }
    }

    pub fn data(&self) -> Option<FontData> {
        match &*self.state.borrow() {
            State::Done(data) => data.clone(),
            _ => None,
        }
    }

    fn distance(&self, look: Look) -> impl Ord + use<> {
        let nearest = |range: Option<[u16; 2]>, normal: u16, wanted: u16| {
            range.map_or(normal, |[low, high]| wanted.clamp(low, high))
        };
        (
            stretch_distance(nearest(self.rule.stretch, 100, look.stretch), look.stretch),
            self.rule.style != look.style,
            weight_distance(nearest(self.rule.weight, 400, look.weight), look.weight),
        )
    }
}

/// The faces of a family that fit best. Those for different characters go
/// together, and later rules win.
pub fn select<'a>(
    faces: &'a [Rc<WebFace>],
    family: &str,
    look: Look,
) -> impl Iterator<Item = &'a Rc<WebFace>> {
    let family = family.to_lowercase();
    let all = faces.iter().rev().filter(move |face| face.rule.family == family);
    let best = all.clone().map(|face| face.distance(look)).min();
    all.filter(move |face| Some(face.distance(look)) == best)
}
