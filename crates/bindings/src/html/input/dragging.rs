//! Something in a page is dragged to somewhere else in it:
//! <https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model>
//!
//! Known gaps: nothing shows what is dragged, pages only hear of it when the
//! mouse moves, selected text cannot be dragged, and files that a page adds get
//! lost.

use super::{DRAG, Mouse, button_bit, dropping, hover, modifier_fields, place_of, send};
use crate::dom::events;
use crate::html::capture;
use crate::html::data_transfer::{self, Access};
use crate::html::loads;
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::{Interaction, Namespace, NodeId};
use spook_js::Value;

/// Links are dragged from further away, as many people move a bit in a click.
const LINK_DRAG: f64 = 12.0;

/// What is dragged, or will be once the mouse is far enough.
pub struct Drag {
    source: NodeId,
    from: (f64, f64),
    /// How far that is.
    far: f64,
    is_started: bool,
    /// Texts by their types.
    items: Vec<(String, String)>,
    /// What the page lets others do with it.
    allowed: String,
    /// What gets the events now.
    over: Option<NodeId>,
    /// What letting go here does, or "none".
    effect: String,
}

/// What an event left behind.
struct Told {
    goes_on: bool,
    items: Vec<(String, String)>,
    allowed: String,
    effect: String,
}

/// What a press on an element would drag, and from how far. Controls that use
/// the mouse themselves and text that can be edited come first.
pub fn source_of(cx: &Cx, target: NodeId) -> Option<(NodeId, f64)> {
    let tree = cx.world.document.borrow();
    let mut is_control = false;
    for node in tree.flat_ancestors(target) {
        let Some(element) = tree.element(node) else { continue };
        let is_input = element.is_html("input");
        let has_own_use = element.is_text_control()
            || element.is_html("select")
            || is_input && element.input_type() == "range"
            || tree.is_editing_host(node);
        if has_own_use {
            return None;
        }
        is_control |= is_input || element.is_html("button");
        let is_set = |to: &str| {
            element.namespace == Namespace::Html
                && element.attr("draggable").is_some_and(|value| value.eq_ignore_ascii_case(to))
        };
        if is_set("true") {
            return Some((node, DRAG));
        }
        if is_control || is_set("false") {
            continue;
        }
        if element.is_html("img") {
            return Some((node, DRAG));
        }
        if element.is_html("a") && element.link().is_some() {
            return Some((node, LINK_DRAG));
        }
    }
    None
}

/// The mouse was pressed on something that can be dragged.
pub fn arm(cx: &Cx, (source, far): (NodeId, f64), mouse: Mouse) {
    cx.world.input.dragging.replace(Some(Drag {
        source,
        from: (mouse.x, mouse.y),
        far,
        is_started: false,
        items: Vec::new(),
        allowed: "uninitialized".to_owned(),
        over: None,
        effect: "none".to_owned(),
    }));
}

/// Whether pages hear of a drag instead of the mouse.
pub fn is_started(world: &World) -> bool {
    world.input.dragging.borrow().as_ref().is_some_and(|drag| drag.is_started)
}

/// Whether what is dropped may be used in some way.
fn allows(allowed: &str, effect: &str) -> bool {
    match effect {
        "copy" => matches!(allowed, "copy" | "copyLink" | "copyMove" | "all" | "uninitialized"),
        "link" => matches!(allowed, "link" | "copyLink" | "linkMove" | "all" | "uninitialized"),
        "move" => matches!(allowed, "move" | "copyMove" | "linkMove" | "all" | "uninitialized"),
        _ => false,
    }
}

/// What happens if the page does not say more.
fn usual_effect(allowed: &str) -> &'static str {
    ["copy", "link", "move"].into_iter().find(|effect| allows(allowed, effect)).unwrap_or("none")
}

/// What happens to text over a field or an editor if the page leaves that to the
/// browser.
fn own_effect(cx: &Cx, drag: &Drag, under: NodeId, mouse: Mouse) -> &'static str {
    let is_wanted =
        dropping::text_of(&drag.items).is_some() && dropping::place_at(cx, under, mouse).is_some();
    let effects = ["copy", "move"].into_iter().find(|effect| allows(&drag.allowed, effect));
    effects.filter(|_| is_wanted).unwrap_or("none")
}

/// Sends an event with what is dragged.
fn tell(
    cx: &mut Cx,
    drag: &Drag,
    target: NodeId,
    kind: &str,
    mouse: Mouse,
    effect: &str,
    related: Option<NodeId>,
) -> Option<Told> {
    if !cx.world.document.borrow().is_connected(target) {
        return None;
    }
    let window = cx.world.window_for(target)?;
    let [x, y] = place_of(cx, &window);
    // Other documents are none of its business.
    let own = cx.world.info_document(target);
    let related = related.filter(|node| cx.world.info_document(*node) == own);
    cx.in_realm(window.realm, |cx| {
        let object = cx.wrap(target).ok()?;
        let access = match kind {
            "dragstart" => Access::Change,
            "drop" => Access::Read,
            // Only what kinds of data there are.
            _ => Access::Kinds,
        };
        let transfer = data_transfer::for_drag(cx, access, &drag.items, &drag.allowed, effect);
        cx.hold(&[transfer]);
        let related = related.and_then(|node| cx.wrap(node).ok()).unwrap_or(Value::Null);
        let mut fields: Vec<(&'static str, Value)> = vec![
            ("view", cx.window().this.into()),
            ("clientX", (mouse.x - x).into()),
            ("clientY", (mouse.y - y).into()),
            ("screenX", (mouse.x - x).into()),
            ("screenY", (mouse.y - y).into()),
            ("buttons", u32::from(cx.world.input.buttons.get()).into()),
            ("relatedTarget", related),
            ("dataTransfer", transfer),
        ];
        fields.extend(modifier_fields(mouse.modifiers));
        let is_cancelable = !matches!(kind, "dragleave" | "dragend");
        let event = events::create(cx, "DragEvent", kind, [true, is_cancelable, true], &fields);
        let goes_on = events::dispatch(cx, object, event);
        let items = data_transfer::items(cx, transfer);
        let (allowed, effect) = data_transfer::effects(cx, transfer);
        data_transfer::close(cx, transfer);
        Some(Told { goes_on, items, allowed, effect })
    })
}

