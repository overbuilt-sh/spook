//! Which picture an `<img>` shows, if it has several:
//! <https://html.spec.whatwg.org/multipage/images.html#select-an-image-source>

use crate::images::{Images, Status};
use spook_bindings::{PictureChoice, PictureSource, is_picture_type};
use spook_css::{Viewport, choose_source, media_matches};
use spook_dom::{Document, Element, NodeId};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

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
    widths: HashMap<NodeId, (f64, Screen)>,
    until_sweep: usize,
    #[cfg(test)]
    sweeps: usize,
    #[cfg(test)]
    entries_checked: usize,
    #[cfg(test)]
    choice_writes: usize,
}

impl Choices {
    /// What was chosen for an element, if anything asked for that before.
    pub fn known(&self, node: NodeId) -> Option<PictureChoice> {
        let chosen = self.chosen.get(&node)?;
        chosen.before.as_ref().or(chosen.now.as_ref()).cloned()
    }

    /// Check the offered candidate without consuming resize news, starting
    /// a lazy load, or promoting a replacement before its bytes are ready.
    pub fn unchanged_replacement(
        &self,
        document: &Document,
        node: NodeId,
        screen: Screen,
    ) -> Option<PictureChoice> {
        let old = self.chosen.get(&node)?;
        old.before.as_ref()?;
        let width = self.widths.get(&node).map(|&(w, _)| w);
        if old.screen != screen || old.width != width {
            return None;
        }
        choose(document, node, screen, width).filter(|choice| Some(choice) == old.now.as_ref())
    }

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
    pub fn initial_width(&mut self, document: &Document, node: NodeId, width: f64, screen: Screen) {
        self.maintain(document);
        self.widths.insert(node, (width, screen));
        self.chosen.remove(&node);
    }

