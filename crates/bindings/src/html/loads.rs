//! Pictures and style sheets that elements load. The engine loads them; this
//! only tells the elements once it is done.

use crate::dom::{events, mutation};
use crate::embedder::{Picture, PictureSource, Request};
use crate::streams::queue_microtask;
use crate::webidl::Cx;
use spook_dom::{Element, Namespace, NodeId};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_net::policies::{Cause, Inline};
use std::cell::RefCell;
use url::Url;

enum What {
    /// Not asked for yet, as the script may still change other attributes.
    Planned(Cause),
    Picture(PictureSource),
    Sheet,
    Module(Url),
    Preload(Box<Request>),
}

/// Elements that will get a `load` or `error` event.
#[derive(Default)]
pub struct Loads(RefCell<Vec<(NodeId, What)>>, RefCell<Vec<Decoding>>);

/// Someone who waits until the picture of an element can be drawn.
struct Decoding {
    node: NodeId,
    source: PictureSource,
    promise: ObjectId,
}

impl Loads {
    pub fn nodes(&self) -> Vec<NodeId> {
        let decoding = self.1.borrow();
        let nodes = decoding.iter().map(|waiting| waiting.node);
        self.0.borrow().iter().map(|(node, _)| *node).chain(nodes).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty() && self.1.borrow().is_empty()
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.1.borrow().iter().for_each(|waiting| tracer.object(waiting.promise));
    }

    /// Whether the page is not complete without one of them.
    pub fn delay_load(&self) -> bool {
        self.0.borrow().iter().any(|(_, what)| !matches!(what, What::Preload(_) | What::Module(_)))
    }

    /// Whether a picture will be asked for soon.
    pub fn is_planned(&self, node: NodeId) -> bool {
        self.0.borrow().iter().any(|(known, what)| *known == node && matches!(what, What::Planned(_)))
    }

    fn take_planned(&self, node: NodeId) -> Option<Cause> {
        let mut waiting = self.0.borrow_mut();
        let is_it = |(known, what): &(NodeId, What)| *known == node && matches!(what, What::Planned(_));
        let at = waiting.iter().position(is_it)?;
        match waiting.remove(at).1 {
            What::Planned(cause) => Some(cause),
            _ => None,
        }
    }

    fn wait(&self, node: NodeId, what: What) {
        let mut waiting = self.0.borrow_mut();
        waiting.retain(|(known, _)| *known != node);
        waiting.push((node, what));
    }
}

/// Whether an element of this name loads a picture and tells about that.
pub fn is_image(element: &Element) -> bool {
    match element.namespace {
        Namespace::Svg => matches!(element.name.as_str(), "image" | "feImage"),
        _ => element.is_html("img") || element.is_html("input") && element.input_type() == "image",
    }
}

/// The picture that an `<img>` or an `<image>` in SVG shows.
pub fn image_source(cx: &Cx, node: NodeId) -> Option<PictureSource> {
    if super::html_name(cx, node).is_empty() {
        let address = crate::svg::animated::address(cx, node)?;
        // That is an element of the page.
        let address = Some(address).filter(|a| !a.trim().is_empty() && !a.trim().starts_with('#'))?;
        let url = cx.world.resolve(node, &address)?;
        return Some(PictureSource::of(cx.world.document.borrow().element(node)?, url));
    }
    let own = mutation::attr(cx, node, "src").filter(|s| !s.trim().is_empty());
    let is_from_set = own.is_none();
    let source = own.or_else(|| {
        let set = mutation::attr(cx, node, "srcset")?;
        set.split_ascii_whitespace().next().map(|s| s.trim_end_matches(',').to_owned())
    })?;
    let url = cx.world.resolve(node, &source)?;
    let source = PictureSource::of(cx.world.document.borrow().element(node)?, url);
    Some(PictureSource { is_from_set, ..source })
}

/// The window that waits for what an element loads.
fn loads_of(cx: &Cx, node: NodeId) -> std::rc::Rc<crate::window::Window> {
    cx.world.window_for(node).unwrap_or_else(|| cx.window())
}

/// <https://html.spec.whatwg.org/multipage/images.html#update-the-image-data>
pub fn image_changed(cx: &mut Cx, node: NodeId) {
    if cx.world.window_for(node).is_none() {
        return;
    }
    if image_source(cx, node).is_some() {
        let Ok(target) = cx.wrap(node) else { return };
        loads_of(cx, node).loads.wait(node, What::Planned(super::policy::cause(cx, None)));
        queue_microtask(cx, vec![target], |cx, values| {
            if let Some(node) = cx.node_of(values[0]) {
                start_picture(cx, node);
            }
        });
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    } else if mutation::attr(cx, node, "src").is_some()
        && let Ok(target) = cx.wrap(node)
    {
        cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
    }
}

/// Asks for a picture as it is wanted now.
fn start_picture(cx: &mut Cx, node: NodeId) {
    let window = loads_of(cx, node);
    let Some(cause) = window.loads.take_planned(node) else { return };
    if let Some(source) = image_source(cx, node) {
        cx.view_of(node).picture_for(&source, cause);
        window.loads.wait(node, What::Picture(source));
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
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
        loads_of(cx, node).loads.wait(node, What::Sheet);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// `image.decode()`
pub fn decode(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let window = loads_of(cx, node);
    let promise = cx.vm.new_host_promise();
    match image_source(cx, node) {
        Some(source) => {
            window.loads.1.borrow_mut().push(Decoding { node, source, promise });
            cx.world.embedder.wake_after(std::time::Duration::ZERO);
        }
        None => settle(cx, promise, false),
    }
    Ok(promise.into())
}

fn settle(cx: &mut Cx, promise: ObjectId, has_worked: bool) {
    let result = match has_worked {
        true => Ok(Value::Undefined),
        false => Err(cx.new_exception("EncodingError", "The picture cannot be decoded")),
    };
    cx.vm.settle_promise(promise, result);
}

/// Tells those who wait for a picture, unless it still loads.
fn decoded(cx: &mut Cx) {
    let window = cx.window();
    for waiting in window.loads.1.take() {
        let source = image_source(cx, waiting.node);
        let state = match &source {
            _ if window.loads.is_planned(waiting.node) => Picture::Loading,
            Some(source) if *source == waiting.source => cx.view().picture(source),
            // The element shows another one by now.
            _ => Picture::Failed,
        };
        match state {
            Picture::Loading => window.loads.1.borrow_mut().push(waiting),
            _ => settle(cx, waiting.promise, state != Picture::Failed),
        }
    }
}

/// Sends the events of what finished loading.
pub fn progress(cx: &mut Cx) {
    let planned = cx.window().loads.nodes();
    planned.into_iter().for_each(|node| start_picture(cx, node));
    decoded(cx);
    let waiting = cx.window().loads.0.take();
    let mut done = Vec::new();
    for (node, what) in waiting {
        let result = match &what {
            What::Picture(source) => match cx.view().picture(source) {
                Picture::Loading => None,
                Picture::Failed => Some(false),
                Picture::Loaded(..) => Some(true),
            },
            What::Planned(_) => None,
            What::Module(url) => super::script::module_state(cx, url),
            What::Preload(request) => cx.view_of(node).preload_state(request),
            What::Sheet => cx.view_of(node).sheet_state(node),
        };
        match result {
            Some(ok) => done.push((node, ok)),
            None => cx.window().loads.0.borrow_mut().push((node, what)),
        }
    }
    for (node, ok) in done {
        events::fire_at(cx, node, if ok { "load" } else { "error" }, false, false);
    }
}
