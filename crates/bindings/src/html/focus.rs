//! <https://html.spec.whatwg.org/multipage/interaction.html#focus>

pub(super) mod markers;

use super::navigable::Navigable;
use super::overlays;
use crate::dom::{events, mutation};
use crate::embedder::{Alignment, Behavior};
use crate::service_workers;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, Element, Interaction, Namespace, NodeData, NodeId};
use spook_js::{FastMap, FastSet, JsResult, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// `DocumentOrShadowRoot.activeElement`
pub fn active_in(cx: &Cx, root: NodeId) -> Option<NodeId> {
    let document = cx.world.document.borrow().owner(root);
    let mut inside = cx.world.document.borrow().interaction().focused;
    while let Some(node) = inside {
        if cx.world.document.borrow().owner(node) == document {
            let target = events::retarget(cx, node, Some(root));
            return (cx.world.document.borrow().root_of(target) == root).then_some(target);
        }
        // In an ancestor document the focused area is the frame container.
        inside = cx.world.window_for(node).and_then(|w| w.navigable.container);
    }
    if root != document {
        return None;
    }
    // This is also so where nothing can have the focus.
    let tree = cx.world.document.borrow();
    crate::dom::document::body(&tree, document)
        .or_else(|| crate::dom::document::root_element(&tree, document))
}

/// Whether an element can have the focus, as long as it shows and is not
/// disabled.
pub fn takes_focus(document: &Document, node: NodeId) -> bool {
    let is_field = || document.element(node).is_some() && document.is_editing_host(node);
    (is_control(document, node) || index_of(document, node).is_some() || is_field())
        && !is_never_drawn(document, node)
}

/// Whether this is an option that the page shows in an open picker.
fn is_in_picker(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|element| element.is_html("option"))
        && document
            .select_of(node)
            .and_then(|select| document.element(select))
            .is_some_and(Element::is_picker_open)
}

/// Whether an element can have the focus without a `tabindex`.
fn is_control(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    if element.name == "a"
        && matches!(element.namespace, Namespace::Html | Namespace::Svg | Namespace::MathMl)
    {
        return element.link().is_some();
    }
    if element.namespace != Namespace::Html {
        return false;
    }
    match element.name.as_str() {
        "area" => element.attr("href").is_some(),
        "input" => element.input_type() != "hidden",
        "button" | "select" | "textarea" | "iframe" => true,
        "audio" | "video" => element.attr("controls").is_some(),
        "object" | "embed" => element.holds_document(),
        "summary" => is_details_summary(document, node),
        _ => element.attr("contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false")),
    }
}

/// Whether this is the `<summary>` that opens a `<details>`.
pub fn is_details_summary(document: &Document, node: NodeId) -> bool {
    document.parent(node).is_some_and(|parent| {
        let is = |n: NodeId, name: &str| document.element(n).is_some_and(|e| e.is_html(name));
        is(parent, "details") && document.children(parent).find(|n| is(*n, "summary")) == Some(node)
    })
}

/// Whether this is a `<details>` that shows a summary of its own, as it has
/// none. The keyboard gets there, but it is not something that scripts can
/// give the focus.
pub fn has_default_summary(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|element| element.is_html("details"))
        && document.main_summary(node).is_none()
}

fn index_of(document: &Document, node: NodeId) -> Option<i32> {
    let value = document.element(node)?.attr("tabindex")?;
    super::reflect::parse_integer(value).and_then(|n| i32::try_from(n).ok())
}

pub fn tab_index(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    // Goes by the kind of element. Links count even if they go nowhere, and
    // what can be edited does not, although it takes the focus.
    let is_listed = document.element(node).is_some_and(|element| match element.name.as_str() {
        "a" => true,
        _ if element.namespace != Namespace::Html => false,
        "area" | "input" | "button" | "select" | "textarea" | "iframe" | "frame" | "object" => true,
        "summary" => is_details_summary(&document, node),
        _ => false,
    });
    let default = if is_listed { 0 } else { -1 };
    Ok(index_of(&document, node).unwrap_or(default).into())
}

