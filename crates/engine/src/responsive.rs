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

/// Whether the size of an `<img>` says how large its picture has to be:
/// <https://html.spec.whatwg.org/multipage/images.html#allows-auto-sizes>
fn fits_itself(sizes: &str) -> bool {
    let first = sizes.split(',').next().unwrap_or("");
    first.trim().eq_ignore_ascii_case("auto")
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
    let width = width.filter(|_| is_lazy(own) && own.attr("sizes").is_some_and(fits_itself));
    let of = |element: &Element, fallback: Option<&str>| {
        let (set, sizes) = (element.attr("srcset")?, element.attr("sizes"));
        match width.filter(|_| sizes.is_none_or(fits_itself)) {
            Some(width) => choose_set(set, &format!("{width}px"), fallback, screen),
            None => choose_set(set, sizes.unwrap_or(""), fallback, screen),
        }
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
    now: Option<PictureChoice>,
    /// What it shows until the other one is there, if only the screen changed.
    before: Option<PictureChoice>,
    /// Whether scripts have to hear of that.
    is_news: bool,
}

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
}

impl Choices {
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

    /// Says how wide an element is.
    pub fn fit(&mut self, node: NodeId, width: f64) {
        if self.widths.insert(node, width) != Some(width) {
            self.forget(node);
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
        // Looking for a loaded fallback must not start a deferred request.
        // For lazy images the visibility or eager transition owns the fetch.
        let lazy = document.element(node).is_some_and(is_lazy);
        let status = |choice: &PictureChoice, images: &mut Images| match source(choice) {
            Some(source) if lazy => images.known(&source).unwrap_or(Status::Loading),
            Some(source) => images.get(&source),
            None => Status::Failed,
        };
        let known = self.chosen.remove(&node);
        let mut chosen = match known {
            Some(known) if known.screen == screen => known,
            known => {
                let now = choose(document, node, screen, self.widths.get(&node).copied());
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
                Chosen { screen, now, before: before.filter(is_there), is_news }
            }
        };
        if chosen.before.is_some()
            && let Some(now) = &chosen.now
            && matches!(status(now, images), Status::Loaded(..))
        {
            chosen.before = None;
        }
        if self.chosen.len() > 4096 {
            self.chosen.retain(|node, _| document.contains(*node));
            self.widths.retain(|node, _| document.contains(*node));
        }
        let Chosen { now, before, .. } = self.chosen.entry(node).insert_entry(chosen).into_mut();
        before.as_ref().or(now.as_ref()).cloned()
    }
}
