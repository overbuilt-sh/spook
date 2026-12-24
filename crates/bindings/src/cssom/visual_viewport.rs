//! The part of the page that the user sees:
//! <https://drafts.csswg.org/cssom-view/#visualViewport>
//!
//! Nothing magnifies a page without laying it out again, so this is always all
//! of the viewport, and never moves in there.

use crate::webidl::Member::{Get, Handler};
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_js::{JsResult, Value};

const NAME: &str = "visualViewport";

struct Visual;

impl State for Visual {}

/// `window.visualViewport`
pub fn of_window(cx: &mut Cx) -> JsResult {
    cx.cached(NAME, |cx| cx.create("VisualViewport", Visual))
}

/// The object that a window has, if a script asked for it.
pub fn known(window: &Window) -> Option<Value> {
    window.platform.cache.borrow().iter().find(|(name, _)| *name == NAME).map(|(_, value)| *value)
}

/// Reads something of the window, unless that is closed.
fn read(cx: &mut Cx, read: impl FnOnce(&Window) -> f64) -> JsResult {
    cx.state::<Visual>()?;
    let window = cx.window();
    Ok(if window.navigable.is_gone() { 0.0 } else { read(&window) }.into())
}

pub const VISUAL_VIEWPORT: Interface = interface("VisualViewport").extends("EventTarget").members(&[
    Get("offsetLeft", |cx| read(cx, |_| 0.0)),
    Get("offsetTop", |cx| read(cx, |_| 0.0)),
    Get("pageLeft", |cx| read(cx, |window| window.view.settled_scroll()[0])),
    Get("pageTop", |cx| read(cx, |window| window.view.settled_scroll()[1])),
    Get("width", |cx| read(cx, |window| window.view.viewport()[0])),
    Get("height", |cx| read(cx, |window| window.view.viewport()[1])),
    Get("scale", |cx| read(cx, |_| 1.0)),
    Handler("onresize"),
    Handler("onscroll"),
    Handler("onscrollend"),
]);
