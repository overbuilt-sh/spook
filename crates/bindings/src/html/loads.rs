//! Pictures and style sheets that elements load. The engine loads them; this
//! only tells the elements once it is done.

use super::navigable::FrameLoad;
use crate::cssom::observers;
use crate::dom::{events, mutation};
use crate::embedder::{Picture, PictureChoice, PictureSource, Request};
use crate::streams::queue_microtask;
use crate::webidl::Cx;
use crate::window::Window;
use spook_css::imports;
use spook_dom::{Document, Element, Namespace, NodeId};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::policies::{Cause, Inline};
use spook_net::{Response, ResponseKind};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Plan {
    Eager,
    Lazy,
    /// A picture already passed the visibility check before losing its source.
    Resumed,
}

enum What {
    /// Not asked for yet, as the script may still change other attributes.
    Planned(Cause, Plan),
    /// Whether the page is not complete without it.
    Picture(PictureSource, bool),
    /// One that an image shows as soon as it is there, instead of another.
    Next(PictureSource),
    Sheet,
    /// A `<style>` that imports nothing, so that nothing can fail.
    Style,
    Module(Url),
    /// An address that is never used here.
    Refused,
    Preload(Box<Request>),
}

/// What an element with `loading=lazy` loads once the user may soon see it.
pub enum Lazy {
    Image,
    /// Of a video.
    Poster(PictureSource),
    Frame(FrameLoad),
}

/// How close to the visible part that has to be, in pixels of CSS. Someone who
/// scrolls should not have to wait.
pub const NEAR: f64 = 1250.0;

/// Elements that will get a `load` or `error` event.
#[derive(Default)]
pub struct Loads {
    waiting: RefCell<Vec<(NodeId, What)>>,
    /// Detached targets still need their listeners while earlier events run.
    dispatching: RefCell<Vec<NodeId>>,
    /// Each outstanding track selection or response holds a copy. This also
    /// covers tasks for local resources that never enter the network queue.
    tracks: Rc<()>,
    decoding: RefCell<Vec<Decoding>>,
    lazy: RefCell<Vec<(NodeId, Lazy, Cause)>>,
    /// Keep watching rendered widths after the first lazy request starts.
    auto: RefCell<std::collections::HashSet<NodeId>>,
    /// A selection survives moving an image, but not replacing its source,
    /// even when a later request returns to the same URL.
    started: RefCell<HashMap<NodeId, Rc<()>>>,
    /// What addresses in the document were relative to when images were last
    /// chosen, or when that changed after it.
    base: RefCell<Option<Url>>,
    /// The layouts and scroll positions that `lazy` was looked at in.
    seen: Cell<[[u64; 2]; 2]>,
}

/// Someone who waits until the picture of an element can be drawn.
struct Decoding {
    node: NodeId,
    selection: Option<Rc<()>>,
    source: PictureSource,
    promise: ObjectId,
}

impl Loads {
    /// A deferred image has no request yet. Its document or a script that can
    /// put it back keeps it alive. Pending requests and decodes still count.
    pub fn nodes(&self) -> Vec<NodeId> {
        let (decoding, lazy) = (self.decoding.borrow(), self.lazy.borrow());
        let lazy = lazy.iter().filter(|(_, what, _)| !matches!(what, Lazy::Image));
        let nodes = decoding.iter().map(|waiting| waiting.node).chain(lazy.map(|(node, ..)| *node));
        self.waiting
            .borrow()
            .iter()
            .map(|(node, _)| *node)
            .chain(nodes)
            .chain(self.dispatching.borrow().iter().copied())
            .collect()
    }

    /// Keep the original deferral and load history until the node itself is gone.
    pub fn sweep(&self, document: &Document) {
        self.lazy.borrow_mut().retain(|(node, ..)| document.contains(*node));
        self.auto.borrow_mut().retain(|node| document.contains(*node));
        self.started.borrow_mut().retain(|node, _| document.contains(*node));
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.borrow().is_empty() && self.decoding.borrow().is_empty()
    }

    pub fn has_lazy(&self) -> bool {
        !self.lazy.borrow().is_empty() || !self.auto.borrow().is_empty()
    }

    /// Whether an element waits for the user to come near.
    fn is_lazy(&self, node: NodeId) -> bool {
        self.lazy.borrow().iter().any(|(known, ..)| *known == node)
    }

    /// An element does not load anything anymore, or something else.
    fn forget(&self, node: NodeId) {
        self.waiting.borrow_mut().retain(|(known, _)| *known != node);
        self.lazy.borrow_mut().retain(|(known, ..)| *known != node);
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.decoding.borrow().iter().for_each(|waiting| tracer.object(waiting.promise));
    }

    /// Whether the page is not complete without one of them.
    pub fn delay_load(&self) -> bool {
        if Rc::strong_count(&self.tracks) > 1 {
            return true;
        }
        self.waiting.borrow().iter().any(|(_, what)| match what {
            What::Planned(_, plan) => *plan == Plan::Eager,
            What::Picture(_, is_needed) => *is_needed,
            What::Sheet | What::Style => true,
            What::Preload(_) | What::Module(_) | What::Next(_) | What::Refused => false,
        })
    }

    pub fn wait_for_track(&self) -> Rc<()> {
        self.tracks.clone()
    }

