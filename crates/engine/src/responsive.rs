//! Which picture an `<img>` shows, if it has several:
//! <https://html.spec.whatwg.org/multipage/images.html#select-an-image-source>

use crate::images::{Images, Status};
use spook_bindings::{PictureChoice, PictureSource, is_picture_type};
use spook_css::{Viewport, choose_source, media_matches};
use spook_dom::{Document, Element, NodeId};
use std::collections::HashMap;

/// How large the view is, and how many pixels its screen has for one of CSS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub viewport: Viewport,
    pub scale: f32,
}

/// Whether an element has more to choose from than its `src`.
pub fn has_choice(document: &Document, node: NodeId, element: &Element) -> bool {
    let is_picture = |parent| document.element(parent).is_some_and(|e| e.is_html("picture"));
    element.is_html("img")
        && (element.attr("srcset").is_some() || document.parent(node).is_some_and(is_picture))
}

/// Whether an `<img>` or the poster of a video only loads once the user is
/// near.
pub fn is_lazy(element: &Element) -> bool {
    let is_picture = element.is_html("img") || element.is_html("video");
    is_picture && element.attr("loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"))
}

/// The best picture for an `<img>` on some screen. `width` is how wide it is,
/// if that is known already.
pub fn choose(
    document: &Document,
    node: NodeId,
    screen: Screen,
    width: Option<f64>,
) -> Option<PictureChoice> {
    let own = document.element(node)?;
    let width = width.filter(|_| spook_bindings::allows_auto_sizes(own));
    let of = |element: &Element, fallback: Option<&str>| {
        let sizes = element.attr("sizes").or_else(|| own.attr("sizes")).unwrap_or("");
        let choice = spook_css::choose_source_with_width(
            element.attr("srcset")?,
            sizes,
            fallback,
            screen.viewport,
            screen.scale.into(),
            width,
        )?;
        Some(PictureChoice { address: choice.address, density: choice.density, is_from_set: true })
    };
    let around = document.parent(node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("picture")));
    let before = around.into_iter().flat_map(|n| document.children(n)).take_while(|n| *n != node);
    let sources = before.filter_map(|n| document.element(n)).filter(|e| e.is_html("source"));
    let mut fitting = sources.filter(|source| {
        source.attr("media").is_none_or(|media| media_matches(media, screen.viewport))
            && source.attr("type").is_none_or(|kind| kind.trim().is_empty() || is_picture_type(kind))
    });
    fitting.find_map(|source| of(source, None)).or_else(|| {
        let only = plain(own);
        let choice = of(own, only.as_ref().map(|only| only.address.as_str()));
        choice.or(only.map(|only| PictureChoice { is_from_set: around.is_some(), ..only }))
    })
}

/// The picture of an `<img>` that has only one.
pub fn plain(element: &Element) -> Option<PictureChoice> {
    let address = element.attr("src").filter(|address| !address.trim().is_empty())?;
    Some(PictureChoice { address: address.to_owned(), density: 1.0, is_from_set: false })
}

/// The best picture of a `srcset`.
pub fn choose_set(set: &str, sizes: &str, fallback: Option<&str>, screen: Screen) -> Option<PictureChoice> {
    let choice = choose_source(set, sizes, fallback, screen.viewport, screen.scale.into())?;
    Some(PictureChoice { address: choice.address, density: choice.density, is_from_set: true })
}

/// What was chosen for one element.
struct Chosen {
    screen: Screen,
    width: Option<f64>,
    now: Option<PictureChoice>,
    /// What it shows until the other one is there, if only the screen changed.
    before: Option<PictureChoice>,
    /// Whether scripts have to hear of that.
    is_news: bool,
}

const MIN_SWEEP_INTERVAL: usize = 4096;

/// What was chosen for each element that has a choice.
#[derive(Default)]
pub struct Choices {
    chosen: HashMap<NodeId, Chosen>,
    /// The screen used for the last layout, independent of script reads
    /// of currentSrc or naturalWidth between layouts.
    layout_screen: Option<Screen>,
    changed: bool,
    /// How wide elements are that pictures are chosen by.
    widths: HashMap<NodeId, f64>,
    until_sweep: usize,
    #[cfg(test)]
    sweeps: usize,
    #[cfg(test)]
    entries_checked: usize,
}

