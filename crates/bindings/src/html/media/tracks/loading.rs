//! <https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks>

use super::{From, Track, Tracks, cues, kind, timeline, track_elements, track_for, track_of, tracks};
use crate::dom::events;
use crate::embedder::{Destination, Mode, Request, Response, ResponseKind, credentials};
use crate::html::policy;
use crate::streams::queue_microtask;
use crate::webidl::Cx;
use spook_dom::{Element, NodeId};
use spook_html::webvtt;
use spook_js::{JsResult, Value};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ready {
    #[default]
    None,
    Loading,
    Loaded,
    Error,
}

#[derive(Default)]
pub(super) struct Resource {
    explicit: Cell<bool>,
    ready: Cell<Ready>,
    request: Cell<Option<u64>>,
    // A blob or invalid URL may already have queued a task when cancelled.
    generation: Cell<u64>,
}

pub fn ready_state(cx: &mut Cx) -> JsResult {
    let object = track_of(cx)?;
    let ready = cx.state_of::<Track>(object).map_or(Ready::None, |track| track.resource.ready.get());
    Ok(f64::from(ready as u8).into())
}

fn parent(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    let media = document.parent(node)?;
    let element = document.element(media)?;
    (element.is_html("audio") || element.is_html("video")).then_some(media)
}

/// HTML attributes have no namespace, even if a namespaced attribute has
/// the same spelling. Borrow the value so we can bound src before copying.
fn attribute<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    let mut all = element.attributes.iter();
    all.find(|a| a.namespace.is_none() && a.name == name).map(|a| a.value.as_str())
}

pub(super) fn cached(cx: &Cx, node: NodeId, key: &str) -> Option<Value> {
    let object = cx.world.wrapper(node)?;
    let platform = cx.world.platform(cx.vm, object.into())?;
    let (_, value) = platform.cache.borrow().iter().find(|(name, _)| *name == key).copied()?;
    Some(value)
}

fn known(cx: &Cx, node: NodeId) -> Option<Rc<Track>> {
    cx.state_of(cached(cx, node, "track")?)
}

pub(crate) fn initial_tracks(cx: &Cx, media: NodeId) -> Vec<(NodeId, u64)> {
    let Some(list) = cached(cx, media, "textTracks").and_then(|v| cx.state_of::<Tracks>(v)) else {
        return Vec::new();
    };
    list.children
        .borrow()
        .iter()
        .filter_map(|&(node, object)| {
            let track = cx.state_of::<Track>(object)?;
            (track.resource.ready.get() == Ready::Loading).then(|| (node, track.resource.generation.get()))
        })
        .collect()
}

pub(crate) fn still_loading(cx: &Cx, media: NodeId, (node, generation): (NodeId, u64)) -> bool {
    parent(cx, node) == Some(media)
        && known(cx, node).is_some_and(|track| {
            track.resource.generation.get() == generation && track.resource.ready.get() == Ready::Loading
        })
}

fn cancel(cx: &Cx, track: &Track) {
    let resource = &track.resource;
    if resource.ready.get() == Ready::Loading {
        resource.ready.set(Ready::None);
        if let Some(id) = resource.request.take() {
            cx.world.cancel(id);
        }
    }
}

fn reset(cx: &Cx, node: NodeId) {
    if let Some(track) = known(cx, node) {
        cancel(cx, &track);
        if track.resource.ready.replace(Ready::None) == Ready::Loaded {
            track.cues.borrow_mut().clear_file();
            timeline::changed(cx, &track);
        }
    }
}

fn change_mode(cx: &Cx, track: &Track, mode: &'static str) {
    let old = track.mode.replace(mode);
    if old == mode {
        return;
    }
    if let Some(media) = track.owner(cx)
        && let Some(object) = cached(cx, media, "textTracks")
        && let Some(list) = cx.state_of::<Tracks>(object)
    {
        queue_change(cx, media, object, &list);
    }
    if mode == "disabled" {
        track.cues.borrow_mut().reset();
    }
}

fn queue_change(cx: &Cx, media: NodeId, object: Value, list: &Tracks) {
    let Some(window) = cx.world.window_for(media) else { return };
    if list.change_pending.replace(true) {
        return;
    }
    let generation = list.document_generation.get();
    cx.world.queue_for(Some(&window), vec![object], move |cx, values| {
        let Some(list) = cx.state_of::<Tracks>(values[0]) else { return };
        if list.document_generation.get() != generation {
            return;
        }
        // Clear before dispatch so listeners can request another turn.
        list.change_pending.set(false);
        events::fire(cx, values[0], "change", false, false);
    });
}