    /// Whether a picture will be asked for soon, or when the user comes near.
    pub fn is_planned(&self, node: NodeId) -> bool {
        let waiting = self.waiting.borrow();
        self.is_lazy(node)
            || waiting.iter().any(|(known, what)| *known == node && matches!(what, What::Planned(..)))
    }

    fn take_planned(&self, node: NodeId) -> Option<(Cause, Plan)> {
        let mut waiting = self.waiting.borrow_mut();
        let is_it = |(known, what): &(NodeId, What)| *known == node && matches!(what, What::Planned(..));
        let at = waiting.iter().position(is_it)?;
        match waiting.remove(at).1 {
            What::Planned(cause, plan) => Some((cause, plan)),
            _ => None,
        }
    }

    /// Whether a `<style>` is about to hear that it is there.
    fn has_style(&self, node: NodeId) -> bool {
        self.waiting.borrow().iter().any(|(known, what)| *known == node && matches!(what, What::Style))
    }

    fn wait(&self, node: NodeId, what: What) {
        self.forget(node);
        self.waiting.borrow_mut().push((node, what));
    }
}

/// Whether an element of this name loads a picture and tells about that.
pub fn is_image(element: &Element) -> bool {
    match element.namespace {
        Namespace::Svg => matches!(element.name.as_str(), "image" | "feImage"),
        _ => element.is_html("img") || element.is_html("input") && element.input_type() == "image",
    }
}

/// The attribute with the address of the picture that an element shows.
fn address_name(cx: &Cx, node: NodeId) -> &'static str {
    if super::html_name(cx, node) == "object" { "data" } else { "src" }
}

/// Whether an element shows part of another document, and tells once that is
/// there: <https://svgwg.org/svg2-draft/struct.html#UseElement>
pub fn uses_document(element: &Element) -> bool {
    let is_use = element.namespace == Namespace::Svg && element.name == "use";
    is_use && spook_svg::href(element).is_some_and(|address| is_elsewhere(address) || is_refused(address))
}

/// Whether this is a `<use>` element with an address that it cannot show.
fn refuses(cx: &mut Cx, node: NodeId) -> bool {
    super::is_use(cx, node)
        && crate::svg::animated::address(cx, node).is_some_and(|address| is_refused(&address))
}

/// Whether a `<use>` element cannot show what is at an address.
fn is_refused(address: &str) -> bool {
    address.trim_start().starts_with("data:")
}

/// Whether an address in SVG is not that of an element of the page. What is in
/// the address itself is not used.
fn is_elsewhere(address: &str) -> bool {
    let address = address.trim_start();
    !address.is_empty() && !address.starts_with('#') && !is_refused(address)
}

/// The picture that an `<img>` or an `<image>` in SVG shows, or the document
/// that a `<use>` shows part of.
pub fn image_source(cx: &Cx, node: NodeId) -> Option<PictureSource> {
    if super::html_name(cx, node).is_empty() {
        let address = crate::svg::animated::address(cx, node)?;
        if super::is_use(cx, node) {
            let address = address.split('#').next().filter(|address| is_elsewhere(address))?;
            let url = cx.world.resolve(node, address.trim())?;
            let own = cx.world.info(cx.world.window_for(node)?.document.get()).url.borrow().clone();
            let is_own = own.as_str().split('#').next() == Some(url.as_str());
            let cors = Some(Default::default());
            return (!is_own).then(|| PictureSource { cors, is_document: true, ..url.into() });
        }
        // That is an element of the page.
        let address = Some(address).filter(|a| !a.trim().is_empty() && !a.trim().starts_with('#'))?;
        let url = cx.world.resolve(node, &address)?;
        return Some(PictureSource::of(cx.world.document.borrow().element(node)?, url));
    }
    if has_choice(cx, node) {
        // A script can read a responsive image before the first rendering
        // update. Remember that screen so the first resize is observable.
        if let Some(window) = cx.world.window_for(node) {
            window.watch_view();
        }
        let choice = cx.view_of(node).picture_choice(node)?;
        return source_of(cx, node, &choice);
    }
    let address = mutation::attr(cx, node, address_name(cx, node)).filter(|s| !s.trim().is_empty())?;
    let is_document = |element: &Element| element.embedded_document().is_some();
    if cx.world.document.borrow().element(node).is_some_and(is_document) {
        return None;
    }
    let url = resolve(cx, node, &address)?;
    Some(PictureSource::of(cx.world.document.borrow().element(node)?, url))
}

/// The address of a picture as it was meant when the image chose it.
pub fn resolve(cx: &Cx, node: NodeId, address: &str) -> Option<Url> {
    let base = cx.world.document.borrow().element(node).and_then(|e| e.picture_base().cloned());
    match base.and_then(|base| Url::parse(&base).ok()) {
        Some(base) => cx.world.resolve_against(node, &base, address),
        None => cx.world.resolve(node, address),
    }
}

/// An image chooses its picture again, with addresses as they are meant now.
fn use_current_base(cx: &Cx, node: NodeId) {
    let mut document = cx.world.document.borrow_mut();
    if document.element(node).is_some_and(|e| e.picture_base().is_some())
        && let Some(element) = document.element_mut(node)
    {
        element.extra_mut().picture_base = None;
    }
}