impl Choices {
    /// Charge a sweep to at least as many operations as the larger live
    /// map. Each operation adds at most one entry, and hits count too so a
    /// shrinking document need not grow the cache to reclaim stale handles.
    fn maintain(&mut self, document: &Document) {
        if self.until_sweep == 0 {
            #[cfg(test)]
            {
                self.sweeps += 1;
                // retain calls its predicate once per occupied entry.
                self.entries_checked += self.chosen.len() + self.widths.len();
            }
            self.chosen.retain(|node, _| document.contains(*node));
            self.widths.retain(|node, _| document.contains(*node));
            let interval = MIN_SWEEP_INTERVAL.max(self.chosen.len()).max(self.widths.len());
            // HashMap::retain also visits empty buckets. Don't keep paying
            // for the high-water mark after a large subtree disappears.
            if self.chosen.capacity() > 4 * interval {
                self.chosen.shrink_to_fit();
            }
            if self.widths.capacity() > 4 * interval {
                self.widths.shrink_to_fit();
            }
            self.until_sweep = interval;
        }
        self.until_sweep -= 1;
    }

    /// Forgets about an element that has something else to choose from.
    pub fn forget(&mut self, node: NodeId) {
        self.changed |= self.chosen.remove(&node).is_some();
    }

    /// A descriptor or source size can change the intrinsic dimensions
    /// without loading new bytes. Recheck the sizes already used by layout.
    pub fn take_changes(&mut self, screen: Screen) -> bool {
        let previous = self.layout_screen.replace(screen);
        std::mem::take(&mut self.changed) || (!self.chosen.is_empty() && previous != Some(screen))
    }

    /// There are no intrinsic dimensions to invalidate until a resource
    /// arrives. The caller handles an already cached image separately.
    pub fn initial_width(&mut self, document: &Document, node: NodeId, width: f64) {
        self.maintain(document);
        self.widths.insert(node, width);
        self.chosen.remove(&node);
    }

    /// Says how wide an element is.
    pub fn fit(&mut self, document: &Document, node: NodeId, width: f64) {
        self.maintain(document);
        if self.widths.insert(node, width) != Some(width) {
            self.changed = true;
        }
    }

    /// The picture that an element is going to show because the screen changed,
    /// if scripts did not hear of it yet.
    pub fn take_next(&mut self, node: NodeId) -> Option<PictureChoice> {
        let chosen = self.chosen.get_mut(&node)?;
        chosen.now.clone().filter(|_| std::mem::take(&mut chosen.is_news))
    }

    /// The picture that an element shows.
    pub fn of(
        &mut self,
        document: &Document,
        node: NodeId,
        screen: Screen,
        images: &mut Images,
        source: impl Fn(&PictureChoice) -> Option<PictureSource>,
    ) -> Option<PictureChoice> {
        self.maintain(document);
        // Looking for a loaded fallback must not start a deferred request.
        // For lazy images the visibility or eager transition owns the fetch.
        let lazy = document.element(node).is_some_and(is_lazy);
        let status = |choice: &PictureChoice, images: &mut Images| match source(choice) {
            Some(source) if lazy => images.known(&source).unwrap_or(Status::Loading),
            Some(source) => images.get(&source),
            None => Status::Failed,
        };
        let known = self.chosen.remove(&node);
        let width = self.widths.get(&node).copied();
        let mut chosen = match known {
            Some(known) if known.screen == screen && known.width == width => known,
            known => {
                let now = choose(document, node, screen, width);
                // A picture without a fallback may match its first source
                // only after a resize. Initial selection is handled by the
                // element's ordinary load task.
                let had_no_source = known.as_ref().is_some_and(|known| known.now.is_none());
                let shown = known.and_then(|known| known.before.or(known.now));
                // A density-only change updates the presentation and fires
                // load, but the same resource needs no temporary fallback.
                let is_news = now.as_ref().is_some_and(|next| {
                    had_no_source
                        || shown
                            .as_ref()
                            .is_some_and(|old| old.address != next.address || old.density != next.density)
                });
                let before = shown.filter(|old| now.as_ref().is_some_and(|next| old.address != next.address));
                let is_there = |shown: &PictureChoice| matches!(status(shown, images), Status::Loaded(..));
                Chosen { screen, width, now, before: before.filter(is_there), is_news }
            }
        };
        if chosen.before.is_some()
            && let Some(now) = &chosen.now
            && matches!(status(now, images), Status::Loaded(..))
        {
            chosen.before = None;
        }
        let Chosen { now, before, .. } = self.chosen.entry(node).insert_entry(chosen).into_mut();
        before.as_ref().or(now.as_ref()).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Network, Session};
    use spook_text::Fonts;
    use std::rc::Rc;