/// Whether something is part of what SVG only draws by reference, or not at all:
/// <https://svgwg.org/svg2-draft/interact.html#Focus>
fn is_never_drawn(document: &Document, node: NodeId) -> bool {
    document.flat_ancestors(node).filter_map(|n| document.element(n)).any(|element| {
        const NAMES: [&str; 14] = [
            "clipPath",
            "defs",
            "desc",
            "filter",
            "linearGradient",
            "marker",
            "mask",
            "metadata",
            "pattern",
            "radialGradient",
            "script",
            "style",
            "symbol",
            "title",
        ];
        element.namespace == Namespace::Svg && NAMES.contains(&element.name.as_str())
    })
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#focusable-area>
pub fn is_focusable(cx: &Cx, node: NodeId) -> bool {
    can_have_focus(cx, node, false)
}

fn can_have_focus(cx: &Cx, node: NodeId, by_key: bool) -> bool {
    let intrinsic = {
        let document = cx.world.document.borrow();
        if document.is_disabled(node) {
            return false;
        }
        // Dialogs can have it, but only if a script says so.
        let is_dialog = || {
            let is_popover = |e: &Element| e.extra.as_ref().is_some_and(|extra| extra.popover_open);
            document
                .element(node)
                .is_some_and(|e| e.is_html("dialog") && (e.attr("open").is_some() || is_popover(e)))
        };
        if document.element(node).is_none() || document.is_inert(node) || is_never_drawn(&document, node) {
            return false;
        }
        is_control(&document, node)
            || index_of(&document, node).is_some()
            || is_dialog()
            || is_in_picker(&document, node)
            || (by_key || document.interaction().focused == Some(node))
                && has_default_summary(&document, node)
    };
    (intrinsic || cx.view_of(node).is_scroll_region(node))
        && !cx.view_of(node).layout_style(node).is_some_and(|s| s.is_inert())
        && (is_visible(cx, node) || is_in_visible_map(cx, node))
}

/// The images that use each `<map>` of a tree, in a version of the document. The
/// tab key asks for each `<area>`.
struct Maps {
    version: u64,
    root: NodeId,
    images: FastMap<NodeId, Vec<NodeId>>,
}

#[derive(Default)]
pub struct KnownMaps(RefCell<Option<Maps>>);

impl KnownMaps {
    fn images(&self, document: &Document, root: NodeId, map: NodeId) -> Vec<NodeId> {
        let mut known = self.0.borrow_mut();
        let version = document.version();
        let maps = match known.take().filter(|maps| maps.version == version && maps.root == root) {
            Some(maps) => maps,
            None => {
                let mut images = FastMap::<NodeId, Vec<NodeId>>::default();
                for image in document.descendants(root) {
                    if let Some(map) = document.map_of(image) {
                        images.entry(map).or_default().push(image);
                    }
                }
                Maps { version, root, images }
            }
        };
        known.insert(maps).images.get(&map).cloned().unwrap_or_default()
    }
}

/// Whether an `<area>` is part of an image that the user can see. It has no box
/// of its own.
fn is_in_visible_map(cx: &Cx, node: NodeId) -> bool {
    let images: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        if !document.element(node).is_some_and(|e| e.is_html("area")) {
            return false;
        }
        let is_map = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("map"));
        let Some(map) = document.ancestors(node).find(is_map) else { return false };
        cx.world.input.maps.images(&document, document.root_of(node), map)
    };
    images.into_iter().any(|image| is_visible(cx, image))
}

/// Whether the user can see an element, if it is not too far down.
pub fn is_visible(cx: &Cx, node: NodeId) -> bool {
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.flat_ancestors(node).filter(|n| document.element(*n).is_some()).collect()
    };
    super::is_shown(cx, node)
        && around.iter().all(|n| {
            cx.view_of(*n).computed_value(*n, None, "display").is_some_and(|display| display != "none")
        })
        && cx.view_of(node).computed_value(node, None, "visibility").is_some_and(|v| v == "visible")
        && !cx.view_of(node).is_skipped(node)
        && !cx.view_of(node).hides(node)
}

/// The element that gets the focus if this one is asked to: itself, or one in
/// its shadow tree.
/// <https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area>
pub fn delegate(cx: &Cx, node: NodeId) -> Option<NodeId> {
    if !delegates_focus(cx, node) {
        return is_focusable(cx, node).then_some(node);
    }
    let focused = cx.world.document.borrow().interaction().focused;
    let has_focus = |n: &NodeId| cx.world.document.borrow().is_shadow_including_ancestor(node, *n);
    focused.filter(has_focus).or_else(|| focus_delegate(cx, node))
}

fn delegates_focus(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let root = document.shadow_root(node).and_then(|root| document.data(root));
    matches!(root, Some(NodeData::ShadowRoot { options, .. }) if options.delegates_focus)
}

fn inside(cx: &Cx, node: NodeId) -> Vec<NodeId> {
    cx.world.document.borrow().descendants(node).collect()
}

