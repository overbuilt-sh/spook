//! Tracks of text: <https://html.spec.whatwg.org/multipage/media.html#timed-text-tracks>

mod cues;
mod loading;
pub(super) use loading::{initial_tracks, media_adopted, still_loading};
pub(super) mod timeline;
mod vtt;

use crate::cssom::sheets::Items;
use crate::dom::{events, mutation};
use crate::webidl::Member::{ArrayLike, Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
pub use cues::CUES;
pub use loading::{
    adopted, attribute_changed, children_changed, cors_changed, find_new, ready_state, removed,
};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use spook_media::Ready;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
pub use vtt::{CUE, REGION, VTT_CUE};

const KINDS: [&str; 5] = ["subtitles", "captions", "descriptions", "chapters", "metadata"];

struct Track {
    from: From,
    mode: Cell<&'static str>,
    cues: RefCell<cues::Collection>,
    resource: loading::Resource,
}

/// Where a track comes from.
enum From {
    /// A `<track>`, whose attributes describe it.
    Element(Value),
    Script {
        media: Value,
        kind: String,
        label: String,
        language: String,
    },
}

impl State for Track {
    fn trace(&self, tracer: &mut Tracer) {
        match self.from {
            From::Element(element) => tracer.value(element),
            From::Script { media, .. } => tracer.value(media),
        }
        self.cues.borrow().trace(tracer);
    }
}

impl Track {
    fn new(from: From, mode: &'static str) -> Self {
        Self { from, mode: Cell::new(mode), cues: RefCell::default(), resource: loading::Resource::default() }
    }

    fn owner(&self, cx: &Cx) -> Option<NodeId> {
        match self.from {
            From::Script { media, .. } => cx.node_of(media),
            From::Element(element) => cx.world.document.borrow().parent(cx.node_of(element)?),
        }
    }

    /// A default start position set before metadata arrives is not playback.
    fn position(&self, cx: &Cx) -> Option<f64> {
        if self.mode.get() == "disabled" {
            return None;
        }
        let media = cx.world.players.of(self.owner(cx)?)?;
        if media.ready.get() < Ready::Metadata || !timeline::attached(cx, &media) {
            return None;
        }
        // activeCues follows the last time-marches-on sample. The player
        // clock can already be at a pending seek destination or past the
        // next boundary while script is handling the current one.
        let seeking = media.is_seeking.get();
        self.cues.borrow().sample_time(seeking).or_else(|| (!seeking).then(|| media.position()))
    }
}

/// The text tracks of a media element.
struct Tracks {
    element: Value,
    document_generation: Cell<u64>,
    selecting: Cell<bool>,
    /// A task is going to choose which default tracks show.
    choosing: Cell<bool>,
    did_select: Cell<bool>,
    change_pending: Cell<bool>,
    /// Last reported DOM membership. Indexed reads still use the live tree.
    children: RefCell<Vec<(NodeId, Value)>>,
    /// Those that `addTextTrack` added.
    added: RefCell<Vec<Value>>,
}

impl State for Tracks {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
        for &(_, track) in self.children.borrow().iter() {
            tracer.value(track);
        }
        self.added.borrow().iter().for_each(|track| tracer.value(*track));
    }
}

pub fn tracks(cx: &mut Cx) -> JsResult {
    let element = cx.this;
    cx.cached("textTracks", |cx| {
        let list = Tracks {
            element,
            document_generation: Cell::new(0),
            selecting: Cell::new(false),
            choosing: Cell::new(false),
            did_select: Cell::new(false),
            change_pending: Cell::new(false),
            children: RefCell::default(),
            added: RefCell::default(),
        };
        cx.create("TextTrackList", list)
    })
}

/// `addTextTrack`
pub fn add(cx: &mut Cx) -> JsResult {
    let kind = cx.string(0)?;
    if !KINDS.contains(&kind.as_str()) {
        return cx.type_error("There is no such kind of track");
    }
    let (label, language) = (cx.string_or(1, "")?, cx.string_or(2, "")?);
    let list = tracks(cx)?;
    let track = Track::new(From::Script { media: cx.this, kind, label, language }, "hidden");
    let track = cx.create("TextTrack", track)?;
    if let Some(tracks) = cx.state_of::<Tracks>(list) {
        tracks.added.borrow_mut().push(track);
    }
    membership_event(cx, list, track, "addtrack");
    Ok(track)
}

fn membership_event(cx: &Cx, list: Value, track: Value, name: &'static str) {
    // Keep each transition in queue order, even when its track has since
    // moved again. Binding the task to the caller or the original window
    // would lose it if that frame closed after the media element moved.
    cx.world.queue_for(None, vec![list, track], move |cx, values| {
        let Some(list) = cx.state_of::<Tracks>(values[0]) else { return };
        let Some(media) = cx.node_of(list.element) else { return };
        let document = cx.world.info_document(media);
        let Some(realm) = cx.world.info(document).realm.get() else { return };
        let Some(window) = cx.world.window_in(realm) else { return };
        if window.is_closed.get() || window.is_stopped() || window.document.get() != document {
            return;
        }
        cx.in_realm(realm, |cx| {
            let event = events::create(cx, "TrackEvent", name, [false; 3], &[("track", values[1])]);
            events::dispatch(cx, values[0], event);
        });
    });
}

