//! When a document that loads may be drawn for the first time:
//! <https://html.spec.whatwg.org/multipage/dom.html#render-blocking-mechanism>

use super::{is_shown, location, script};
use crate::dom::{document, mutation};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, Element, NodeId};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The longest that a document can put this off. Users should not have to look
/// at nothing because of one slow server. Firefox waits as long.
const LIMIT: Duration = Duration::from_secs(5);

/// What an element has to do before it no longer matters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blocker {
    /// Its style sheet has to load.
    Sheet,
    /// It has to run.
    Script,
    /// What it expects has to be parsed.
    Expected,
}

/// What a window knows about that.
#[derive(Default)]
pub struct Rendering {
    blockers: RefCell<Vec<(NodeId, Blocker)>>,
    /// When its scripts had the first frame. Nothing blocks others after that.
    begun: Cell<Option<Instant>>,
    /// When it waits no longer.
    end: Cell<Option<Instant>>,
    /// Whether a view transition shows its old state until scripts are done:
    /// <https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions>
    pub is_held: Cell<bool>,
    /// Whether scripts heard that it is seen, since it came or came back.
    is_revealed: Cell<bool>,
}

impl Rendering {
    pub fn begun(&self) -> Option<Instant> {
        self.begun.get()
    }

    pub fn has_begun(&self) -> bool {
        self.begun.get().is_some()
    }

    /// Whether scripts have frames now.
    pub fn has_frames(&self) -> bool {
        self.has_begun() && !self.is_held.get()
    }

    /// Whether a document that came back waits to be seen.
    pub fn wants_reveal(&self) -> bool {
        self.has_frames() && !self.is_revealed.get()
    }

    pub fn is_revealed(&self) -> bool {
        self.is_revealed.get()
    }

    /// Returns whether that is new.
    pub fn reveal(&self) -> bool {
        !self.is_revealed.replace(true)
    }

    /// It came back, and is about to be seen again.
    pub fn returned(&self) {
        self.is_revealed.set(false);
    }

    pub fn begin(&self) {
        if !self.has_begun() {
            self.begun.set(Some(Instant::now()));
            self.blockers.take();
        }
    }

    /// When a window that is blocked goes on in any case.
    pub fn end(&self) -> Option<Instant> {
        self.end.get().filter(|_| !self.has_begun())
    }

    /// The same, from when somebody first asks.
    fn latest(&self) -> Instant {
        let end = self.end.get().unwrap_or_else(|| Instant::now() + LIMIT);
        self.end.set(Some(end));
        end
    }

    fn expects(&self) -> bool {
        self.blockers.borrow().iter().any(|(_, blocker)| *blocker == Blocker::Expected)
    }
}

/// Whether an element asks for that by itself, wherever it is:
/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#blocking-attributes>
fn asks(element: &Element) -> bool {
    let words = element.attr("blocking").unwrap_or("");
    words.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("render"))
}

fn is_from_parser(element: &Element) -> bool {
    element.extra.as_ref().is_some_and(|extra| extra.parser_inserted)
}

fn is_in(document: &Document, node: NodeId, names: &[&str]) -> bool {
    std::iter::successors(document.parent(node), |node| document.parent(*node))
        .filter_map(|around| document.element(around))
        .any(|element| names.iter().any(|name| element.is_html(name)))
}

/// Whether what a `<link>` or `<style>` loads counts as blocking for the page,
/// if its media fit: <https://w3c.github.io/resource-timing/#dfn-render-blocking-status>
///
/// What a `<style>` of the parser imports counts wherever that is.
pub fn blocks(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    let is_made = is_from_parser(element);
    is_made && element.is_html("style") || (is_made || asks(element)) && is_in(document, node, &["head"])
}

/// The same for a script. `waits` says whether the parser waits for it.
pub fn script_blocks(cx: &Cx, node: NodeId, waits: bool) -> bool {
    let document = cx.world.document.borrow();
    let is_meant = waits || document.element(node).is_some_and(asks);
    is_meant && is_in(&document, node, &["head"])
}

/// The body is not there yet, so there is nothing to see.
fn has_no_body(world: &World, window: &Window) -> bool {
    let node = window.document.get();
    let is_html = world.info(node).content_type.borrow().as_str() == "text/html";
    is_html && document::body(&world.document.borrow(), node).is_none()
}

/// <https://html.spec.whatwg.org/multipage/dom.html#block-rendering>
///
/// `is_new` says whether the parser just made it.
fn block(cx: &Cx, window: &Window, node: NodeId, blocker: Blocker, is_new: bool) {
    let rendering = &window.rendering;
    if rendering.has_begun() {
        return;
    }
    // Some time may pass before anyone looks at what the parser made.
    let was_early = || {
        let document = cx.world.document.borrow();
        document.element(node).is_some_and(is_from_parser) && !is_in(&document, node, &["body", "frameset"])
    };
    let is_html = || cx.world.info(window.document.get()).content_type.borrow().as_str() == "text/html";
    if has_no_body(&cx.world, window) || is_new && is_html() && was_early() {
        let mut blockers = rendering.blockers.borrow_mut();
        blockers.retain(|(known, _)| *known != node);
        blockers.push((node, blocker));
        if blocker == Blocker::Sheet {
            window.view.hold_back(Some(rendering.latest()));
        }
    }
}