/// Addresses in a document may be relative to something else now. Images keep
/// the pictures that they chose, also those that wait for the user:
/// <https://html.spec.whatwg.org/multipage/images.html#update-the-image-data>
pub fn base_changed(cx: &Cx, document: NodeId) {
    let Some(window) = cx.world.window_for(document) else { return };
    let loads = &window.loads;
    // Nothing chose a picture yet.
    let Some(old) = loads.base.take() else { return };
    let new = cx.world.base_url(document);
    loads.base.replace(Some(new.clone()));
    if super::location::is_same_document(&old, &new) {
        return;
    }
    let chosen: Vec<NodeId> = loads.started.borrow().keys().copied().collect();
    let is_affected = |node: &NodeId| {
        let is_free = {
            let tree = cx.world.document.borrow();
            tree.element(*node).is_some_and(|e| e.is_html("img") && e.picture_base().is_none())
        };
        // Those that did not choose yet will do so with the new addresses.
        let waiting = loads.waiting.borrow();
        let is_undecided =
            |(known, what): &(NodeId, What)| known == node && matches!(what, What::Planned(..));
        if !is_free || waiting.iter().any(is_undecided) {
            return false;
        }
        // Most pictures have whole addresses, which mean the same everywhere.
        has_choice(cx, *node)
            || mutation::attr(cx, *node, "src").is_some_and(|src| {
                let resolve = |base| cx.world.resolve_against(*node, base, &src);
                resolve(&old) != resolve(&new)
            })
    };
    let affected: Vec<NodeId> = chosen.into_iter().filter(is_affected).collect();
    let base: std::sync::Arc<str> = old.as_str().into();
    let mut tree = cx.world.document.borrow_mut();
    for node in affected {
        if let Some(element) = tree.element_mut(node) {
            element.extra_mut().picture_base = Some(base.clone());
        }
    }
}

fn source_of(cx: &Cx, node: NodeId, choice: &PictureChoice) -> Option<PictureSource> {
    let url = resolve(cx, node, &choice.address)?;
    Some(PictureSource::chosen(cx.world.document.borrow().element(node)?, url, choice))
}

/// The address of the picture that an `<img>` shows, as the page gives it.
pub fn address(cx: &Cx, node: NodeId) -> Option<String> {
    match has_choice(cx, node) {
        true => cx.view_of(node).picture_choice(node).map(|choice| choice.address),
        false => mutation::attr(cx, node, "src"),
    }
}

/// Whether an element has more to choose from than its `src`.
pub fn has_choice(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let Some(element) = document.element(node).filter(|element| element.is_html("img")) else { return false };
    let is_picture = |parent| document.element(parent).is_some_and(|parent| parent.is_html("picture"));
    element.attr("srcset").is_some() || document.parent(node).is_some_and(is_picture)
}

/// How many of the pixels of its picture are as wide as one of CSS.
pub fn density(cx: &Cx, node: NodeId) -> f64 {
    if !has_choice(cx, node) {
        return 1.0;
    }
    cx.view_of(node).picture_choice(node).map_or(1.0, |choice| choice.density)
}

/// Children came to a `<picture>`, or left it from before `next`.
pub fn offers_moved(cx: &mut Cx, parent: NodeId, nodes: &[NodeId], next: Option<NodeId>) {
    if super::html_name(cx, parent) != "picture" {
        return;
    }
    for node in nodes {
        match super::html_name(cx, *node).as_str() {
            "source" => {
                let is_child = cx.world.document.borrow().parent(*node) == Some(parent);
                if let Some(start) = if is_child { Some(*node) } else { next } {
                    offers_changed(cx, parent, start);
                }
            }
            // An image can keep its own srcset when leaving or entering a
            // picture. Reconcile the selected request before replacing it.
            "img" => src_changed(cx, *node),
            _ => {}
        }
    }
}

/// Visit the union of the old and new following siblings once, in final order.
pub fn source_reordered(cx: &mut Cx, parent: NodeId, source: NodeId, old_next: Option<NodeId>) {
    if super::html_name(cx, parent) != "picture" {
        return;
    }
    let start = cx.world.document.borrow().children(parent).find(|&id| id == source || Some(id) == old_next);
    if let Some(start) = start {
        offers_changed(cx, parent, start);
    }
}

/// What a `<picture>` offers to the images from `start` on changed.
pub fn offers_changed(cx: &mut Cx, picture: NodeId, start: NodeId) {
    let images: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        if !document.element(picture).is_some_and(|element| element.is_html("picture")) {
            return;
        }
        let after = document.children(picture).skip_while(|node| *node != start);
        after.filter(|node| document.element(*node).is_some_and(|e| e.is_html("img"))).collect()
    };
    for image in images {
        let Some(window) = cx.world.window_for(image) else { continue };
        use_current_base(cx, image);
        // Forgetting the choice also drops the displayed fallback. Keep it
        // when the edited offers still select the same pending replacement.
        let waiting = window.loads.waiting.borrow();
        let request = waiting.iter().find(|(node, _)| *node == image).map(|(_, what)| what);
        if matches!(request, None | Some(What::Next(_)))
            && let Some(choice) = window.view.unchanged_replacement(image)
            && let Some(selected) = source_of(cx, image, &choice)
        {
            // Layout or currentSrc can start the replacement before the
            // resize listener returns and screen_changed registers Next.
            // Leave the resize notification for that callback to consume.
            match request {
                Some(What::Next(pending)) if *pending == selected => continue,
                // A failed environmental request also leaves no Next. Keep
                // the displayed image while the same offer and policy apply.
                None if window.view.picture_loading(&selected) || window.view.picture_failed(&selected) => {
                    continue;
                }
                _ => {}
            }
        }
        window.view.choices_changed(image);
        // Editing a source need not change the selected request. In
        // particular an unsupported type can leave the fallback loading.
        // Compare the full request, including CORS and referrer policy.
        if let Some(selected) = image_source(cx, image) {
            let pending = matches!(request, Some(What::Picture(source, _) | What::Next(source))
                if *source == selected);
            if pending || planned_decode(cx, &window.loads, image, &selected) {
                continue;
            }
        }
        // Preserve promotion through successive edits until the microtask
        // selects the final fallback. A still-deferred image has no request.
        let resumed = match request {
            Some(What::Planned(_, Plan::Resumed)) => true,
            Some(What::Picture(source, false) | What::Next(source)) => {
                is_lazy(cx, image) && window.view.picture_loading(source)
            }
            _ => false,
        };
        drop(waiting);
        plan_image(cx, image, resumed);
    }
}