/// The mouse moved. Once it is far enough, the page may still say no.
pub fn start(cx: &mut Cx, mouse: Mouse) {
    let is_far = |drag: &mut Drag| {
        !drag.is_started && (mouse.x - drag.from.0).abs().max((mouse.y - drag.from.1).abs()) >= drag.far
    };
    let world = cx.world.clone();
    let Some(mut drag) = world.input.dragging.borrow_mut().take_if(is_far) else { return };
    let source = drag.source;
    if let Some(address) = address(cx, source) {
        drag.items.push(("text/uri-list".to_owned(), address));
    }
    let Some(told) = tell(cx, &drag, source, "dragstart", mouse, "none", None) else { return };
    if !told.goes_on {
        return;
    }
    (drag.items, drag.allowed, drag.is_started) = (told.items, told.allowed, true);
    // From here on, nobody hears of the mouse itself, not even that it is
    // released: <https://w3c.github.io/pointerevents/#the-pointercancel-event>
    if world.document.borrow().is_connected(source) {
        send(cx, source, "pointercancel", mouse, &[]);
    }
    capture::end(cx, mouse);
    let input = &world.input;
    input.pressed.borrow_mut().retain(|click| click.mouse.button != 0);
    input.last_click.set(None);
    let now = world.document.borrow().interaction();
    world.document.borrow_mut().set_interaction(Interaction { active: None, ..now });
    input.dragging.replace(Some(drag));
    follow(cx, mouse, true);
}

/// The address of a link or a picture.
fn address(cx: &Cx, node: NodeId) -> Option<String> {
    let link = {
        let tree = cx.world.document.borrow();
        let element = tree.element(node)?;
        match element.name.as_str() {
            "a" => Some(element.link()?.to_owned()),
            "img" => None,
            _ => return None,
        }
    };
    let address = link.or_else(|| loads::address(cx, node))?;
    cx.world.resolve(node, &address).map(String::from)
}

/// Tells pages where the drag is now, if anything changed.
pub fn follow(cx: &mut Cx, mouse: Mouse, is_new: bool) {
    let world = cx.world.clone();
    let has_moved = world.input.pointer.get().position() != Some((mouse.x, mouse.y));
    world.input.pointer.get().update(&world, mouse);
    let Some(mut drag) = world.input.dragging.take() else { return };
    let under = world.embedder.target_at(mouse.x, mouse.y);
    if is_new || has_moved || under != drag.over {
        tell(cx, &drag, drag.source, "drag", mouse, "none", None);
        let usual = usual_effect(&drag.allowed);
        let old = drag.over;
        if old != under {
            drag.over = under;
            if let Some(new) = under {
                tell(cx, &drag, new, "dragenter", mouse, usual, old);
            }
            if let Some(old) = old {
                tell(cx, &drag, old, "dragleave", mouse, "none", under);
            }
        }
        // Pages have to cancel this to take something. Text goes into fields
        // without that.
        let told =
            under.and_then(|node| Some((node, tell(cx, &drag, node, "dragover", mouse, usual, None)?)));
        drag.effect = match told {
            Some((node, told)) if told.goes_on => own_effect(cx, &drag, node, mouse).to_owned(),
            Some((_, told)) if allows(&drag.allowed, &told.effect) => told.effect,
            _ => "none".to_owned(),
        };
    }
    world.input.dragging.replace(Some(drag));
}

/// Drops what is dragged where the mouse is, or nowhere.
pub fn end(cx: &mut Cx, mouse: Mouse, drops: bool) {
    if drops {
        follow(cx, mouse, false);
    }
    let world = cx.world.clone();
    let Some(drag) = world.input.dragging.take() else { return };
    world.input.buttons.set(world.input.buttons.get() & !button_bit(0));
    let effect = if drops { drag.effect.as_str() } else { "none" };
    if let Some(over) = drag.over {
        let kind = if effect == "none" { "dragleave" } else { "drop" };
        let told = tell(cx, &drag, over, kind, mouse, effect, None);
        let is_left_to_us = kind == "drop" && told.is_some_and(|told| told.goes_on);
        // Listeners may have locked or removed what is there.
        if let Some(place) = is_left_to_us.then(|| dropping::place_at(cx, over, mouse)).flatten() {
            dropping::insert(cx, place, &drag.items);
        }
    }
    tell(cx, &drag, drag.source, "dragend", mouse, effect, None);
    let under = world.embedder.target_at(mouse.x, mouse.y);
    hover(cx, mouse, under);
}
