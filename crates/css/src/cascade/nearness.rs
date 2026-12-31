//! Which elements with `content-visibility: auto` are near enough to count, and
//! how large boxes were while their content did:
//! <https://drafts.csswg.org/css-contain/#content-visibility>

use super::ComputedStyle;
use crate::hash::{FastMap, FastSet};
use crate::values::contain::ContentVisibility;
use spook_dom::NodeId;
use std::rc::Rc;

#[derive(Clone, Default)]
pub(super) struct Nearness {
    /// The elements with `content-visibility: auto`, and whether they are near.
    /// Until someone looked, they count as far.
    autos: FastMap<NodeId, Option<bool>>,
    /// Those that became far or near, and what was last told about them.
    news: FastMap<NodeId, Option<bool>>,
    /// The elements with an `auto` in `contain-intrinsic-size`.
    remembering: FastSet<NodeId>,
    sizes: FastMap<NodeId, [f32; 2]>,
    /// Changes with `autos` and with the styles of these.
    version: u64,
    /// Whether nobody looks, so that everything counts as near.
    pub shows_all: bool,
}

impl Nearness {
    /// Notes what a new style asks for, and changes it to what is known.
    pub fn apply(&mut self, id: NodeId, style: &mut Rc<ComputedStyle>, is_print: bool) {
        let is_auto = style.content_visibility == ContentVisibility::Auto;
        let is_near = if is_auto {
            self.version += 1;
            *self.autos.entry(id).or_default()
        } else {
            if !self.autos.is_empty() {
                self.forget_auto(id);
            }
            None
        };
        // <https://github.com/w3c/csswg-drafts/issues/8407>
        if is_auto && style.remembers != [true; 2] {
            Rc::make_mut(style).remembers = [true; 2];
        }
        let remembers = style.remembers_size();
        if remembers {
            self.remembering.insert(id);
        } else if !self.remembering.is_empty() {
            self.remembering.remove(&id);
        }
        // All of the pages that are printed is near.
        let is_far = is_auto && is_near != Some(true) && !is_print && !self.shows_all;
        let is_skipped = is_far || style.content_visibility == ContentVisibility::Hidden;
        let size = self.sizes.get(&id).filter(|_| remembers && is_skipped);
        if is_far || size.is_some() {
            let own = Rc::make_mut(style);
            own.is_far = is_far;
            own.remembered = [0, 1].map(|axis| size.filter(|_| own.remembers[axis]).map(|size| size[axis]));
        }
    }

    fn forget_auto(&mut self, id: NodeId) {
        if self.autos.remove(&id).is_some() {
            self.version += 1;
        }
        self.news.remove(&id);
    }

    pub fn forget(&mut self, id: NodeId) {
        self.forget_auto(id);
        self.remembering.remove(&id);
        self.sizes.remove(&id);
    }

    /// What is known of these.
    pub fn part(&self, ids: &[NodeId]) -> Self {
        fn of<T: Copy>(map: &FastMap<NodeId, T>, ids: &[NodeId]) -> FastMap<NodeId, T> {
            ids.iter().filter_map(|id| Some((*id, *map.get(id)?))).collect()
        }
        Self {
            autos: of(&self.autos, ids),
            news: of(&self.news, ids),
            remembering: ids.iter().copied().filter(|id| self.remembering.contains(id)).collect(),
            sizes: of(&self.sizes, ids),
            version: self.version,
            shows_all: self.shows_all,
        }
    }

    /// Knows again what was forgotten.
    pub fn join(&mut self, part: Self) {
        self.version += 1;
        self.autos.extend(part.autos);
        self.news.extend(part.news);
        self.remembering.extend(part.remembering);
        self.sizes.extend(part.sizes);
    }

    pub fn autos(&self) -> Vec<NodeId> {
        self.autos.keys().copied().collect()
    }

    pub fn has_autos(&self) -> bool {
        !self.autos.is_empty()
    }

    pub fn is_auto(&self, id: NodeId) -> bool {
        self.autos.contains_key(&id)
    }

    pub fn is_near(&self, id: NodeId) -> Option<bool> {
        self.autos.get(&id).copied().flatten()
    }

    /// Another one after any of them, their styles or what is known of them
    /// changed.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Returns the elements that need another style.
    pub fn set(&mut self, found: Vec<(NodeId, bool)>) -> Vec<NodeId> {
        let mut changed = Vec::new();
        for (id, is_near) in found {
            let Some(known) = self.autos.get_mut(&id) else { continue };
            if *known == Some(is_near) {
                continue;
            }
            // Nothing changes for one that already counted as far.
            if *known == Some(true) || is_near {
                changed.push(id);
            }
            self.news.entry(id).or_insert(*known);
            *known = Some(is_near);
            self.version += 1;
        }
        changed
    }

    pub fn has_news(&self) -> bool {
        !self.news.is_empty()
    }

    /// The elements that are not as they were the last time, and whether they
    /// are far. One that left and came back is no news.
    pub fn take_news(&mut self) -> Vec<(NodeId, bool)> {
        let changed = |(id, told): (NodeId, Option<bool>)| {
            let is_near = self.autos.get(&id).copied().flatten()?;
            (told != Some(is_near)).then_some((id, !is_near))
        };
        std::mem::take(&mut self.news).into_iter().filter_map(changed).collect()
    }

    pub fn has_rememberers(&self) -> bool {
        !self.remembering.is_empty() || !self.sizes.is_empty()
    }

    pub fn rememberers(&self) -> Vec<NodeId> {
        let former = self.sizes.keys().filter(|id| !self.remembering.contains(id));
        self.remembering.iter().chain(former).copied().collect()
    }

    pub fn remember(&mut self, sizes: Vec<(NodeId, [f32; 2])>) {
        self.sizes.retain(|id, _| self.remembering.contains(id));
        self.sizes.extend(sizes.into_iter().filter(|(id, _)| self.remembering.contains(id)));
    }
}