/// The screen changed, and images may show something else on it:
/// <https://html.spec.whatwg.org/multipage/images.html#reacting-to-environment-changes>
pub fn screen_changed(cx: &mut Cx) {
    let window = cx.window();
    let images: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let all = document.descendants(window.document.get());
        all.filter(|node| document.element(*node).is_some_and(|e| e.is_html("img"))).collect()
    };
    fit_all(cx, &window);
    for image in images.into_iter().filter(|image| has_choice(cx, *image)) {
        update_choice(cx, image);
    }
    // Observe a changed current request before another resize can select
    // the original URL again. A retained, displayed fallback is still valid.
    if !window.loads.decoding.borrow().is_empty() {
        decoded(cx, &HashMap::new());
    }
}

fn update_choice(cx: &Cx, image: NodeId) {
    let window = loads_of(cx, image);
    if let Some(next) = window.view.next_choice(image)
        && !window.loads.is_planned(image)
        && let Some(source) = source_of(cx, image, &next)
    {
        // An unfinished initial request transfers its load blocker and error
        // notification to the new candidate. Once settled, environmental
        // updates only report success, even when the old image was broken.
        let pending = window.loads.waiting.borrow().iter().find_map(|(node, what)| match what {
            What::Picture(_, required) if *node == image => Some(*required),
            _ => None,
        });
        if let Some(required) = pending
            && image_source(cx, image).as_ref() == Some(&source)
        {
            window.loads.wait(image, What::Picture(source, required));
        } else {
            window.loads.wait(image, What::Next(source));
        }
    }
}

pub fn allows_auto_sizes(element: &Element) -> bool {
    element.is_html("img")
        && element.attr("loading").is_some_and(|s| s.eq_ignore_ascii_case("lazy"))
        && element
            .attr("sizes")
            .is_some_and(|s| s.split(',').next().is_some_and(|first| first.eq_ignore_ascii_case("auto")))
}

fn auto_width(cx: &Cx, window: &Window, node: NodeId) -> Option<f64> {
    // No box means retain the last rendered width, or use the list's
    // fallback if there has never been one. Zero is a real width.
    (super::is_shown(cx, node) && !window.view.boxes(node).is_empty())
        .then(|| observers::content_size(cx, node)[0])
}

fn fit_all(cx: &Cx, window: &Window) {
    // Applying a width invalidates picture sizes. Finish the layout reads
    // first so the next image doesn't force another layout for each write.
    let widths: Vec<_> = window
        .loads
        .auto
        .borrow()
        .iter()
        .filter_map(|&node| auto_width(cx, window, node).map(|width| (node, width)))
        .collect();
    for (node, width) in widths {
        window.view.fit_picture(node, width);
    }
}

/// The window that waits for what an element loads.
fn loads_of(cx: &Cx, node: NodeId) -> std::rc::Rc<crate::window::Window> {
    cx.world.window_for(node).unwrap_or_else(|| cx.window())
}

/// Before the selection microtask (or lazy promotion), a decode already
/// records the request. Never match an earlier A in A-B-A.
fn planned_decode(cx: &Cx, loads: &Loads, node: NodeId, source: &PictureSource) -> bool {
    loads.is_planned(node)
        && loads.decoding.borrow().iter().any(|waiting| {
            waiting.node == node && &waiting.source == source && !superseded(cx, node, &waiting.selection)
        })
}

/// Recompute the candidate even when its request might be reusable: sizes
/// and descriptors can change its density without changing the resource.
pub fn src_changed(cx: &mut Cx, node: NodeId) {
    let Some(window) = cx.world.window_for(node) else { return };
    use_current_base(cx, node);
    window.view.choices_changed(node);
    let loads = &window.loads;
    let pending = loads.waiting.borrow().iter().find_map(|(id, what)| match what {
        What::Picture(source, _) if *id == node => Some(source.clone()),
        _ => None,
    });
    if pending.is_none() && (loads.decoding.borrow().is_empty() || !loads.is_planned(node)) {
        return request_image(cx, node);
    }
    // A new sizes=auto needs its measured width before comparing URLs.
    let auto =
        has_choice(cx, node) && cx.world.document.borrow().element(node).is_some_and(allows_auto_sizes);
    if !auto {
        loads.auto.borrow_mut().remove(&node);
    } else if !loads.auto.borrow().contains(&node) {
        prepare_auto(cx, node);
    }
    if let Some(source) = image_source(cx, node) {
        // Compare the full request, including CORS and referrer policy.
        // Completed images still queue a new load and failures can retry.
        if (pending.as_ref() == Some(&source) && window.view.picture(&source) == Picture::Loading)
            || planned_decode(cx, loads, node, &source)
        {
            return;
        }
    }
    request_image(cx, node);
}