/// The first thing in an element that can have the focus:
/// <https://html.spec.whatwg.org/multipage/interaction.html#focus-delegate>
pub fn focus_delegate(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let root = cx.world.document.borrow().shadow_root(node);
    if root.is_some() && !delegates_focus(cx, node) {
        return None;
    }
    let place = root.unwrap_or(node);
    if let Some(found) = autofocus_delegate(cx, place) {
        return Some(found);
    }
    let is_dialog = super::html_name(cx, node) == "dialog";
    let is_stop = |n: NodeId| {
        let document = cx.world.document.borrow();
        index_of(&document, n).is_none_or(|index| index >= 0)
    };
    inside(cx, place).into_iter().find_map(|n| match delegate(cx, n) {
        Some(found) if found == n && is_dialog && !is_stop(n) => None,
        found => found,
    })
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#autofocus-delegate>
pub fn autofocus_delegate(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let mut inside = inside(cx, node).into_iter();
    inside.find_map(|n| mutation::attr(cx, n, "autofocus").and_then(|_| delegate(cx, n)))
}

/// Gives an element the focus because of something other than the user:
/// <https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps>
pub fn run(cx: &mut Cx, node: NodeId) {
    if let Some(node) = delegate(cx, node) {
        focus_target(cx, node, None);
    }
}

fn focus_target(cx: &mut Cx, node: NodeId, visible: Option<bool>) {
    let visible = visible.unwrap_or_else(|| focus_visible(cx, node));
    set(cx, Some(node), visible);
}

fn focus_visible(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    !cx.world.input.focused_by_mouse.get()
        || document.element(node).is_some_and(|e| e.is_text_control())
        || document.is_editing_host(node)
}

pub fn focus(cx: &mut Cx) -> JsResult {
    let (node, options) = (cx.this_node()?, cx.dict(0)?);
    let visible = cx.member(options, "focusVisible")?.map(|v| cx.vm.to_boolean(v));
    let stays = cx.member_bool(options, "preventScroll")?;
    // Whether it could have the focus does not matter if it has that already,
    // unless something else would get it instead.
    if cx.world.document.borrow().interaction().focused == Some(node)
        && !delegates_focus(cx, node)
        && super::html_name(cx, node) != "label"
    {
        return Ok(Value::Undefined);
    }
    // Only an explicit focus request forwards through a non-focusable label.
    // A pointer press waits for the label's uncancelled click.
    let target = delegate(cx, node).or_else(|| {
        let control = {
            let document = cx.world.document.borrow();
            document.element(node).filter(|e| e.is_html("label"))?;
            super::forms::labeled(&document, node).filter(|n| !document.is_disabled(*n))?
        };
        delegate(cx, control)
    });
    if let Some(node) = target
        && cx.world.document.borrow().interaction().focused != Some(node)
    {
        focus_target(cx, node, visible);
        // A listener may have removed the target or focused another element.
        if !stays && cx.world.document.borrow().interaction().focused == Some(node) {
            let frames = crate::cssom::view::enclosing_frames(cx, node);
            let view = cx.view_of(node);
            if frames.is_empty() {
                view.reveal(node);
            } else {
                view.scroll_into_view_through(node, [Alignment::Focus; 2], Behavior::Auto, &frames);
            }
        }
    }
    Ok(Value::Undefined)
}

pub fn blur(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let focused = cx.world.document.borrow().interaction().focused;
    // The host can blur a delegate in its shadow tree. A slotted field
    // still belongs to the light tree and keeps its own focus.
    let delegated = || {
        let document = cx.world.document.borrow();
        delegates_focus(cx, node)
            && document
                .shadow_root(node)
                .zip(focused)
                .is_some_and(|(root, field)| document.is_shadow_including_ancestor(root, field))
    };
    if focused == Some(node) || delegated() {
        focus_viewport(cx, node);
    }
    Ok(Value::Undefined)
}

fn focus_viewport(cx: &mut Cx, node: NodeId) {
    let frame = cx.world.window_for(node).and_then(|window| {
        // Moving to the viewport also changes the document's focused area.
        window.navigation.focus_moved();
        window.navigable.container
    });
    set(cx, frame, false);
}

/// The window that has the focus if an element of the page has it, or none.
pub fn window_with(world: &World, focused: Option<NodeId>) -> Rc<Window> {
    let inside = focused.and_then(|node| {
        world.navigable_in(node).and_then(|own| own.window()).or_else(|| world.window_for(node))
    });
    inside.unwrap_or_else(|| world.window_of(0))
}

/// Whether the focus is in a window or in a frame inside it. Each window that a
/// page opened counts as having it, as the host does not tell them apart.
/// <https://html.spec.whatwg.org/multipage/interaction.html#has-focus-steps>
pub fn is_in(world: &World, window: &Window) -> bool {
    let focused = world.document.borrow().interaction().focused;
    let having = window_with(world, focused).navigable.clone();
    let own = &window.navigable;
    !Rc::ptr_eq(&having.top(), &own.top())
        || std::iter::successors(Some(&having), |inner| inner.parent.as_ref())
            .any(|outer| Rc::ptr_eq(outer, own))
}

/// Gives a window of the page the focus, if none of its elements has it.
pub fn focus_window(cx: &mut Cx, navigable: &Rc<Navigable>) {
    let focused = cx.world.document.borrow().interaction().focused;
    let having = window_with(&cx.world, focused);
    if Rc::ptr_eq(&having.navigable, navigable) || navigable.is_closed.get() {
        return;
    }
    if navigable.container.is_some() || Rc::ptr_eq(navigable, &cx.world.main()) {
        set(cx, navigable.container, false);
    }
}

/// A script selection can cross editors. Its anchor takes priority over
/// its other end, and only the active document can acquire keyboard input.
pub fn for_selection(cx: &mut Cx, anchor: NodeId, end: NodeId) {
    let focused = cx.world.document.borrow().interaction().focused;
    let editor = {
        let tree = cx.world.document.borrow();
        let in_editor = |node| {
            let host = crate::editing::outer_host(&tree, node)?;
            let element = if tree.element(node).is_some() { node } else { tree.parent_element(node)? };
            Some((host, element))
        };
        std::iter::once(anchor).chain((anchor != end).then_some(end)).find_map(in_editor)
    };
    let Some((host, element)) = editor else { return };
    if focused == Some(host)
        || window_with(&cx.world, focused).document.get() != cx.world.document.borrow().owner(host)
        || cx.world.document.borrow().is_inert(element)
        || !is_focusable(cx, host)
        || element != host && !is_visible(cx, element)
    {
        return;
    }
    update(cx, Some(host), true, Caret::Selected, &|_| false);
}

pub fn set(cx: &mut Cx, new: Option<NodeId>, visible: bool) {
    update(cx, new, visible, Caret::Initialize, &|_| false);
}

/// Committing or blurring the old field may invalidate a correction target.
pub(super) fn focus_correction(cx: &mut Cx, target: NodeId, stale: &dyn Fn(&Cx) -> bool) {
    update(cx, Some(target), true, Caret::Initialize, stale);
}

pub(super) fn fragment(cx: &mut Cx, target: NodeId, entry: &str) {
    let to = delegate(cx, target);
    // Set this before callbacks so a listener can redirect even to a heading
    // that only changes the Tab starting point without taking focus.
    cx.world.input.start.set(to.or(Some(target)));
    let visible = !cx.world.input.focused_by_mouse.get();
    update(cx, to, visible, Caret::Initialize, &|cx| {
        let window = cx.window();
        window.is_closed.get() || window.navigable.entries.current().is_none_or(|now| now.id != entry)
    });
}

/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#potentially-reset-the-focus>
pub(super) fn reset_after_navigation(cx: &mut Cx, superseded: &dyn Fn(&Cx) -> bool) {
    let window = cx.window();
    let focused = cx.world.document.borrow().interaction().focused;
    // A background frame must not take focus from another document.
    if !Rc::ptr_eq(&window, &window_with(&cx.world, focused)) {
        return;
    }
    let document = window.document.get();
    let target = autofocus_delegate(cx, document).or_else(|| {
        let tree = cx.world.document.borrow();
        crate::dom::document::body(&tree, document)
            .or_else(|| crate::dom::document::root_element(&tree, document))
    });
    let Some(target) = target else { return };
    // In particular, the body outside a modal cannot take focus or redirect Tab.
    if cx.world.document.borrow().is_inert(target)
        || cx.view_of(target).layout_style(target).is_some_and(|style| style.is_inert())
    {
        return;
    }
    let to = delegate(cx, target);
    let visible = to.is_some_and(|node| focus_visible(cx, node));
    // The viewport fallback still moves the sequential starting point. Set it
    // before blur listeners so a nested navigation can choose a different one.
    cx.world.input.start.set(Some(target));
    update(cx, to.or(window.navigable.container), visible, Caret::Initialize, &|cx| {
        superseded(cx) || cx.world.document.borrow().owner(target) != document
    });
}

enum Caret {
    Initialize,
    Selected,
}

/// Moves the focus:
/// <https://html.spec.whatwg.org/multipage/interaction.html#focus-update-steps>
fn update(cx: &mut Cx, new: Option<NodeId>, visible: bool, caret: Caret, superseded: &dyn Fn(&Cx) -> bool) {
    let before = cx.world.document.borrow().interaction();
    let old = before.focused;
    if old == new {
        cx.world.document.borrow_mut().set_interaction(Interaction { focus_visible: visible, ..before });
        return;
    }
    cx.world.input.marker.set(None);
    let targets = [old, new].map(|n| n.and_then(|n| cx.wrap(n).ok()));
    cx.hold(&targets.iter().flatten().copied().collect::<Vec<_>>());
    if !super::input::commit(cx) {
        return;
    }
    // A change listener can already have moved focus, including to a field
    // that needs correcting. It has also taken care of the old field's blur.
    let current = cx.world.document.borrow().interaction();
    if current.focused != old || superseded(cx) {
        return;
    }
    // Cancel Space before blur listeners can refocus the original button.
    let active = current.active.filter(|&target| {
        let document = cx.world.document.borrow();
        !old.is_some_and(|id| {
            spook_dom::forms::pressed_control(&document, target) == Some(id)
                && document.flat_ancestors(target).any(|n| n == id)
        })
    });
    cx.world.document.borrow_mut().set_interaction(Interaction {
        focused: None,
        keyboard_active: None,
        active,
        ..current
    });
    // In a window without the focus, nothing hears of it until that is back.
    let is_used = cx.world.embedder.has_focus();
    let send = |cx: &mut Cx, target: Option<Value>, related: Option<Value>, kinds: [(&str, bool); 2]| {
        let Some(target) = target.filter(|_| is_used) else { return };
        let Some(node) = cx.node_of(target) else { return };
        for (kind, bubbles) in kinds {
            // The listener for the previous event can move or remove a frame.
            let Some(window) = cx.world.window_for(node) else { return };
            let related = related.filter(|value| {
                cx.node_of(*value).is_some_and(|n| cx.world.info_document(n) == window.document.get())
            });
            cx.in_realm(window.realm, |cx| {
                let fields =
                    [("relatedTarget", related.unwrap_or(Value::Null)), ("view", window.this.into())];
                let event = events::create(cx, "FocusEvent", kind, [bubbles, false, true], &fields);
                events::dispatch(cx, target, event);
            });
        }
    };
    send(cx, targets[0], targets[1], [("blur", false), ("focusout", true)]);
    let windows = [old, new].map(|node| window_with(&cx.world, node));
    let is_other = !Rc::ptr_eq(&windows[0], &windows[1]);
    let tell = |cx: &mut Cx, window: &Rc<Window>, kind: &str| {
        if is_used && is_other && !window.is_closed.get() {
            cx.in_realm(window.realm, |cx| {
                let this = window.this.into();
                let event = events::create(cx, "FocusEvent", kind, [false, false, true], &[("view", this)]);
                events::dispatch(cx, this, event);
            });
        }
    };
    tell(cx, &windows[0], "blur");
    // A listener may have moved it elsewhere.
    let now = cx.world.document.borrow().interaction();
    if now.focused.is_some() || superseded(cx) {
        return;
    }
    // A blur listener can disable the destination or make it inert via CSS or its slot.
    // Do not install focus (or select its text) even for a single frame.
    let available = new.is_some_and(|node| {
        let eligible = {
            let document = cx.world.document.borrow();
            document.is_connected(node) && !document.is_disabled(node) && !document.is_inert(node)
        };
        eligible && !cx.view_of(node).layout_style(node).is_some_and(|style| style.is_inert())
    });
    if !available {
        service_workers::focus_moved(&cx.world);
        if new.is_none() {
            tell(cx, &windows[1], "focus");
        }
        return;
    }
    cx.world.input.start.set(new);
    cx.world.document.borrow_mut().set_interaction(Interaction {
        focused: new,
        focus_visible: visible,
        ..now
    });
    super::input::remember(cx);
    if let Some(node) = new {
        if let Some(window) = cx.world.window_for(node) {
            window.navigation.focus_moved();
        }
        if matches!(caret, Caret::Initialize) {
            crate::editing::typing::enter(cx, node);
        }
    }
    service_workers::focus_moved(&cx.world);
    tell(cx, &windows[1], "focus");
    send(cx, targets[1], targets[0], [("focus", false), ("focusin", true)]);
}

/// Tells the page that its window got the focus or lost it. The element that has
/// it in the page stays the same.
pub fn window_changed(world: &Rc<World>, has_focus: bool) {
    service_workers::focus_moved(world);
    world.queue_for(None, Vec::new(), move |cx, _| {
        let focused = cx.world.document.borrow().interaction().focused;
        let window = window_with(&cx.world, focused);
        // A frame has a window of its own to tell.
        let is_own = |node: &NodeId| cx.world.window_for(*node).is_some_and(|own| Rc::ptr_eq(&own, &window));
        let element = focused.filter(is_own).and_then(|node| cx.wrap(node).ok());
        cx.hold(element.as_slice());
        let this: Value = window.this.into();
        let send = |cx: &mut Cx, target: Value, kind: &str, bubbles: bool| {
            if window.is_closed.get() {
                return;
            }
            cx.in_realm(window.realm, |cx| {
                let event = events::create(cx, "FocusEvent", kind, [bubbles, false, true], &[("view", this)]);
                events::dispatch(cx, target, event);
            });
        };
        let send_inside = |cx: &mut Cx, kinds: [(&str, bool); 2]| {
            for (kind, bubbles) in kinds {
                // A listener may have moved it elsewhere, and that was told.
                let is_there = cx.world.document.borrow().interaction().focused == focused;
                if let Some(element) = element.filter(|_| is_there) {
                    send(cx, element, kind, bubbles);
                }
            }
        };
        if has_focus {
            send(cx, this, "focus", false);
            send_inside(cx, [("focus", false), ("focusin", true)]);
        } else {
            send_inside(cx, [("blur", false), ("focusout", true)]);
            send(cx, this, "blur", false);
        }
    });
}

/// A page waiting only for blur may have no animation callbacks or timers.
/// Schedule rendering, leaving the final decision to fixup after scripts run.
pub(crate) fn eligibility_changed(cx: &Cx) {
    let document = cx.world.document.borrow();
    if let Some(node) = document.interaction().focused
        && (document.is_disabled(node) || document.is_inert(node))
    {
        // Re-enabling before the next frame must not revive a drag.
        cx.world.input.cancel_slider(node);
        cx.world.embedder.wake_for_frame();
    }
}

/// Recheck effective disabledness here: a fieldset's first legend can change
/// without any attribute change on the focused control itself.
/// <https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering>
pub fn fix(cx: &mut Cx) {
    let focused = cx.world.document.borrow().interaction().focused;
    if let Some(node) = focused.filter(|node| !is_focusable(cx, *node)) {
        focus_viewport(cx, node);
    }
}

/// The starting point can outlive its node. A gap follows the preceding
/// sibling, including any children it gains before the next key press.
#[derive(Default)]
pub(super) struct Start(Cell<Option<Position>>);

#[derive(Clone, Copy)]
enum Position {
    At(NodeId),
    Gap { parent: NodeId, previous: Option<NodeId> },
}

impl Position {
    fn node(self) -> NodeId {
        match self {
            Self::At(node) | Self::Gap { parent: node, .. } => node,
        }
    }
}

impl Start {
    pub(super) fn set(&self, node: Option<NodeId>) {
        self.0.set(node.map(Position::At));
    }

    pub(super) fn after(&self, document: &Document, node: NodeId) {
        let parent = document.flat_parent(node);
        self.0.set(parent.map(|parent| Position::Gap { parent, previous: Some(node) }));
    }

    fn before(&self, document: &Document, node: NodeId) {
        self.0.set(document.flat_parent(node).map(|parent| {
            let previous = if document.slot_of(node).is_some() {
                document.slotted(parent).into_iter().take_while(|n| *n != node).last()
            } else {
                document.previous_sibling(node)
            };
            Position::Gap { parent, previous }
        }));
    }
}

/// A state-preserving move keeps focus, but cannot take the gap that was
/// next to the moved node along with it.
pub fn moving(cx: &Cx, node: NodeId) {
    let start = &cx.world.input.start;
    if let Some(Position::Gap { previous: Some(previous), .. }) = start.0.get()
        && previous == node
    {
        start.before(&cx.world.document.borrow(), node);
    }
}

fn contains_focus(cx: &Cx, outer: NodeId, mut inner: NodeId) -> bool {
    let document = cx.world.document.borrow();
    for _ in 0..=MOST_SCOPES {
        if document.owner(outer) == document.owner(inner) {
            return document.is_shadow_including_ancestor(outer, inner);
        }
        let Some(frame) = cx.world.window_for(inner).and_then(|w| w.navigable.container) else {
            break;
        };
        inner = frame;
    }
    false
}

/// An element that is removed loses the focus without anyone being told.
pub fn removing(cx: &mut Cx, node: NodeId) {
    super::input::removing(cx, node);
    let now = cx.world.document.borrow().interaction();
    let start = &cx.world.input.start;
    let focused = now.focused.filter(|n| !contains_focus(cx, node, *n));
    let lost = focused != now.focused
        || start.0.get().is_some_and(|at| Some(at.node()) != focused && contains_focus(cx, node, at.node()));
    if lost {
        start.before(&cx.world.document.borrow(), node);
    } else {
        moving(cx, node);
    }
    let is_gone =
        |n: Option<NodeId>| n.filter(|n| !cx.world.document.borrow().is_shadow_including_ancestor(node, *n));
    let next = Interaction {
        focused,
        hovered: is_gone(now.hovered),
        active: is_gone(now.active),
        keyboard_active: now.keyboard_active.filter(|&id| Some(id) == focused),
        ..now
    };
    cx.world.document.borrow_mut().set_interaction(next);
    if now.focused.is_some() && focused.is_none() {
        cx.world.input.marker.set(None);
        // Removal is silent. Do not commit this edit on the next focus change.
        super::input::remember(cx);
    }
}

/// The element that the tab key goes to:
/// <https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation>
pub fn next(cx: &Cx, backwards: bool) -> Option<NodeId> {
    let now = cx.world.document.borrow().interaction();
    let target = {
        let document = cx.world.document.borrow();
        document.target(cx.window().document.get()).filter(|target| document.is_connected(*target))
    };
    // A click can give a panel the focus without moving the user's place to
    // its beginning. A later focus change or move out of the panel supersedes it.
    let inside = |outer, node| cx.world.document.borrow().flat_ancestors(node).any(|n| n == outer);
    let start = cx
        .world
        .input
        .start
        .0
        .get()
        .filter(|at| now.focused.is_none_or(|n| inside(n, at.node())))
        .or(now.focused.map(Position::At))
        .or(target.map(Position::At));
    let mut order = Order {
        cx,
        invoked: overlays::popover::invoked(cx),
        reading: FastMap::default(),
        regions: FastSet::default(),
        groups: FastMap::default(),
        inactive: FastSet::default(),
        excluded: FastSet::default(),
        found: Vec::new(),
        entered: FastMap::default(),
        start,
        gap: None,
    };
    order.add_scope(cx.window().document.get(), false, 0);
    let fragment = match start {
        Some(Position::At(node))
            if target == Some(node)
                && now.focused.is_none_or(|focused| focused == node)
                && !order.eligible(node) =>
        {
            order.after_fragment(node, backwards)
        }
        _ => None,
    };
    if backwards {
        order.found.reverse();
    }
    let found = &order.found;
    let from: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let mut from = start.map(Position::node).filter(|from| document.is_connected(*from));
        let mut ancestors = Vec::new();
        for _ in 0..=MOST_SCOPES {
            let Some(node) = from else { break };
            ancestors.extend(document.flat_ancestors(node));
            if document.owner(node) == cx.window().document.get() {
                break;
            }
            // A script can focus a child of a frame excluded from the tab order.
            from = cx.world.window_for(node).and_then(|window| window.navigable.container);
        }
        ancestors
    };
    let places = from.iter().filter_map(|from| found.iter().position(|node| node == from));
    let at = match order.gap {
        Some(at) if backwards => found.len() - at,
        Some(at) => at,
        None => places.into_iter().next().map_or(0, |at| at + 1),
    };
    let stops = |at| {
        let (before, after) = found.split_at(at);
        let order = &order;
        let mut skipped = FastSet::default();
        after.iter().chain(before).copied().filter(move |n| {
            !order.entered.contains_key(n)
                && !skipped.contains(n)
                && order.eligible(*n)
                && radio_stop(cx, *n, &mut skipped)
        })
    };
    if let Some(at) = fragment {
        return stops(at).next();
    }
    let Some(panel) = now.focused.filter(|n| !matches!(start, Some(Position::At(at)) if at == *n)) else {
        return stops(at).next();
    };
    let next = stops(at).find(|n| *n != panel);
    // A numbered panel can be far from its unnumbered contents in tab
    // order. On leaving it, resume at the panel's own position.
    if index_of(&cx.world.document.borrow(), panel).is_some_and(|index| index > 0)
        && next.is_none_or(|n| !inside(panel, n))
        && let Some(place) = found.iter().position(|n| *n == panel)
    {
        return stops(place + 1).find(|n| !inside(panel, *n));
    }
    next
}