/// The old window can discard its tasks when the frame closes. Descendant
/// track adoption will reset resources and schedule selection in the new
/// document, even if the old selection microtask has not run yet.
pub(crate) fn media_adopted(cx: &Cx, media: NodeId) {
    let Some(object) = cached(cx, media, "textTracks") else { return };
    let Some(list) = cx.state_of::<Tracks>(object) else { return };
    list.document_generation.set(list.document_generation.get() + 1);
    list.selecting.set(false);
    list.choosing.set(false);
    if list.change_pending.take() {
        queue_change(cx, media, object, &list);
    }
}

pub(super) fn set_mode(cx: &mut Cx, track: &Track, mode: &'static str) {
    let old = track.mode.get();
    change_mode(cx, track, mode);
    if let From::Element(element) = track.from {
        track.resource.explicit.set(true);
        if mode == "disabled" {
            cancel(cx, track);
        }
        if let Some(media) = cx.node_of(element).and_then(|node| parent(cx, node)) {
            children_changed(cx, media);
        }
    }
    // Queue after selection so its timeline update shares the same sample.
    if old != mode {
        if old == "showing" || mode == "showing" {
            timeline::redraw(cx, track);
        } else {
            timeline::changed(cx, track);
        }
    }
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str) {
    if matches!(name, "srclang" | "kind") {
        // Pending initial selection reads the current attributes. Later edits
        // only affect the overlay, including when a cue stops being visual.
        if let Some(media) = parent(cx, node)
            && known(cx, node).is_some_and(|track| track.mode.get() == "showing")
        {
            timeline::redraw_video(cx, media);
        }
        return;
    }
    if name == "src" {
        let visible = known(cx, node)
            .filter(|track| track.mode.get() == "showing" && track.resource.ready.get() == Ready::Loaded);
        if known(cx, node).is_some_and(|track| track.resource.ready.get() == Ready::Loading) {
            tell_aborted(cx, node);
        }
        reset(cx, node);
        // A load listener can replace the file before the next media task.
        // Publish the remaining script cues at the paused paint checkpoint.
        if let Some(track) = visible {
            timeline::redraw(cx, &track);
        }
    }
    if let Some(media) = parent(cx, node) {
        children_changed(cx, media);
    }
}

/// A track has another address before what was at the old one was there. What is
/// at the new one may already be on its way when the element hears of it.
fn tell_aborted(cx: &Cx, node: NodeId) {
    let (Some(track), Some(window)) = (cached(cx, node, "track"), cx.world.window_for(node)) else { return };
    cx.world.queue_for(Some(&window), vec![track], |cx, values| {
        if let Some(track) = cx.state_of::<Track>(values[0])
            && let From::Element(element) = track.from
        {
            events::fire(cx, element, "error", false, false);
        }
    });
}

pub fn cors_changed(cx: &mut Cx, media: NodeId, old: Option<&str>, new: Option<&str>) {
    if old.map(credentials) == new.map(credentials) {
        return;
    }
    {
        let document = cx.world.document.borrow();
        for node in document.children(media) {
            if document.element(node).is_some_and(|e| e.is_html("track")) {
                reset(cx, node);
            }
        }
    }
    children_changed(cx, media);
}

/// Removal from the media element matters even for a detached video. Removing
/// the video from the page leaves its tracks associated with it.
pub fn removed(cx: &mut Cx, node: NodeId) {
    if cx.world.document.borrow().element(node).is_some_and(|e| e.is_html("track")) {
        if let Some(track) = known(cx, node) {
            track.cues.borrow_mut().reset();
            // Even a pending file can have visible script-created cues.
            // Capture the owner before unlinking; sample after the mutation.
            if track.mode.get() == "showing" {
                timeline::redraw(cx, &track);
            } else {
                timeline::changed(cx, &track);
            }
        }
        reset(cx, node);
    }
}

pub fn adopted(cx: &mut Cx, node: NodeId) {
    reset(cx, node);
    if let Some(media) = parent(cx, node) {
        children_changed(cx, media);
    }
}

/// The HTML parser inserts children without calling DOM mutation steps.
pub fn find_new(cx: &mut Cx, new: &[NodeId]) {
    let mut media: Vec<_> = {
        let document = cx.world.document.borrow();
        let is_track = |node: &NodeId| document.element(*node).is_some_and(|e| e.is_html("track"));
        new.iter().copied().filter(is_track).filter_map(|node| parent(cx, node)).collect()
    };
    media.dedup();
    for node in media {
        children_changed(cx, node);
    }
}

