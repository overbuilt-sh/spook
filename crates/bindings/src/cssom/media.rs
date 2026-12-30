//! <https://drafts.csswg.org/cssom-view/#the-mediaquerylist-interface>, and
//! what scripts hear of when the view changes.

use crate::dom::events;
use crate::html::loads;
use crate::webidl::Member::{Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use std::cell::Cell;

pub struct Query {
    media: String,
    /// Whether it matched when the page was last told.
    matched: Cell<bool>,
    pub(super) realm: u32,
}

impl State for Query {}

pub fn match_media(cx: &mut Cx) -> JsResult {
    let media = spook_css::media_text(&cx.string(0)?);
    cx.window().watch_view();
    let matched = Cell::new(cx.view().matches_media(&media));
    let list = cx.create("MediaQueryList", Query { media, matched, realm: cx.vm.current_realm() })?;
    cx.world.watchers.add_query(cx.vm, list);
    Ok(list)
}

/// The old names for adding and removing listeners of `change`.
fn listen(cx: &mut Cx, method: &str) -> JsResult {
    let listener = cx.arg(0);
    if !listener.is_nullish() {
        let method = cx.vm.builtin(&format!("EventTarget.prototype.{method}"))?;
        let kind = cx.vm.new_string("change");
        cx.vm.call(method, cx.this, &[kind, listener])?;
    }
    Ok(Value::Undefined)
}

pub const MEDIA_QUERY_LIST: Interface = interface("MediaQueryList").extends("EventTarget").members(&[
    Get("media", |cx| {
        let state = cx.state::<Query>()?;
        cx.new_string(&state.media)
    }),
    Get("matches", |cx| {
        let state = cx.state::<Query>()?;
        Ok(cx.view().matches_media(&state.media).into())
    }),
    Method("addListener", 1, |cx| listen(cx, "addEventListener")),
    Method("removeListener", 1, |cx| listen(cx, "removeEventListener")),
    Handler("onchange"),
]);

fn fire_snap(cx: &mut Cx, change: &crate::embedder::SnapChange, kind: &str) {
    let document = cx.window().document.get();
    let container = change.container.unwrap_or(document);
    // A previous listener can remove a frame or adopt a snap target.
    let belongs = |node| {
        let tree = cx.world.document.borrow();
        tree.contains(node) && tree.owner(node) == document && tree.is_connected(node)
    };
    if !belongs(container) || change.targets.iter().flatten().any(|&node| !belongs(node)) {
        return;
    }
    let Ok(target) = cx.wrap(container) else { return };
    let [block, inline] = change.targets.map(|node| {
        node.and_then(|node| {
            let node = events::retarget(cx, node, Some(container));
            cx.wrap(node).ok()
        })
        .unwrap_or(Value::Null)
    });
    let fields = [("snapTargetBlock", block), ("snapTargetInline", inline)];
    let flags = [change.container.is_none(), false, false];
    let event = events::create(cx, "SnapEvent", kind, flags, &fields);
    events::dispatch(cx, target, event);
}

/// Tells the page that its view has another size, was scrolled, or that
/// media queries have other answers.
pub fn view_changed(cx: &mut Cx) {
    let window = cx.window();
    let (resized, scrolled, other_screen) = window.take_view_change();
    let [mut moved, ended] = window.view.take_scrolled();
    // Preserve the order of explicit scrolls. Some embedders only report a
    // viewport offset change, without queuing a document target.
    if scrolled && !moved.contains(&None) {
        moved.push(None);
    }
    // Snapshot both phases before listeners can start another scroll.
    let snaps = window.view.take_snap_changes(&moved, &ended);
    if resized {
        events::fire(cx, window.this.into(), "resize", false, false);
        if let Some(visual) = super::visual_viewport::known(&window) {
            events::fire(cx, visual, "resize", false, false);
        }
    }
    if other_screen {
        loads::screen_changed(cx);
    }
    for change in snaps.iter().filter(|change| change.changing) {
        fire_snap(cx, change, "scrollsnapchanging");
    }
    for (kind, targets) in [("scroll", moved), ("scrollend", ended)] {
        if kind == "scrollend" {
            for change in snaps.iter().filter(|change| change.changed) {
                fire_snap(cx, change, "scrollsnapchange");
            }
        }
        for target in targets {
            match target {
                Some(node) if cx.world.document.borrow().contains(node) => {
                    events::fire_at(cx, node, kind, false, false);
                }
                None => {
                    events::fire_at(cx, window.document.get(), kind, true, false);
                }
                _ => {}
            }
        }
    }
    for list in cx.world.watchers.queries() {
        cx.hold(&[list]);
        let state = cx.state_of::<Query>(list).filter(|state| state.realm == window.realm);
        let Some(state) = state else { continue };
        let matches = cx.view().matches_media(&state.media);
        if state.matched.replace(matches) != matches {
            let media = cx.vm.new_string(&state.media);
            let fields = [("media", media), ("matches", matches.into())];
            let event = events::create(cx, "MediaQueryListEvent", "change", [false; 3], &fields);
            events::dispatch(cx, list, event);
        }
    }
}