fn navigation_stop(
    cx: &Cx,
    node: NodeId,
    regions: &FastSet<NodeId>,
    groups: &FastMap<NodeId, markers::Group>,
) -> bool {
    if !regions.contains(&node) {
        return is_stop(cx, node);
    }
    let document = cx.world.document.borrow();
    if index_of(&document, node).is_some() || is_control(&document, node) {
        drop(document);
        return is_stop(cx, node);
    }
    let mut open: Vec<_> = document.flat_children(node).collect();
    drop(document);
    if delegates_focus(cx, node) || !is_focusable(cx, node) {
        return false;
    }
    if groups.contains_key(&node) {
        return true;
    }
    // A keyboard-accessible descendant already gives the user a way to scroll.
    while let Some(child) = open.pop() {
        if is_stop(cx, child)
            || (regions.contains(&child)
                && index_of(&cx.world.document.borrow(), child).is_none()
                && is_focusable(cx, child))
        {
            return false;
        }
        open.extend(cx.world.document.borrow().flat_children(child));
    }
    true
}

fn is_stop(cx: &Cx, node: NodeId) -> bool {
    let index = {
        let document = cx.world.document.borrow();
        let is_listed = || is_control(&document, node) || has_default_summary(&document, node);
        index_of(&document, node).or_else(|| is_listed().then_some(0))
    };
    index.is_some_and(|index| index >= 0)
        && !delegates_focus(cx, node)
        && can_have_focus(cx, node, true)
        // A slot orders its contents even when it has no box of its own.
        // Only a slot that generates a box can itself be a tab stop.
        && (!is_shadow_slot(&cx.world.document.borrow(), node)
            || cx.view_of(node).computed_value(node, None, "display").as_deref() != Some("contents"))
}

