//! Pictures and style sheets that elements load. The engine loads them; this
//! only tells the elements once it is done.

use crate::dom::{events, mutation};
use crate::embedder::{Picture, PictureSource, Request};
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_net::policies::Inline;
use std::cell::RefCell;
use url::Url;

enum What {
    Picture(PictureSource),
    Sheet,
    Module(Url),
    Preload(Box<Request>),
}

/// Elements that will get a `load` or `error` event.
#[derive(Default)]
pub struct Loads(RefCell<Vec<(NodeId, What)>>);

impl Loads {
    pub fn nodes(&self) -> Vec<NodeId> {
        self.0.borrow().iter().map(|(node, _)| *node).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }

    fn wait(&self, node: NodeId, what: What) {
        let mut waiting = self.0.borrow_mut();
        waiting.retain(|(known, _)| *known != node);
        waiting.push((node, what));
    }
}

/// The picture that an `<img>` shows.
pub fn image_source(cx: &Cx, node: NodeId) -> Option<PictureSource> {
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

pub fn image_changed(cx: &mut Cx, node: NodeId) {
    if cx.world.window_for(node).is_none() {
        return;
    }
    if let Some(source) = image_source(cx, node) {
        // Asking starts to load it.
        cx.view_of(node).picture_for(&source, super::policy::cause(cx, None));
        loads_of(cx, node).loads.wait(node, What::Picture(source));
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    } else if mutation::attr(cx, node, "src").is_some()
        && let Ok(target) = cx.wrap(node)
    {
        cx.queue(vec![target], |cx, values| _ = events::fire(cx, values[0], "error", false, false));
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
            return;
        }
        cx.view_of(node).sheets_changed();
        loads_of(cx, node).loads.wait(node, What::Sheet);
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
}

/// Sends the events of what finished loading.
pub fn progress(cx: &mut Cx) {
    let waiting = cx.window().loads.0.take();
    let mut done = Vec::new();
    for (node, what) in waiting {
        let result = match &what {
            What::Picture(source) => match cx.view().picture(source) {
                Picture::Loading => None,
                Picture::Failed => Some(false),
                Picture::Loaded(..) => Some(true),
            },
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