    /// Says how wide an element is.
    pub fn fit(&mut self, document: &Document, node: NodeId, width: f64, screen: Screen) {
        self.maintain(document);
        let old = self.widths.insert(node, (width, screen));
        if old.is_none_or(|(w, _)| w != width) {
            self.changed = true;
            // Layout can query the old width on the new screen before the
            // content box is measured. Preserve the resize for selection.
            if let Some((_, previous)) = old
                && let Some(chosen) = self.chosen.get_mut(&node)
            {
                chosen.screen = previous;
            }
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
        let mut loaded = |choice: &PictureChoice| {
            let Some(source) = source(choice) else { return false };
            if document.element(node).is_some_and(is_lazy) {
                matches!(images.known(&source), Some(Status::Loaded(..)))
            } else {
                matches!(images.get(&source), Status::Loaded(..))
            }
        };
        let width = self.widths.get(&node).map(|&(w, _)| w);
        let chosen = match self.chosen.entry(node) {
            Entry::Occupied(entry) if entry.get().screen == screen && entry.get().width == width => {
                entry.into_mut()
            }
            mut entry => {
                let now = choose(document, node, screen, width);
                // A picture without a fallback may match its first source
                // only after a resize. Initial selection is handled by the
                // element's ordinary load task.
                let (had_no_source, resized, shown) = match &mut entry {
                    Entry::Occupied(entry) => {
                        let old = entry.get_mut();
                        let had_no_source = old.now.is_none();
                        let shown = old.before.take().or_else(|| old.now.take());
                        (had_no_source, old.screen != screen, shown)
                    }
                    Entry::Vacant(_) => (false, false, None),
                };
                // A CSS-only resize updates the natural dimensions without
                // replaying load for bytes already presented at this URL.
                let is_news = now.as_ref().is_some_and(|next| {
                    had_no_source
                        || shown.as_ref().is_some_and(|old| {
                            old.address != next.address || resized && old.density != next.density
                        })
                });
                let before = shown.filter(|old| now.as_ref().is_some_and(|next| old.address != next.address));
                let chosen = Chosen { screen, width, now, before: before.filter(&mut loaded), is_news };
                #[cfg(test)]
                {
                    self.choice_writes += 1;
                }
                entry.insert_entry(chosen).into_mut()
            }
        };
        if chosen.before.is_some()
            && let Some(now) = &chosen.now
            && loaded(now)
        {
            chosen.before = None;
        }
        chosen.before.as_ref().or(chosen.now.as_ref()).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Network, Session};
    use spook_dom::Attribute;
    use spook_text::Fonts;
    use std::rc::Rc;

    fn images(session: &Session) -> Images {
        Images::new(
            Network::new(session),
            session.pictures.clone(),
            Default::default(),
            Rc::new(Fonts::new()),
        )
    }

    #[test]
    fn hot_responsive_choices_only_rewrite_invalidated_entries() {
        const LIVE: usize = 8192;
        let session = Session::default();
        let mut images = images(&session);
        let mut document = Document::new();
        let mut choices = Choices::default();
        let screen = Screen { viewport: Viewport::screen(800.0, 600.0), scale: 1.0 };
        let nodes: Vec<_> = (0..LIVE)
            .map(|i| {
                let node = document.create_element(
                    "img",
                    vec![
                        Attribute::new("loading", "lazy"),
                        Attribute::new("sizes", "auto, 100vw"),
                        Attribute::new("srcset", format!("/small/{i} 200w, /large/{i} 400w")),
                    ],
                );
                choices.fit(&document, node, 200.0, screen);
                node
            })
            .collect();
        let no_probe = |_: &PictureChoice| -> Option<PictureSource> {
            panic!("an unchanged choice with no fallback needs no image lookup")
        };
        for &node in &nodes {
            let choice = choices.of(&document, node, screen, &mut images, no_probe).unwrap();
            assert!(choice.address.starts_with("/small/"));
            assert_eq!(choice.density, 1.0);
        }
        assert!(choices.take_changes(screen));
        assert_eq!(choices.choice_writes, LIVE);
        for _ in 0..16 {
            for &node in &nodes {
                let choice = choices.of(&document, node, screen, &mut images, no_probe).unwrap();
                assert!(choice.address.starts_with("/small/"));
            }
            assert!(!choices.take_changes(screen));
        }
        assert_eq!(choices.choice_writes, LIVE);

        // A sparse width change keeps the URL but invalidates its density.
        for &node in nodes.iter().step_by(32) {
            choices.fit(&document, node, 100.0, screen);
        }
        assert!(choices.take_changes(screen));
        for (i, &node) in nodes.iter().enumerate() {
            let choice = choices.of(&document, node, screen, &mut images, no_probe).unwrap();
            let changed = i % 32 == 0;
            assert_eq!(choice.density, if changed { 2.0 } else { 1.0 });
            assert!(choices.take_next(node).is_none());
        }
        assert_eq!(choices.choice_writes, LIVE + LIVE / 32);
        assert!(!choices.take_changes(screen));
        // Layout may read the old box on the new screen before measuring it.
        // The later measurement must still report the resize exactly once.
        let wider = Screen { viewport: Viewport::screen(1000.0, 600.0), ..screen };
        let node = nodes[0];
        assert_eq!(choices.of(&document, node, wider, &mut images, no_probe).unwrap().density, 2.0);
        assert!(choices.take_changes(wider));
        assert!(choices.take_next(node).is_none());
        choices.fit(&document, node, 200.0, wider);
        assert!(choices.take_changes(wider));
        for _ in 0..2 {
            assert_eq!(choices.of(&document, node, wider, &mut images, no_probe).unwrap().density, 1.0);
        }
        assert_eq!(choices.take_next(node).unwrap().density, 1.0);
        assert!(choices.take_next(node).is_none());
        assert_eq!(choices.choice_writes, LIVE + LIVE / 32 + 2);
        assert!(!images.is_pending());
    }

    #[test]
    fn lazy_reselection_only_probes_the_cache_for_a_fallback() {
        let session = Session::default();
        let mut images = images(&session);
        let mut document = Document::new();
        let node = document.create_element(
            "img",
            vec![Attribute::new("loading", "lazy"), Attribute::new("srcset", "/first 200w, /second 400w")],
        );
        let mut choices = Choices::default();
        let screen = |width| Screen { viewport: Viewport::screen(width, 100.0), scale: 1.0 };
        let first = choices.of(&document, node, screen(200.0), &mut images, |_| None).unwrap();
        assert_eq!(first.address, "/first");
        let source = PictureSource::from(spook_net::Url::parse("data:,deferred").unwrap());
        let second = choices.of(&document, node, screen(400.0), &mut images, |old| {
            assert_eq!(old.address, "/first");
            Some(source.clone())
        });
        assert_eq!(second.unwrap().address, "/second");
        assert!(images.known(&source).is_none());
        assert!(!images.is_pending());
        assert_eq!(choices.take_next(node).unwrap().address, "/second");
        assert!(choices.take_next(node).is_none());
    }

    #[test]
    fn large_live_sets_amortize_sweeps_and_hits_reclaim_removed_nodes() {
        const LIVE: usize = 16_384;
        let session = Session::default();
        let mut images = images(&session);
        let mut document = Document::new();
        let mut choices = Choices::default();
        let screen = Screen { viewport: Viewport::screen(800.0, 600.0), scale: 1.0 };
        let nodes: Vec<_> = (0..LIVE).map(|_| document.create_element("img", vec![])).collect();
        for &node in &nodes {
            choices.fit(&document, node, 80.0, screen);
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
            choices.fit(&document, node, 32.0, screen);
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
        let screen = Screen { viewport: Viewport::screen(800.0, 600.0), scale: 1.0 };
        choices.fit(&document, keep, 64.0, screen);
        let operations = 8 * MIN_SWEEP_INTERVAL;
        for i in 0..operations {
            let node = document.create_element("img", vec![]);
            assert!(!choices.widths.contains_key(&node));
            if i % 2 == 0 {
                choices.initial_width(&document, node, 100.0, screen);
            } else {
                choices.fit(&document, node, 200.0, screen);
            }
            document.remove(node);
            assert!(choices.widths.len() <= MIN_SWEEP_INTERVAL + 1);
        }
        assert!(choices.entries_checked <= 2 * operations);
        for _ in 0..MIN_SWEEP_INTERVAL {
            choices.fit(&document, keep, 64.0, screen);
        }
        assert_eq!(choices.widths.len(), 1);
        assert_eq!(choices.widths[&keep], (64.0, screen));
    }
}