fn is_shadow_slot(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("slot"))
        && matches!(document.data(document.root_of(node)), Some(NodeData::ShadowRoot { .. }))
}

/// Puts elements in the order that the tab key goes through them:
/// <https://html.spec.whatwg.org/multipage/interaction.html#focus-navigation-scope-owner>
struct Order<'a, 'b> {
    cx: &'a Cx<'b>,
    reading: FastMap<NodeId, Vec<NodeId>>,
    regions: FastSet<NodeId>,
    groups: FastMap<NodeId, markers::Group>,
    inactive: FastSet<NodeId>,
    excluded: FastSet<NodeId>,
    /// Open popovers, each after what opened it.
    invoked: Vec<(NodeId, NodeId)>,
    found: Vec<NodeId>,
    /// The children's span in sequential order. The container gets no extra stop.
    entered: FastMap<NodeId, std::ops::Range<usize>>,
    start: Option<Position>,
    gap: Option<usize>,
}

/// How deep scopes can be in each other.
const MOST_SCOPES: u32 = 200;

impl Order<'_, '_> {
    fn eligible(&self, node: NodeId) -> bool {
        !self.excluded.contains(&node) && navigation_stop(self.cx, node, &self.regions, &self.groups)
    }

    /// A fragment outside sequential order uses the DOM selection mechanism.
    /// Only the first step uses shadow-including tree order. Keep the ordinary
    /// scope exclusions, and enter a frame in its own sequential order.
    fn after_fragment(&self, target: NodeId, backwards: bool) -> Option<usize> {
        let document = self.cx.world.document.borrow();
        let root = document.owner(target);
        let mut tree = document.shadow_including_descendants(root);
        drop(document);
        if backwards {
            tree.reverse();
        }
        let start = tree.iter().position(|&node| node == target)?;
        let positions: FastMap<_, _> =
            self.found.iter().copied().enumerate().map(|(i, node)| (node, i)).collect();
        let mut skipped = FastSet::default();
        for node in &tree[start + 1..] {
            let Some(&index) = positions.get(node) else { continue };
            if skipped.contains(node) || !self.eligible(*node) {
                continue;
            }
            if let Some(children) = self.entered.get(node) {
                return Some(if backwards { self.found.len() - children.end } else { children.start });
            }
            if radio_stop(self.cx, *node, &mut skipped) {
                return Some(if backwards { self.found.len() - index - 1 } else { index });
            }
        }
        // Leave a child document at its container. At the outer edge the
        // engine wraps to the first (or last) ordinary sequential stop.
        if root == self.cx.window().document.get() {
            return Some(0);
        }
        let frame = self.cx.world.window_for(target)?.navigable.container?;
        let index = *positions.get(&frame)?;
        let end = self.entered.get(&frame).map_or(index + 1, |children| children.end);
        Some(if backwards { self.found.len() - index } else { end })
    }