/// A script will run later. `waits` says whether the parser waits for it.
pub fn script_added(cx: &Cx, node: NodeId, waits: bool) {
    if waits || cx.world.document.borrow().element(node).is_some_and(asks) {
        block(cx, &cx.window(), node, Blocker::Script, true);
    }
}

/// A `<link>` or `<style>` came to a document, or says something else. `is_new`
/// says whether the parser just made it.
pub fn sheet_added(cx: &Cx, node: NodeId, is_new: bool) {
    let Some(window) = cx.world.window_for(node).filter(|_| is_shown(cx, node)) else { return };
    if window.rendering.has_begun() {
        return;
    }
    let blocker = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return };
        let is_link = element.is_html("link");
        if !is_link && !element.is_html("style") {
            return;
        }
        let rel = element.attr("rel").unwrap_or("");
        let has = |word: &str| rel.split_ascii_whitespace().any(|own| own.eq_ignore_ascii_case(word));
        let media = element.attr("media").unwrap_or("");
        if !media.is_empty() && !window.view.matches_media(media) {
            return;
        }
        if is_link && has("expect") {
            asks(element).then_some(Blocker::Expected)
        } else {
            let is_sheet = !is_link || has("stylesheet") && !has("alternate");
            (is_sheet && (asks(element) || is_from_parser(element))).then_some(Blocker::Sheet)
        }
    };
    if let Some(blocker) = blocker {
        block(cx, &window, node, blocker, is_new);
    }
}

/// The page changed in a way that may be what a `<link rel=expect>` waits for.
/// Even if that is undone before the next frame, it was there.
pub fn look(cx: &Cx) {
    let window = cx.window();
    if window.rendering.expects() {
        forget_done(&cx.world, &window);
    }
}

fn does_ask(world: &World, node: NodeId) -> bool {
    world.document.borrow().element(node).is_some_and(asks)
}

fn is_meant(world: &World, node: NodeId) -> bool {
    does_ask(world, node) || world.document.borrow().element(node).is_some_and(is_from_parser)
}

fn forget_done(world: &World, window: &Window) {
    let blockers = window.rendering.blockers.take();
    let left: Vec<_> = blockers
        .into_iter()
        .filter(|(node, blocker)| {
            let is_here = world.document.borrow().is_connected(*node)
                && world.window_for(*node).is_some_and(|own| own.realm == window.realm);
            is_here
                && match blocker {
                    Blocker::Sheet => is_meant(world, *node) && window.view.sheet_state(*node).is_none(),
                    Blocker::Script => {
                        window.scripts.holds_parser(*node)
                            || does_ask(world, *node) && window.scripts.nodes().contains(node)
                    }
                    Blocker::Expected => is_expecting(world, window, *node),
                }
        })
        .collect();
    window.rendering.blockers.borrow_mut().extend(left);
}

/// <https://html.spec.whatwg.org/multipage/links.html#process-internal-resource-link>
fn is_expecting(world: &World, window: &Window, link: NodeId) -> bool {
    if !window.scripts.is_parsing() {
        return false;
    }
    let href = {
        let document = world.document.borrow();
        let Some(element) = document.element(link).filter(|element| asks(element)) else { return false };
        let rel = element.attr("rel").unwrap_or("");
        let media = element.attr("media").unwrap_or("");
        let is_meant = rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("expect"))
            && (media.is_empty() || window.view.matches_media(media));
        element.attr("href").filter(|_| is_meant).map(str::to_owned)
    };
    let Some(url) = href.and_then(|href| world.resolve(link, &href)) else { return false };
    let root = window.document.get();
    let own = world.info(root).url.borrow().clone();
    let place = |url: &url::Url| url.as_str().split('#').next().map(str::to_owned);
    if url.fragment().is_none() || place(&url) != place(&own) {
        return false;
    }
    let target = location::indicated(&world.document.borrow(), root, &url);
    target.is_none_or(|target| script::is_open(window, target))
}

/// Whether a window has nothing to show yet, and so has no frames.
pub fn is_blocked(world: &World, window: &Window) -> bool {
    let rendering = &window.rendering;
    if rendering.has_begun() {
        return false;
    }
    if Instant::now() >= rendering.latest() {
        return false;
    }
    if !rendering.blockers.borrow().is_empty() {
        forget_done(world, window);
    }
    let waits_for_body =
        || window.scripts.is_parsing() && !window.scripts.opened.get() && has_no_body(world, window);
    !rendering.blockers.borrow().is_empty() || waits_for_body()
}

/// The windows that take part in a frame.
pub fn begin(world: &World, windows: Vec<Rc<Window>>) -> Vec<Rc<Window>> {
    let is_due = |window: &Rc<Window>| !window.rendering.is_held.get() && !is_blocked(world, window);
    let windows: Vec<_> = windows.into_iter().filter(is_due).collect();
    for window in &windows {
        if !window.rendering.has_begun() {
            window.view.hold_back(None);
        }
        window.rendering.begin();
    }
    windows
}

/// Whether an attribute of an element may be what makes it a target.
pub fn attribute_changed(cx: &Cx, node: NodeId, name: &str) {
    match name {
        "blocking" if mutation::attr(cx, node, "rel").is_some() => sheet_added(cx, node, false),
        "id" | "name" => look(cx),
        _ => {}
    }
}