    #[test]
    fn large_live_sets_amortize_sweeps_and_hits_reclaim_removed_nodes() {
        const LIVE: usize = 16_384;
        let session = Session::default();
        let mut images = Images::new(
            Network::new(&session),
            session.pictures.clone(),
            Default::default(),
            Rc::new(Fonts::new()),
        );
        let mut document = Document::new();
        let mut choices = Choices::default();
        let screen = Screen { viewport: Viewport::screen(800.0, 600.0), scale: 1.0 };
        let nodes: Vec<_> = (0..LIVE).map(|_| document.create_element("img", vec![])).collect();
        for &node in &nodes {
            choices.fit(&document, node, 80.0);
            assert!(choices.of(&document, node, screen, &mut images, |_| None).is_none());
        }
        assert!(choices.entries_checked <= 6 * LIVE);
        let (sweeps, checks) = (choices.sweeps, choices.entries_checked);
        for _ in 0..4 {
            for &node in &nodes {
                assert!(choices.of(&document, node, screen, &mut images, |_| None).is_none());
            }
        }
        // Four full passes cost four sweeps, each checking both maps once.
        assert_eq!(choices.sweeps - sweeps, 4);
        assert_eq!(choices.entries_checked - checks, 8 * LIVE);
        let keep = nodes[0];
        for &node in &nodes[1..] {
            document.remove(node);
        }
        for _ in 0..LIVE {
            assert!(choices.of(&document, keep, screen, &mut images, |_| None).is_none());
        }
        assert_eq!((choices.chosen.len(), choices.widths.len()), (1, 1));
        assert_eq!(choices.chosen[&keep].width, Some(80.0));
        assert!(choices.chosen.capacity() <= 4 * MIN_SWEEP_INTERVAL);
        assert!(choices.widths.capacity() <= 4 * MIN_SWEEP_INTERVAL);

        let checks = choices.entries_checked;
        for _ in 0..LIVE {
            let node = document.create_element("img", vec![]);
            choices.fit(&document, node, 32.0);
            assert!(choices.of(&document, node, screen, &mut images, |_| None).is_none());
            document.remove(node);
            assert!(choices.chosen.len() <= MIN_SWEEP_INTERVAL + 1);
            assert!(choices.widths.len() <= MIN_SWEEP_INTERVAL + 1);
        }
        assert!(choices.entries_checked - checks <= 4 * LIVE);
        assert_eq!(choices.chosen[&keep].width, Some(80.0));
    }

    #[test]
    fn width_only_churn_bounds_stale_generations_without_choice_lookups() {
        let mut document = Document::new();
        let mut choices = Choices::default();
        let keep = document.create_element("img", vec![]);
        choices.fit(&document, keep, 64.0);
        let operations = 8 * MIN_SWEEP_INTERVAL;
        for i in 0..operations {
            let node = document.create_element("img", vec![]);
            assert!(!choices.widths.contains_key(&node));
            if i % 2 == 0 {
                choices.initial_width(&document, node, 100.0);
            } else {
                choices.fit(&document, node, 200.0);
            }
            document.remove(node);
            assert!(choices.widths.len() <= MIN_SWEEP_INTERVAL + 1);
        }
        assert!(choices.entries_checked <= 2 * operations);
        for _ in 0..MIN_SWEEP_INTERVAL {
            choices.fit(&document, keep, 64.0);
        }
        assert_eq!(choices.widths.len(), 1);
        assert_eq!(choices.widths[&keep], 64.0);
    }
}
