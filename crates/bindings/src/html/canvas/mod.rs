//! <https://html.spec.whatwg.org/multipage/canvas.html>
//!
//! Known gaps: anything but the 2D context, `OffscreenCanvas`, filters, and
//! drawing SVG pictures.

mod context;
mod ink;
mod path;
mod pixels;

pub use context::{CONTEXT, TEXT_METRICS};
pub use ink::{CANVAS_GRADIENT, CANVAS_PATTERN};
pub use path::PATH_2D;
pub use pixels::IMAGE_DATA;

use crate::dom::mutation;
use crate::fetch::blob::{self, Blob};
use crate::html::encoding::to_base64;
use crate::html::reflect::parse_integer;
use crate::webidl::Cx;
use context::Context;
use spook_dom::NodeId;
use spook_graphics::Surface;
use spook_js::{JsResult, Value};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

/// The most memory that a page's canvases may take together.
const MAX_BYTES: usize = 1 << 29;

pub type SharedSurface = Arc<Mutex<Surface>>;

/// The canvases of a document that can be drawn on.
pub type Surfaces = std::cell::RefCell<Vec<Weak<Mutex<Surface>>>>;

fn size(cx: &Cx, node: NodeId) -> [u32; 2] {
    let side = |name, default| {
        let value = mutation::attr(cx, node, name).and_then(|text| parse_integer(&text));
        value.and_then(|n| u32::try_from(n).ok()).unwrap_or(default)
    };
    [side("width", 300), side("height", 150)]
}

/// A blank surface, which nothing can be drawn on if memory runs out.
fn blank(cx: &Cx, [width, height]: [u32; 2]) -> Surface {
    let mut surfaces = cx.world.surfaces.borrow_mut();
    surfaces.retain(|surface| surface.strong_count() > 0);
    let bytes = |surface: &Weak<Mutex<Surface>>| {
        surface.upgrade().map_or(0, |surface| surface.lock().map_or(0, |surface| surface.bytes()))
    };
    let used: usize = surfaces.iter().map(bytes).sum();
    let wanted = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if used.saturating_add(wanted) > MAX_BYTES {
        Surface::unusable(width, height)
    } else {
        Surface::new(width, height)
    }
}

/// The context that a canvas has already.
fn context_of(cx: &Cx, canvas: Value) -> Option<Rc<Context>> {
    let platform = cx.world.platform(cx.vm, canvas)?;
    let context = platform.cache.borrow().iter().find(|(name, _)| *name == "context").map(|(_, v)| *v)?;
    cx.state_of(context)
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-getcontext>
pub fn get_context(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx.string(0)? != "2d" {
        return Ok(Value::Null);
    }
    cx.cached("context", |cx| {
        let surface = blank(cx, size(cx, node));
        let surface = Arc::new(Mutex::new(surface));
        cx.world.surfaces.borrow_mut().push(Arc::downgrade(&surface));
        cx.world.embedder.show_surface(node, &surface);
        let context = Context::new(cx.this, surface);
        cx.create("CanvasRenderingContext2D", context)
    })
}

/// Setting a size, even the same one, starts over.
pub fn resized(cx: &mut Cx, node: NodeId) {
    let Ok(canvas) = cx.wrap(node) else { return };
    if let Some(context) = context_of(cx, canvas) {
        // The old one goes first, to not count twice.
        *context.surface() = Surface::unusable(0, 0);
        let surface = blank(cx, size(cx, node));
        *context.surface() = surface;
        context.reset();
        cx.world.embedder.surface_changed();
    }
}

fn png(cx: &mut Cx) -> JsResult<Option<Vec<u8>>> {
    let node = cx.this_node()?;
    let Some(context) = context_of(cx, cx.this) else {
        return Ok(blank(cx, size(cx, node)).to_png());
    };
    if !context.is_clean.get() {
        return cx.throw("SecurityError", "The canvas shows data of other origins");
    }
    let png = context.surface().to_png();
    Ok(png)
}

pub fn to_data_url(cx: &mut Cx) -> JsResult {
    let text = png(cx)?
        .map_or_else(|| "data:,".to_owned(), |bytes| format!("data:image/png;base64,{}", to_base64(&bytes)));
    cx.new_string(&text)
}

pub fn to_blob(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let blob = match png(cx)? {
        Some(bytes) => {
            blob::object(cx, Blob { bytes: bytes.into(), kind: "image/png".into(), ..Blob::default() })?
        }
        None => Value::Null,
    };
    cx.world.clone().queue(vec![callback, blob], |cx, values| {
        cx.call_back(values[0], Value::Undefined, &values[1..]);
    });
    Ok(Value::Undefined)
}