    /// Insert the gap into tree order before sorting each scope. It has no
    /// element, so neither Tab direction skips a surviving neighbor.
    fn add_children(&self, open: &mut Vec<Option<NodeId>>, node: NodeId, document: &Document) {
        let from = open.len();
        if let Some(children) = self.reading.get(&node) {
            open.extend(children.iter().copied().map(Some));
        } else {
            open.extend(document.flat_children(node).map(Some));
        }
        if let Some(Position::Gap { parent, previous }) = self.start
            && parent == node
        {
            let at = open[from..].iter().position(|n| *n == previous).map_or(0, |i| i + 1);
            open.insert(from + at, None);
        }
        open[from..].reverse();
    }

    /// Adds nodes and what is in them. A shadow tree, a slot and a popover are
    /// scopes: those around them see each as a whole.
    fn add_scope(&mut self, root: NodeId, popover: bool, depth: u32) {
        if depth == 0 || self.cx.world.document.borrow().owner(root) == root {
            self.reading.extend(self.cx.view_of(root).reading_scopes());
            for node in self.cx.view_of(root).scroll_regions() {
                self.regions.insert(node);
                let index = index_of(&self.cx.world.document.borrow(), node);
                if index.is_none_or(|i| i >= 0)
                    && let Some(group) = markers::Group::of(self.cx, node)
                {
                    self.inactive.extend(group.inactive());
                    self.excluded.extend(group.excluded().iter().copied());
                    self.groups.insert(node, group);
                }
            }
        }
        let reading = !popover && self.reading.contains_key(&root);
        let mut items = Vec::new();
        let mut open = Vec::new();
        if popover {
            open.push(Some(root));
        } else {
            self.add_children(&mut open, root, &self.cx.world.document.borrow());
        }
        while let Some(node) = open.pop() {
            let Some(node) = node else {
                items.push((0, None, false));
                continue;
            };
            if self.inactive.contains(&node)
                || (node != root && self.invoked.iter().any(|(_, popover)| *popover == node))
            {
                continue;
            }
            let document = self.cx.world.document.borrow();
            if let Some(element) = document.element(node) {
                let frame = element.is_html("iframe") || element.is_html("frame") || element.holds_document();
                items.push((index_of(&document, node).unwrap_or(0), Some(node), frame));
                if frame {
                    continue;
                }
            }
            if !reading
                && !self.reading.contains_key(&node)
                && !self.groups.contains_key(&node)
                && !Self::owns_scope(&document, node)
            {
                self.add_children(&mut open, node, &document);
            }
        }
        // Those with a positive number come first, in that order.
        if !reading {
            items.sort_by_key(|(index, ..)| if *index > 0 { *index } else { i32::MAX });
        }
        for (index, node, frame) in items {
            let Some(node) = node else {
                self.gap = Some(self.found.len());
                continue;
            };
            let after = self.groups.get(&node).is_some_and(markers::Group::after);
            if !after || depth >= MOST_SCOPES {
                self.found.push(node);
            }
            if depth >= MOST_SCOPES {
                continue;
            }
            if frame && index >= 0 && is_focusable(self.cx, node) {
                self.add_frame(node, depth + 1);
            }
            if !frame
                && index >= 0
                && (reading
                    || self.reading.contains_key(&node)
                    || self.groups.contains_key(&node)
                    || Self::owns_scope(&self.cx.world.document.borrow(), node))
            {
                self.add_scope(node, false, depth + 1);
            }
            if after {
                self.found.push(node);
            }
            let popovers = self.invoked.iter().filter(|(source, _)| *source == node);
            for popover in popovers.map(|(_, popover)| *popover).collect::<Vec<_>>() {
                self.add_scope(popover, true, depth + 1);
            }
        }
    }