/// <https://html.spec.whatwg.org/multipage/images.html#update-the-image-data>
pub fn image_changed(cx: &mut Cx, node: NodeId) {
    if cx.world.window_for(node).is_none() {
        return;
    }
    cx.view_of(node).choices_changed(node);
    request_image(cx, node);
}

fn request_image(cx: &mut Cx, node: NodeId) {
    plan_image(cx, node, false);
}

fn plan_image(cx: &mut Cx, node: NodeId, resumed: bool) {
    let window = loads_of(cx, node);
    use_current_base(cx, node);
    if window.loads.base.borrow().is_none() {
        let base = cx.world.base_url(window.document.get());
        window.loads.base.replace(Some(base));
    }
    window.loads.auto.borrow_mut().remove(&node);
    window.loads.forget(node);
    let current = Rc::new(());
    let previous = window.loads.started.borrow_mut().insert(node, current.clone());
    if refuses(cx, node) {
        window.loads.wait(node, What::Refused);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        return;
    }
    let source = image_source(cx, node);
    if let Some(available) = &source
        && window.view.has_picture(available)
    {
        // Reassigning an available image queues a fresh load event, but
        // does not break a decode of that same request. Never revive an
        // older decode after a trip through a different source.
        if let Some(previous) = previous {
            for waiting in window.loads.decoding.borrow_mut().iter_mut() {
                if waiting.node == node
                    && &waiting.source == available
                    && waiting.selection.as_ref().is_some_and(|old| Rc::ptr_eq(old, &previous))
                {
                    waiting.selection = Some(current.clone());
                }
            }
        }
        // Responsive choices still need the selection checkpoint: another
        // microtask can change the source list or the measured auto width.
        if !has_choice(cx, node) {
            let cause = super::policy::cause(cx, None);
            return ask(cx, node, available.clone(), cause, !is_lazy(cx, node));
        }
    }
    // Whether that is a valid address shows later.
    if source.is_none() {
        cx.view_of(node).discard_picture_size(node);
    }
    if source.is_some() || mutation::attr(cx, node, address_name(cx, node)).is_some() || resumed {
        let Ok(target) = cx.wrap(node) else { return };
        let plan = match (is_lazy(cx, node), resumed) {
            (false, _) => Plan::Eager,
            (true, true) => Plan::Resumed,
            (true, false) => Plan::Lazy,
        };
        window.loads.wait(node, What::Planned(super::policy::cause(cx, None), plan));
        // Adoption or replacement can queue another selection before this
        // checkpoint. Only its own microtask may consume the new plan.
        queue_microtask(cx, vec![target], move |cx, values| {
            if let Some(node) = cx.node_of(values[0])
                && selection(cx, node).is_some_and(|now| Rc::ptr_eq(&now, &current))
            {
                start_picture(cx, node);
            }
        });
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// Adoption ends the old document's request, even when the destination
/// has no window. Merely detaching an image does not release its load delay.
pub fn leaving_document(cx: &Cx, node: NodeId) {
    let Some(window) = cx.world.window_for(node) else { return };
    window.loads.forget(node);
    window.loads.started.borrow_mut().remove(&node);
    use_current_base(cx, node);
    window.loads.auto.borrow_mut().remove(&node);
    window.view.discard_picture_size(node);
    window.view.choices_changed(node);
}

/// An image came to a document. That alone does not load it again.
pub fn image_connected(cx: &mut Cx, node: NodeId) {
    let is_known = loads_of(cx, node).loads.started.borrow().contains_key(&node);
    if !is_known {
        image_changed(cx, node);
    }
}

/// An `<object>` shows a picture, as the answer to its request says.
pub fn picture_came(cx: &mut Cx, node: NodeId, mut response: Response) {
    if let (Some(source), Some(window)) = (image_source(cx, node), cx.world.window_for(node)) {
        // Navigations may have any answer, but the page may not read those of others.
        let before = response.before.iter().map(|(url, _)| url);
        if before.chain([&response.url]).any(|url| url.origin() != window.origin) {
            response.kind = ResponseKind::Opaque;
        }
        cx.view_of(node).give_picture(&source, response);
    }
    image_connected(cx, node);
}

fn selection(cx: &Cx, node: NodeId) -> Option<Rc<()>> {
    loads_of(cx, node).loads.started.borrow().get(&node).cloned()
}

fn superseded(cx: &Cx, node: NodeId, previous: &Option<Rc<()>>) -> bool {
    previous.as_ref().is_some_and(|old| selection(cx, node).is_none_or(|now| !Rc::ptr_eq(old, &now)))
}

/// Tells an element soon that it has nothing to load.
fn fail(cx: &mut Cx, node: NodeId) {
    if mutation::attr(cx, node, address_name(cx, node)).is_some()
        && let Ok(target) = cx.wrap(node)
    {
        let previous = selection(cx, node);
        cx.queue(vec![target], move |cx, values| {
            if !superseded(cx, node, &previous) {
                _ = events::fire(cx, values[0], "error", false, false);
            }
        });
    }
}

/// Whether what an element shows can wait until the user comes near.
/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#will-lazy-load-element-steps>
fn is_lazy(cx: &Cx, node: NodeId) -> bool {
    let is_wanted = mutation::attr(cx, node, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
    // Without scripts, it would tell the server how far someone scrolled.
    is_wanted && cx.world.window_for(node).is_some_and(|window| window.scripts_run())
}

/// Remembers a lazy element. Returns false if it is not one.
pub fn put_off(cx: &Cx, node: NodeId, what: Lazy) -> bool {
    let window = loads_of(cx, node);
    window.loads.lazy.borrow_mut().retain(|(known, ..)| *known != node);
    if !is_lazy(cx, node) {
        return false;
    }
    window.loads.lazy.borrow_mut().push((node, what, super::policy::cause(cx, None)));
    window.loads.seen.take();
    cx.world.embedder.wake_for_frame();
    true
}

/// Loads what lazy elements show, for those that the user may soon see.
pub fn look_around(cx: &mut Cx) {
    let window = cx.window();
    // A frame may move together with what is around it.
    let around = window.navigable.around().last().and_then(|top| top.window());
    let outer = around.map_or([0; 2], |top| top.view.layout_number());
    let now = [window.view.layout_number(), outer];
    let previous = window.loads.seen.replace(now);
    if previous == now {
        return;
    }
    if previous[0][0] != now[0][0] {
        fit_all(cx, &window);
        let images: Vec<_> = window.loads.auto.borrow().iter().copied().collect();
        for image in images {
            update_choice(cx, image);
        }
    }
    let nodes: Vec<NodeId> = window.loads.lazy.borrow().iter().map(|(node, ..)| *node).collect();
    for node in nodes {
        if observers::is_near(cx, node, NEAR) {
            come_near(cx, node);
        }
    }
}

/// Whether a frame still waits for the user to come near.
pub fn is_frame_waiting(cx: &Cx, node: NodeId) -> bool {
    let window = loads_of(cx, node);
    let lazy = window.loads.lazy.borrow();
    lazy.iter().any(|(known, what, _)| *known == node && matches!(what, Lazy::Frame(_)))
}

/// A frame goes elsewhere before it was near.
pub fn forget_frame(cx: &Cx, node: NodeId) {
    loads_of(cx, node).loads.lazy.borrow_mut().retain(|(known, ..)| *known != node);
}

/// A video has another poster, or came to a document. Without `loading=lazy`,
/// it is loaded once it is laid out.
pub fn poster_changed(cx: &mut Cx, node: NodeId) {
    if cx.world.window_for(node).is_none() {
        return;
    }
    loads_of(cx, node).loads.forget(node);
    let address = mutation::attr(cx, node, "poster").filter(|poster| !poster.trim().is_empty());
    let Some(url) = address.and_then(|address| cx.world.resolve(node, &address)) else { return };
    let source = cx.world.document.borrow().element(node).map(|element| PictureSource::of(element, url));
    if let Some(source) = source {
        let is_marked = cx.world.document.borrow().element(node).is_some_and(|e| e.attr("loading").is_some());
        if !put_off(cx, node, Lazy::Poster(source.clone())) && is_marked {
            // Where no scripts run, nothing waits.
            cx.view_of(node).picture_for(&source, super::policy::cause(cx, None));
        }
    }
}

/// A change to loading can affect a planned request, but not the delay
/// already chosen when fetching or deferring an image.
pub fn hurry(cx: &mut Cx, node: NodeId) {
    let lazy = is_lazy(cx, node);
    let window = loads_of(cx, node);
    if !lazy && window.loads.auto.borrow_mut().remove(&node) {
        window.view.choices_changed(node);
    }
    for (id, what) in window.loads.waiting.borrow_mut().iter_mut() {
        if *id == node
            && let What::Planned(_, plan) = what
        {
            if *plan != Plan::Resumed {
                *plan = if lazy { Plan::Lazy } else { Plan::Eager };
            }
            return;
        }
    }
    if !lazy {
        come_near(cx, node);
    }
}

fn come_near(cx: &mut Cx, node: NodeId) {
    let window = loads_of(cx, node);
    let found = window.loads.lazy.borrow().iter().position(|(known, ..)| *known == node);
    let Some(at) = found else { return };
    let (_, what, cause) = window.loads.lazy.borrow_mut().remove(at);
    // Visibility was checked after fitting the whole batch. Eager
    // promotion instead uses the fallback list and needs no layout.
    match what {
        Lazy::Image => {
            // Promotion can run after a resize but before its rendering
            // update. The resumed request owns that selection's load event.
            let next = has_choice(cx, node).then(|| window.view.next_choice(node)).flatten();
            let source = match next {
                Some(choice) => source_of(cx, node, &choice),
                None => image_source(cx, node),
            };
            match source {
                Some(source) => ask(cx, node, source, cause, false),
                None => fail(cx, node),
            }
        }
        Lazy::Poster(source) => {
            cx.view_of(node).picture_for(&source, cause);
        }
        Lazy::Frame(load) => super::navigable::come_near(cx, node, load),
    }
}

fn prepare_auto(cx: &Cx, node: NodeId) {
    if has_choice(cx, node) && cx.world.document.borrow().element(node).is_some_and(allows_auto_sizes) {
        let window = loads_of(cx, node);
        window.loads.auto.borrow_mut().insert(node);
        if let Some(width) = auto_width(cx, &window, node) {
            window.view.initial_picture_width(node, width);
        }
    }
}

/// Asks for a picture as it is wanted now.
fn start_picture(cx: &mut Cx, node: NodeId) {
    let window = loads_of(cx, node);
    let Some((cause, plan)) = window.loads.take_planned(node) else { return };
    prepare_auto(cx, node);
    let source = image_source(cx, node);
    let is_known = source.as_ref().is_some_and(|source| cx.view_of(node).has_picture(source));
    if is_known && window.loads.auto.borrow().contains(&node) {
        // A cache hit won't advance the image generation to refresh layout.
        window.view.choices_changed(node);
    }
    let can_fail = source.is_none() && super::is_shown(cx, node);
    if plan != Plan::Resumed && !is_known && !can_fail && put_off(cx, node, Lazy::Image) {
        return;
    }
    match source {
        Some(source) => ask(cx, node, source, cause, plan == Plan::Eager),
        None => fail(cx, node),
    }
}

fn ask(cx: &Cx, node: NodeId, source: PictureSource, cause: Cause, is_needed: bool) {
    cx.view_of(node).picture_for(&source, cause);
    loads_of(cx, node).loads.wait(node, What::Picture(source, is_needed));
    cx.world.embedder.wake_after(std::time::Duration::ZERO);
}

pub fn is_stylesheet(cx: &Cx, node: NodeId) -> bool {
    let rel = mutation::attr(cx, node, "rel").unwrap_or_default().to_ascii_lowercase();
    rel.split_ascii_whitespace().any(|word| word == "stylesheet")
}

pub fn link_changed(cx: &mut Cx, node: NodeId) {
    if !super::is_shown(cx, node) {
        return;
    }
    cx.view_of(node).sheets_changed();
    super::rendering::sheet_added(cx, node, false);
    if is_stylesheet(cx, node) && mutation::attr(cx, node, "href").is_some_and(|h| !h.is_empty()) {
        loads_of(cx, node).loads.wait(node, What::Sheet);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        return;
    }
    let rel = mutation::attr(cx, node, "rel").unwrap_or_default().to_ascii_lowercase();
    if rel.split_ascii_whitespace().any(|word| word == "modulepreload")
        && let Some(url) = mutation::attr(cx, node, "href").and_then(|h| cx.world.resolve(node, &h))
    {
        let options = super::script::Options::of(cx, node, false);
        super::script::preload_module(cx, &url, options);
        loads_of(cx, node).loads.wait(node, What::Module(url));
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        return;
    }
    super::hints::follow(cx, node, &rel);
}

/// Tells an element once something that it asked for early is there.
pub fn wait_for(cx: &Cx, node: NodeId, request: Request) {
    loads_of(cx, node).loads.wait(node, What::Preload(request.into()));
    cx.world.embedder.wake_after(std::time::Duration::ZERO);
}

pub fn style_changed(cx: &mut Cx, node: NodeId) {
    if super::is_shown(cx, node) {
        let text = cx.world.document.borrow().text_content(node);
        if !super::policy::allows_inline(cx, node, Inline::Style, &text) {
            cx.view_of(node).sheets_changed();
            if let Ok(target) = cx.wrap(node) {
                cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
            }
            return;
        }
        cx.view_of(node).sheets_changed();
        super::rendering::sheet_added(cx, node, false);
        let has_imports = !imports(&text).is_empty();
        let window = loads_of(cx, node);
        if has_imports
            && window.loads.has_style(node)
            && let Ok(target) = cx.wrap(node)
        {
            // What it said before is there, whatever becomes of the imports.
            cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "load", false, false));
        }
        window.loads.wait(node, if has_imports { What::Sheet } else { What::Style });
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// Never fall back to the caller's view for an inactive document.
fn active_image_window(cx: &Cx, node: NodeId) -> Option<Rc<Window>> {
    let window = cx.world.window_for(node)?;
    (window.document.get() == cx.world.info_document(node)
        && !window.navigable.is_gone()
        && super::navigation::is_active(&window))
    .then_some(window)
}

/// `image.decode()`
pub fn decode(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let request = active_image_window(cx, node).and_then(|window| {
        if window.loads.is_planned(node) {
            prepare_auto(cx, node);
        }
        image_source(cx, node).map(|source| (window, source, selection(cx, node)))
    });
    // Finish source selection and any layout it needs before allocating the
    // promise. Publish it directly to a traced list or microtask.
    let promise = cx.vm.new_host_promise();
    match request {
        Some((window, source, selection)) => {
            window.loads.decoding.borrow_mut().push(Decoding { node, selection, source, promise });
            cx.world.embedder.wake_after(std::time::Duration::ZERO);
        }
        // Even an initial failure is checked in the decode microtask.
        None => queue_microtask(cx, vec![promise.into()], |cx, values| {
            if let Value::Object(promise) = values[0] {
                settle(cx, promise, false);
            }
        }),
    }
    Ok(promise.into())
}

/// Nothing is decoded for a window anymore.
pub fn give_up(cx: &mut Cx, window: &Window) {
    for waiting in window.loads.decoding.borrow().iter() {
        settle(cx, waiting.promise, false);
    }
    window.loads.decoding.borrow_mut().clear();
}

fn settle(cx: &mut Cx, promise: ObjectId, has_worked: bool) {
    let result = match has_worked {
        true => Ok(Value::Undefined),
        false => Err(cx.new_exception("EncodingError", "The picture cannot be decoded")),
    };
    cx.vm.settle_promise(promise, result);
}

/// Tells those who wait for a picture, unless it still loads.
fn decoded(cx: &mut Cx, failed: &HashMap<NodeId, Rc<()>>) {
    let window = cx.window();
    // Creating an exception can collect garbage. Leave promises and detached
    // nodes in the traced list until every settlement has been queued.
    let mut keep = Vec::new();
    for waiting in window.loads.decoding.borrow().iter() {
        if active_image_window(cx, waiting.node).is_none_or(|owner| !Rc::ptr_eq(&owner, &window))
            || superseded(cx, waiting.node, &waiting.selection)
            || failed.get(&waiting.node).is_some_and(|selection| {
                waiting.selection.as_ref().is_some_and(|old| Rc::ptr_eq(old, selection))
            })
            // A resize can change a deferred source without changing any attributes.
            || image_source(cx, waiting.node).as_ref() != Some(&waiting.source)
        {
            settle(cx, waiting.promise, false);
            keep.push(false);
            continue;
        }
        // A handler can queue another cached load for the next batch.
        // A resize can also check decodes before progress delivers it.
        let pending = window.loads.is_planned(waiting.node)
            || window.loads.waiting.borrow().iter().any(|(id, what)| {
                *id == waiting.node
                    && matches!(what, What::Picture(request, _) | What::Next(request)
                        if *request == waiting.source)
            });
        let state = if pending { Picture::Loading } else { window.view.picture(&waiting.source) };
        keep.push(state == Picture::Loading);
        if state != Picture::Loading {
            settle(cx, waiting.promise, state != Picture::Failed);
        }
    }
    let mut keep = keep.into_iter();
    window.loads.decoding.borrow_mut().retain(|_| keep.next().unwrap());
}

/// Sends the events of what finished loading.
pub fn progress(cx: &mut Cx) {
    let window = cx.window();
    // GC roots also include decodes whose images have since been adopted.
    // Only start requests planned by this window.
    let planned: Vec<_> = window
        .loads
        .waiting
        .borrow()
        .iter()
        .filter_map(|(node, what)| matches!(what, What::Planned(..)).then_some(*node))
        .collect();
    planned.into_iter().for_each(|node| start_picture(cx, node));
    let waiting = window.loads.waiting.take();
    window.loads.dispatching.borrow_mut().extend(waiting.iter().map(|(node, _)| *node));
    let mut done = Vec::new();
    let mut failed = HashMap::new();
    for (node, what) in waiting {
        let result = match &what {
            What::Picture(source, required)
                if has_choice(cx, node) && image_source(cx, node).as_ref() != Some(source) =>
            {
                // Progress may run before the resize callback. Transfer the
                // initial request here if selection has already advanced.
                if let Some(next) = cx.view_of(node).next_choice(node)
                    && let Some(next) = source_of(cx, node, &next)
                {
                    cx.window().loads.wait(node, What::Picture(next, *required));
                    cx.world.embedder.wake_after(std::time::Duration::ZERO);
                }
                continue;
            }
            What::Picture(source, _) => match cx.view().picture(source) {
                Picture::Loading => None,
                Picture::Failed => Some(false),
                Picture::Loaded(..) => Some(true),
            },
            What::Next(source) => match cx.view().picture(source) {
                Picture::Loading => None,
                // A resize back to the displayed source doesn't start a
                // request. Don't deliver the abandoned candidate's event.
                Picture::Failed => continue,
                Picture::Loaded(..) if image_source(cx, node).as_ref() != Some(source) => continue,
                Picture::Loaded(..) => Some(true),
            },
            What::Planned(..) => None,
            // It can have another address by now.
            What::Refused if !refuses(cx, node) => continue,
            What::Refused => Some(false),
            What::Module(url) => super::script::module_state(cx, url),
            What::Preload(request) => cx.view_of(node).preload_state(request),
            What::Sheet => cx.view_of(node).sheet_state(node),
            What::Style => Some(true),
        };
        match result {
            Some(ok) => {
                let previous = cx.window().loads.started.borrow().get(&node).cloned();
                if !ok && matches!(what, What::Picture(..)) {
                    cx.view_of(node).discard_picture_size(node);
                    // An error listener can retry the same URL on another
                    // element before we settle promises. The shared cache
                    // then describes the retry, not this failed selection.
                    if let Some(selection) = &previous {
                        failed.insert(node, selection.clone());
                    }
                }
                done.push((node, ok, previous));
            }
            None => cx.window().loads.waiting.borrow_mut().push((node, what)),
        }
    }
    for (node, ok, previous) in done {
        // An earlier handler in this batch may have changed the selection.
        if previous.is_some()
            && (active_image_window(cx, node).is_none_or(|owner| !Rc::ptr_eq(&owner, &window))
                || superseded(cx, node, &previous))
        {
            continue;
        }
        // An `<embed>` does not tell that it has nothing to show.
        if !ok && super::html_name(cx, node) == "embed" {
            continue;
        }
        if !ok {
            super::navigable::picture_failed(cx, node);
        }
        events::fire_at(cx, node, if ok { "load" } else { "error" }, false, false);
    }
    window.loads.dispatching.borrow_mut().clear();
    // Event listeners run microtask checkpoints. A listener on the first
    // cached image must not flush successful decodes for the rest of the
    // batch before it can replace their requests.
    decoded(cx, &failed);
}