/// Those that are on start at the next stable state, and a task chooses among
/// the defaults: <https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks>
/// Wait for a stable state. Coalesce changes to sibling defaults, addresses
/// and credentials before starting any requests.
pub fn children_changed(cx: &mut Cx, media: NodeId) {
    let nodes: Vec<_> = {
        let document = cx.world.document.borrow();
        document
            .children(media)
            .filter(|&node| document.element(node).is_some_and(|e| e.is_html("track")))
            .collect()
    };
    if nodes.is_empty() && cached(cx, media, "textTracks").is_none() {
        return;
    }
    let Some(window) = cx.world.window_for(media) else { return };
    cx.in_realm(window.realm, |cx| {
        let Ok(element) = cx.wrap(media) else { return };
        cx.this = element;
        let Ok(object) = tracks(cx) else { return };
        let Some(list) = cx.state_of::<Tracks>(object) else { return };
        let empty = nodes.is_empty();
        list.sync_children(cx, object, nodes);
        if empty {
            super::super::playing::track_settled(cx, media);
            return;
        }
        let generation = list.document_generation.get();
        if !list.did_select.get() && !list.choosing.replace(true) {
            // This comes after all events that are on their way.
            let waiting = window.loads.wait_for_track();
            cx.queue(vec![object], move |cx, values| {
                drop(waiting);
                let Some(list) = cx.state_of::<Tracks>(values[0]) else { return };
                if list.document_generation.get() == generation {
                    list.choosing.set(false);
                    run_selection(cx, &list, true);
                }
            });
        }
        if list.selecting.replace(true) {
            return;
        }
        let waiting = Cell::new(Some(window.loads.wait_for_track()));
        queue_microtask(cx, vec![object], move |cx, values| {
            drop(waiting.take());
            let Some(list) = cx.state_of::<Tracks>(values[0]) else { return };
            if list.document_generation.get() != generation {
                return;
            }
            list.selecting.set(false);
            run_selection(cx, &list, false);
        });
    });
}

fn run_selection(cx: &mut Cx, list: &Tracks, is_automatic: bool) {
    let Some(media) = cx.node_of(list.element) else { return };
    let Some(window) = cx.world.window_for(media) else { return };
    if !window.is_closed.get() && !window.is_stopped() {
        cx.in_realm(window.realm, |cx| select(cx, media, list, is_automatic));
    }
}

fn selection_group(kind: &str) -> Option<usize> {
    match kind {
        "subtitles" | "captions" => Some(0),
        "descriptions" => Some(1),
        _ => None,
    }
}

/// HTML's did-perform-automatic-track-selection flag belongs to the media
/// element. Later mutations may require fetching, but must not redo the
/// initial choice. Without a user language preference, use document order.
fn select(cx: &mut Cx, media: NodeId, list: &Tracks, is_automatic: bool) {
    let elements = track_elements(cx, list);
    let automatic = is_automatic && !list.did_select.get() && !elements.is_empty();
    let mut showing = [false; 2];
    if automatic {
        for (index, &object) in list.added.borrow().iter().enumerate() {
            if index.is_multiple_of(128) && cx.vm.check_budget().is_err() {
                return;
            }
            if let Some(track) = cx.state_of::<Track>(object)
                && track.mode.get() == "showing"
                && let From::Script { kind, .. } = &track.from
                && let Some(group) = selection_group(kind)
            {
                showing[group] = true;
            }
        }
    }
    let mut children = Vec::new();
    for (index, node) in elements.into_iter().enumerate() {
        if index.is_multiple_of(128) && cx.vm.check_budget().is_err() {
            return;
        }
        let (default, kind) = {
            let document = cx.world.document.borrow();
            let Some(element) = document.element(node) else { continue };
            (automatic && attribute(element, "default").is_some(), kind(attribute(element, "kind")))
        };
        if !default && known(cx, node).is_none() {
            continue;
        }
        let Ok(object) = track_for(cx, node) else { continue };
        let Some(track) = cx.state_of::<Track>(object) else { continue };
        let group = selection_group(kind);
        if let Some(index) = group
            && track.mode.get() == "showing"
        {
            showing[index] = true;
        }
        children.push((node, object, track, group, default));
    }
    for (index, (node, object, track, group, default)) in children.into_iter().enumerate() {
        if index.is_multiple_of(128) && cx.vm.check_budget().is_err() {
            return;
        }
        if default && !track.resource.explicit.get() && track.mode.get() == "disabled" {
            match group {
                None => change_mode(cx, &track, "hidden"),
                Some(index) if !showing[index] => {
                    showing[index] = true;
                    change_mode(cx, &track, "showing");
                }
                Some(_) => {}
            }
        }
        if track.mode.get() == "disabled" {
            cancel(cx, &track);
        } else if track.resource.ready.get() == Ready::None {
            start(cx, media, node, object, &track.resource);
        }
    }
    if automatic {
        list.did_select.set(true);
    }
    // Reattaching a track may also bring script-created cues with it.
    super::super::playing::track_settled(cx, media);
    timeline::children_changed(cx, media);
}

