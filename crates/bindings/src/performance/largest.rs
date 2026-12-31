//! The largest text or picture of a page, which tells when most of it was there:
//! <https://w3c.github.io/largest-contentful-paint/>
//!
//! Pages are only searched while an observer asks for this.
//!
//! Known gap: observers that come late hear of what is the largest by then, with
//! the time of the last frame, and of nothing once the user did something.

use super::entries::Entry;
use super::{add_largest, node_in_document, to_json};
use crate::cssom::observers;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::NodeId;
use spook_js::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

/// Pages with more to see than this are not looked at any further.
const MOST: usize = 10_000;
/// How much of a `data:` address is told, which could be all of a picture.
const DATA: usize = 100;

/// What a window knows about that.
#[derive(Default)]
pub struct Largest {
    /// What has been seen. Nothing counts again when it grows or changes.
    known: RefCell<HashSet<(NodeId, u64)>>,
    size: Cell<f64>,
    is_observed: Cell<bool>,
    is_over: Cell<bool>,
}

impl Largest {
    pub fn is_wanted(&self) -> bool {
        self.is_observed.get() && !self.is_over.get()
    }

    /// Takes note of whether there are observers. Returns whether there are the
    /// first ones, for whom to look at what is there already.
    pub fn observe(&self, is_observed: bool) -> bool {
        !self.is_observed.replace(is_observed) && self.is_wanted()
    }

    /// The user did something. What shows from now on may be because of that.
    pub fn stop(&self) {
        if !self.is_over.replace(true) {
            self.known.take();
        }
    }
}

/// What an entry of a text or picture knows apart from what all do.
pub struct Content {
    size: f64,
    id: String,
    url: String,
    node: NodeId,
}

/// Looks for something larger in the frame that was just made.
pub fn look(cx: &mut Cx) {
    let window = cx.window();
    let largest = &window.timeline.largest;
    let shown = window.view.shown_content(&|node, key| largest.known.borrow().contains(&(node, key)));
    let Some((at, shown)) = shown else { return };
    let [width, height] = window.view.viewport();
    let root = window.document.get();
    let mut best: Option<(f64, _)> = None;
    for content in shown {
        let Some(seen) = observers::shown_part(cx, content.node, content.rect) else { continue };
        let area = seen.width * seen.height;
        if area <= 0.0 {
            continue;
        }
        largest.known.borrow_mut().insert((content.node, content.key));
        // A picture behind everything is no content, and shadow trees keep
        // theirs to themselves.
        let is_backdrop = content.url.is_some() && area >= width * height;
        if is_backdrop || cx.world.document.borrow().root_of(content.node) != root {
            continue;
        }
        let size = (area * content.scale).round();
        if size > best.as_ref().map_or(largest.size.get(), |(best, _)| *best) {
            best = Some((size, content));
        }
    }
    if largest.known.borrow().len() > MOST {
        largest.stop();
    }
    let Some((size, content)) = best else { return };
    largest.size.set(size);
    let mut url = content.url.unwrap_or_default();
    if url.starts_with("data:")
        && let Some((end, _)) = url.char_indices().nth(DATA)
    {
        url.truncate(end);
    }
    let id = crate::dom::mutation::attr(cx, content.node, "id").unwrap_or_default();
    let at = window.rendering.begun().map_or(at, |begun| at.max(begun));
    let content = Content { size, id, url, node: content.node };
    let entry = Entry::of_content(window.timeline.time_of(at), content);
    if let Ok(object) = cx.create("LargestContentfulPaint", entry) {
        add_largest(cx, object);
    }
}

fn content<T>(cx: &mut Cx, get: impl FnOnce(&Content) -> T) -> JsResult<T> {
    let entry = cx.state::<Entry>()?;
    match &entry.content {
        Some(content) => Ok(get(content)),
        None => cx.type_error("This is about no content"),
    }
}

pub const PAINT: Interface = interface("LargestContentfulPaint").extends("PerformanceEntry").members(&[
    Get("renderTime", |cx| Ok(cx.state::<Entry>()?.start.into())),
    // Pictures are only looked for in frames, so this is when one was both
    // loaded and in the document.
    Get("loadTime", |cx| {
        let is_picture = content(cx, |content| !content.url.is_empty())?;
        Ok(if is_picture { cx.state::<Entry>()?.start } else { 0.0 }.into())
    }),
    Get("size", |cx| Ok(content(cx, |content| content.size)?.into())),
    Get("id", |cx| {
        let id = content(cx, |content| content.id.clone())?;
        cx.new_string(&id)
    }),
    Get("url", |cx| {
        let url = content(cx, |content| content.url.clone())?;
        cx.new_string(&url)
    }),
    Get("element", |cx| {
        let node = content(cx, |content| content.node)?;
        node_in_document(cx, Some(node))
    }),
    Get("paintTime", |cx| Ok(cx.state::<Entry>()?.start.into())),
    // Nobody tells when the screen shows it.
    Get("presentationTime", |_| Ok(Value::Null)),
    Method("toJSON", 0, |cx| {
        to_json(cx, &["renderTime", "loadTime", "size", "id", "url", "paintTime", "presentationTime"])
    }),
]);