    fn add_frame(&mut self, node: NodeId, depth: u32) {
        let Some(frame) = self.cx.world.navigable_in(node) else { return };
        let Some(window) = frame.window().filter(|w| !w.is_closed.get()) else { return };
        // Positive tabindex values inside a frame sort only within that frame.
        let start = self.found.len();
        self.add_scope(window.document.get(), false, depth);
        if self.found[start..].iter().any(|n| self.eligible(*n)) {
            self.entered.insert(node, start..self.found.len());
        }
    }

    fn owns_scope(document: &Document, node: NodeId) -> bool {
        document.shadow_root(node).is_some() || is_shadow_slot(document, node)
    }
}

/// In either direction a group has one stop: the checked radio if available,
/// otherwise the first eligible member. Keep intervening controls in order.
fn radio_stop(cx: &Cx, node: NodeId, skipped: &mut FastSet<NodeId>) -> bool {
    let (group, checked) = {
        let document = cx.world.document.borrow();
        if !document.element(node).is_some_and(spook_dom::forms::radio::is_radio) {
            return true;
        }
        let mut group = super::forms::radio_group(&document, node);
        if group.is_empty() {
            return true;
        }
        group.push(node);
        let checked = group.iter().copied().find(|id| document.element(*id).is_some_and(|e| e.is_checked()));
        (document.in_order(document.root_of(node), group), checked)
    };
    let available = |id: &NodeId| *id == node || is_stop(cx, *id);
    let stop = checked.filter(available).or_else(|| group.iter().copied().find(available));
    skipped.extend(group.into_iter().filter(|id| Some(*id) != stop));
    stop == Some(node)
}