fn start(cx: &mut Cx, media: NodeId, node: NodeId, object: Value, resource: &Resource) {
    // Even percent-encoded data URLs need bounded space before decoding.
    const MAX_ADDRESS: usize = 4 * webvtt::MAX_FILE_BYTES;
    let url = {
        let document = cx.world.document.borrow();
        // Without an address it fails like with an empty one.
        let Some(element) = document.element(node) else { return };
        let src = attribute(element, "src").unwrap_or_default();
        if src.len() > MAX_ADDRESS || src.trim_ascii().is_empty() {
            None
        } else {
            cx.world.resolve(node, src)
        }
    };
    let window = cx.window();
    let generation = resource.generation.get() + 1;
    resource.generation.set(generation);
    resource.ready.set(Ready::Loading);
    let waiting = window.loads.wait_for_track();
    let done = move |cx: &mut Cx, values: &[Value], response| {
        drop(waiting);
        finish(cx, values[0], media, generation, response);
    };
    let usable = |url: &url::Url| {
        url.username().is_empty() && url.password().is_none() && url.as_str().len() <= MAX_ADDRESS
    };
    let Some(url) = url.filter(usable) else {
        cx.world.queue_for(Some(&window), vec![object], move |cx, values| done(cx, values, None));
        return;
    };
    let cors = {
        let document = cx.world.document.borrow();
        document.element(media).and_then(|e| attribute(e, "crossorigin")).map(credentials)
    };
    let mut request = Request::get(url, cx.world.info(node).client());
    request.destination = Destination::Track;
    request.mode = if cors.is_some() { Mode::Cors } else { Mode::SameOrigin };
    request.credentials = cors.unwrap_or_default();
    request.cause = policy::cause(cx, Some(node));
    // A generic preload for as=track may have used no-cors. Request WebVTT
    // explicitly so this goes through fetch with the current media policy.
    request.headers.push(("Accept".to_owned(), "text/vtt,*/*;q=0.1".to_owned()));
    let mode = request.mode;
    let id = cx.world.request_for(Some(&window), request, vec![object], false, move |cx, values, result| {
        let response = result.ok().filter(|response| readable(cx, response, mode));
        // A fast network completion can overtake the queued addtrack event.
        // Keep the load guard until the media task rechecks the generation.
        cx.queue(values.to_vec(), move |cx, values| done(cx, values, response));
    });
    resource.request.set(Some(id));
}

/// Fetch checks CORS and redirects. No opaque body can be exposed as cues.
/// The blob store checks ownership and the storage key before returning data.
fn readable(cx: &Cx, response: &Response, mode: Mode) -> bool {
    if !response.is_ok() {
        return false;
    }
    match response.kind {
        ResponseKind::Basic => {
            matches!(response.url.scheme(), "data" | "blob") || response.url.origin() == cx.window().origin
        }
        ResponseKind::Cors => mode == Mode::Cors,
        ResponseKind::Made => true,
        ResponseKind::Opaque | ResponseKind::OpaqueRedirect => false,
    }
}

fn finish(cx: &mut Cx, object: Value, media: NodeId, generation: u64, response: Option<Response>) {
    let Some(track) = cx.state_of::<Track>(object) else { return };
    let From::Element(element) = track.from else { return };
    let resource = &track.resource;
    if generation != resource.generation.get() || resource.ready.get() != Ready::Loading {
        return;
    }
    resource.request.set(None);
    if track.mode.get() == "disabled"
        || cx.node_of(element).and_then(|node| parent(cx, node)) != Some(media)
        || cx.world.info_document(media) != cx.window().document.get()
    {
        resource.ready.set(Ready::None);
        return;
    }
    let file = response.and_then(|response| webvtt::parse_file(&response.body).ok());
    let loaded = file.is_some_and(|file| cues::load(cx, &track, object, file).is_ok());
    resource.ready.set(if loaded { Ready::Loaded } else { Ready::Error });
    events::fire(cx, element, if loaded { "load" } else { "error" }, false, false);
    super::super::playing::track_settled(cx, media);
}