impl Tracks {
    /// Record transitions before coalescing selection: a track can move
    /// between players several times before the next microtask checkpoint.
    fn sync_children(&self, cx: &mut Cx, list: Value, nodes: Vec<NodeId>) {
        if self.children.borrow().iter().map(|&(node, _)| node).eq(nodes.iter().copied()) {
            return;
        }
        let current: HashSet<_> = nodes.iter().copied().collect();
        let previous: HashMap<_, _> = self.children.borrow().iter().copied().collect();
        for &(node, track) in self.children.borrow().iter() {
            if !current.contains(&node) {
                membership_event(cx, list, track, "removetrack");
            }
        }
        let mut children = Vec::with_capacity(nodes.len());
        for (index, node) in nodes.into_iter().enumerate() {
            if index.is_multiple_of(128) && cx.vm.check_budget().is_err() {
                break;
            }
            let track = if let Some(&track) = previous.get(&node) {
                track
            } else {
                let Ok(track) = track_for(cx, node) else { continue };
                membership_event(cx, list, track, "addtrack");
                track
            };
            children.push((node, track));
        }
        self.children.replace(children);
    }
}

/// The track of the `<track>` that `this` is.
pub fn track_of(cx: &mut Cx) -> JsResult {
    cx.this_node()?;
    let element = cx.this;
    cx.cached("track", |cx| cx.create("TextTrack", Track::new(From::Element(element), "disabled")))
}

fn track_for(cx: &mut Cx, node: NodeId) -> JsResult {
    let element = cx.wrap(node)?;
    let this = std::mem::replace(&mut cx.this, element);
    let track = track_of(cx);
    cx.this = this;
    track
}

/// The `<track>`s in a media element.
fn track_elements(cx: &mut Cx, list: &Tracks) -> Vec<NodeId> {
    let Some(node) = cx.node_of(list.element) else { return Vec::new() };
    let document = cx.world.document.borrow();
    document.children(node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("track"))).collect()
}

fn count(cx: &mut Cx) -> JsResult<usize> {
    let list = cx.state::<Tracks>()?;
    Ok(track_elements(cx, &list).len() + list.added.borrow().len())
}

/// <https://html.spec.whatwg.org/multipage/media.html#list-of-text-tracks>
fn item(cx: &mut Cx, index: usize) -> JsResult {
    let list = cx.state::<Tracks>()?;
    let elements = track_elements(cx, &list);
    let Some(node) = elements.get(index) else {
        let added = list.added.borrow().get(index - elements.len()).copied();
        return Ok(added.unwrap_or(Value::Null));
    };
    track_for(cx, *node)
}

/// Those that a script added have an empty one.
fn by_id(cx: &mut Cx) -> JsResult {
    let id = cx.string(0)?;
    let list = cx.state::<Tracks>()?;
    let elements = track_elements(cx, &list);
    let has_id = |node: &NodeId| mutation::attribute(cx, *node, None, "id").unwrap_or_default() == id;
    if let Some(node) = elements.into_iter().find(has_id) {
        return track_for(cx, node);
    }
    let added = list.added.borrow().first().copied().filter(|_| id.is_empty());
    Ok(added.unwrap_or(Value::Null))
}

fn kind(value: Option<&str>) -> &'static str {
    let Some(value) = value else { return "subtitles" };
    KINDS.into_iter().find(|kind| value.eq_ignore_ascii_case(kind)).unwrap_or("metadata")
}

/// What an attribute of the `<track>` says, or what the script said.
fn described(cx: &mut Cx, name: &str, said: fn(&From) -> &str) -> JsResult {
    let track = cx.state::<Track>()?;
    let From::Element(element) = track.from else { return cx.new_string(said(&track.from)) };
    let value = cx.node_of(element).and_then(|node| mutation::attribute(cx, node, None, name));
    let value = if name == "kind" { kind(value.as_deref()) } else { value.as_deref().unwrap_or_default() };
    cx.new_string(value)
}

pub const TRACKS: Interface =
    interface("TextTrackList").extends("EventTarget").class(|| Rc::new(Items { count, item })).members(&[
        ArrayLike,
        Get("length", |cx| Ok(count(cx)?.into())),
        Method("getTrackById", 1, by_id),
        Handler("onchange"),
        Handler("onaddtrack"),
        Handler("onremovetrack"),
    ]);

pub const TRACK: Interface = interface("TextTrack").extends("EventTarget").members(&[
    Get("kind", |cx| {
        described(cx, "kind", |from| match from {
            From::Script { kind, .. } => kind,
            From::Element(_) => "",
        })
    }),
    Get("label", |cx| {
        described(cx, "label", |from| match from {
            From::Script { label, .. } => label,
            From::Element(_) => "",
        })
    }),
    Get("language", |cx| {
        described(cx, "srclang", |from| match from {
            From::Script { language, .. } => language,
            From::Element(_) => "",
        })
    }),
    Get("id", |cx| described(cx, "id", |_| "")),
    Attr(
        "mode",
        |cx| {
            let mode = cx.state::<Track>()?.mode.get();
            cx.new_string(mode)
        },
        |cx| {
            let mode = cx.string(0)?;
            let known = ["disabled", "hidden", "showing"].into_iter().find(|known| *known == mode);
            if let Some(mode) = known {
                let track = cx.state::<Track>()?;
                loading::set_mode(cx, &track, mode);
            }
            Ok(Value::Undefined)
        },
    ),
    Get("cues", |cx| cues::list(cx, false)),
    Get("activeCues", |cx| cues::list(cx, true)),
    Method("addCue", 1, cues::add),
    Method("removeCue", 1, cues::remove),
    Handler("oncuechange"),
]);
