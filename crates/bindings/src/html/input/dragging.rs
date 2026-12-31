//! Something in a page is dragged to somewhere else in it:
//! <https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model>
//!
//! Known gaps: files that a page adds get lost, an element for the picture shows
//! only if it is in the page, and files from elsewhere show no caret or effect.

use super::dropping::{self, Place};
use super::{
    DRAG, FieldAnchor, FieldDrag, Modifiers, Mouse, button_bit, date, editable_part, hover, is_text,
    modifier_fields, place_of, reachable, selected_field_text, send, start_selecting, text_at,
};
use crate::dom::events;
use crate::dom::range::{self, Point};
use crate::editing::typing;
use crate::embedder::Rect;
use crate::fetch::blob::Blob;
use crate::html::capture;
use crate::html::data_transfer::{self, Access};
use crate::html::{files, forms, loads};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::{Interaction, Namespace, NodeId};
use spook_js::Value;

/// Links are dragged from further away, as many people move a bit in a click.
const LINK_DRAG: f64 = 12.0;

/// Selected text that the mouse is pressed on.
#[derive(Clone, Copy)]
pub enum Text {
    /// The node with the letter there, the document, and what is selected in it.
    Page(NodeId, NodeId, (Point, Point)),
    /// A text control, where that is in its text, and what is selected in it.
    Field(NodeId, u32, (u32, u32)),
}

/// What is dragged, or will be once the mouse is far enough.
pub struct Drag {
    source: NodeId,
    /// The element that was pressed.
    pressed: NodeId,
    text: Option<Text>,
    from: Mouse,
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
    /// The keys that this was for.
    modifiers: Modifiers,
}

/// What events say about what is dragged.
#[derive(Clone, Copy)]
pub struct Carried<'a> {
    pub items: &'a [(String, String)],
    pub files: &'a [Blob],
    /// What may be done with it.
    pub allowed: &'a str,
}

impl Drag {
    fn carried(&self) -> Carried<'_> {
        Carried { items: &self.items, files: &[], allowed: &self.allowed }
    }
}

/// Where files go that the user drops on a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Landing {
    /// The page or a control in it takes them.
    Taken,
    /// The page says that they must not be dropped there.
    Refused,
    /// The page does not care about them, so that the host can open them.
    Unwanted,
}

/// What an event left behind.
struct Told {
    goes_on: bool,
    items: Vec<(String, String)>,
    allowed: String,
    effect: String,
    /// What a page wants to show for it.
    image: Option<(NodeId, [f64; 2])>,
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
    arm_with(cx, source, (source, None), mouse, far);
}

/// The mouse was pressed on selected text of an element.
pub fn arm_text(cx: &Cx, text: Text, pressed: NodeId, mouse: Mouse) {
    let (Text::Page(source, ..) | Text::Field(source, ..)) = text;
    arm_with(cx, source, (pressed, Some(text)), mouse, DRAG);
}

fn arm_with(cx: &Cx, source: NodeId, (pressed, text): (NodeId, Option<Text>), from: Mouse, far: f64) {
    cx.world.input.dragging.replace(Some(Drag {
        source,
        pressed,
        text,
        from,
        far,
        is_started: false,
        items: Vec::new(),
        allowed: "uninitialized".to_owned(),
        over: None,
        effect: "none".to_owned(),
        modifiers: from.modifiers,
    }));
}

/// The selected text under the mouse. In a control it has to show already that it
/// is selected, and passwords stay where they are.
pub fn selected_at(cx: &mut Cx, target: NodeId, mouse: Mouse) -> Option<Text> {
    let window = cx.world.window_for(target)?;
    let [x, y] = place_of(cx, &window);
    let (x, y) = (mouse.x - x, mouse.y - y);
    let is_in = |area: &Rect| {
        (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
    };
    if is_text(cx, target) {
        let focused = cx.world.document.borrow().interaction().focused;
        if focused != Some(target)
            || date::current(cx, target).is_some()
            || !window.view.selected_areas(target).iter().any(is_in)
        {
            return None;
        }
        selected_field_text(&cx.world.document.borrow(), target)?;
        let at = window.view.control_text_at(target, x, y)?;
        return Some(Text::Field(target, at, forms::selection(cx, target)));
    }
    let document = window.document.get();
    let (anchor, focus) = range::ends_of(cx, document).filter(|(anchor, focus)| anchor != focus)?;
    if !window.view.can_select(target) || !window.view.has_text_at(target, x, y) {
        return None;
    }
    let under = text_at(cx, document, mouse)?.under;
    let tree = cx.world.document.borrow();
    let is_control = |node: NodeId| {
        tree.element(node)
            .is_some_and(|e| ["button", "select", "input", "textarea"].iter().any(|name| e.is_html(name)))
    };
    if tree.flat_ancestors(target).any(is_control) {
        return None;
    }
    let is_before = |a, b| range::compare_composed(&tree, a, b).is_lt();
    let (start, end) = if is_before(focus, anchor) { (focus, anchor) } else { (anchor, focus) };
    // The letter under the mouse starts there.
    (!is_before(under, start) && is_before(under, end)).then_some(Text::Page(
        under.0,
        document,
        (anchor, focus),
    ))
}

/// Whether nothing else is selected since then.
pub fn is_selected(cx: &mut Cx, text: Text) -> bool {
    match text {
        Text::Page(node, document, ends) => {
            let is_there = cx.world.document.borrow().is_connected(node);
            is_there && range::ends_of(cx, document) == Some(ends)
        }
        Text::Field(node, _, ends) => {
            let focused = cx.world.document.borrow().interaction().focused;
            focused == Some(node) && is_text(cx, node) && forms::selection(cx, node) == ends
        }
    }
}

/// Does what pressing the mouse does elsewhere, as selected text is not dragged
/// after all.
pub fn press_after_all(cx: &mut Cx, drag: &Drag) {
    let Some(text) = drag.text else { return };
    if !is_selected(cx, text) {
        return;
    }
    match text {
        Text::Page(..) => start_selecting(cx, drag.pressed, drag.from, 1),
        Text::Field(node, at, _) => {
            let changed = forms::move_selection(cx, node, at, at);
            let anchor = FieldAnchor::Caret(at);
            cx.world.input.field_drag.set(Some(FieldDrag { node, anchor, changed }));
        }
    }
}

/// Whether text goes away where it is dragged from, unless the page wants
/// something else. The user can hold a key to keep it there.
fn moves(cx: &mut Cx, drag: &Drag, mouse: Mouse) -> bool {
    let copies = if cfg!(target_os = "macos") { mouse.modifiers.alt } else { mouse.modifiers.control };
    !copies
        && match drag.text {
            Some(Text::Page(_, document, _)) => typing::can_remove(cx, document),
            Some(Text::Field(node, ..)) => editable_part(cx, node).is_some(),
            None => false,
        }
}

/// Whether text would be dropped into itself, or moved to where it is.
fn is_inside(cx: &Cx, text: Option<Text>, place: Place, moves: bool) -> bool {
    let (from_start, from_end) = match (text, place) {
        (Some(Text::Field(node, _, (start, end))), Place::Field(other, at)) if node == other => {
            (at.cmp(&start), at.cmp(&end))
        }
        (Some(Text::Page(_, document, (anchor, focus))), Place::Editor(_, at)) => {
            let tree = cx.world.document.borrow();
            if tree.owner(at.0) != document {
                return false;
            }
            let order = |a, b| range::compare_composed(&tree, a, b);
            let (start, end) = if order(focus, anchor).is_lt() { (focus, anchor) } else { (anchor, focus) };
            (order(at, start), order(at, end))
        }
        _ => return false,
    };
    if moves { from_start.is_ge() && from_end.is_le() } else { from_start.is_gt() && from_end.is_lt() }
}

/// Whether pages hear of a drag instead of the mouse.
pub fn is_started(world: &World) -> bool {
    world.input.dragging.borrow().as_ref().is_some_and(|drag| drag.is_started)
}

/// Where the mouse has what it drags, if pages hear of that.
pub fn place(world: &World) -> Option<[f64; 2]> {
    let (x, y) = world.input.pointer.get().position().filter(|_| is_started(world))?;
    Some([x, y])
}

/// Tells pages again that something is dragged while the mouse rests, which they
/// may use to scroll or to open what is below.
pub fn rest(cx: &mut Cx) {
    let world = cx.world.clone();
    let modifiers = world.input.dragging.borrow().as_ref().map(|drag| drag.modifiers);
    if let (Some([x, y]), Some(modifiers)) = (place(&world), modifiers) {
        follow(cx, Mouse { x, y, modifiers, ..Mouse::default() }, true);
    }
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
fn usual_effect(allowed: &str, moves: bool) -> &'static str {
    let moves = moves && allowed == "uninitialized";
    let effects = if moves { ["move", "copy", "link"] } else { ["copy", "link", "move"] };
    effects.into_iter().find(|effect| allows(allowed, effect)).unwrap_or("none")
}

/// What happens to text over a field or an editor if the page leaves that to the
/// browser.
fn own_effect(cx: &Cx, drag: &Drag, under: NodeId, mouse: Mouse, moves: bool) -> &'static str {
    let place = dropping::text_of(&drag.items).and_then(|_| dropping::place_at(cx, under, mouse));
    if place.is_none_or(|place| is_inside(cx, drag.text, place, moves)) {
        return "none";
    }
    let effects = if moves { ["move", "copy"] } else { ["copy", "move"] };
    effects.into_iter().find(|effect| allows(&drag.allowed, effect)).unwrap_or("none")
}

/// Sends an event with what is dragged.
fn tell(
    cx: &mut Cx,
    carried: Carried,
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
        let transfer = data_transfer::for_drag(cx, access, carried, effect);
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
        let image = data_transfer::image(cx, transfer);
        data_transfer::close(cx, transfer);
        Some(Told { goes_on, items, allowed, effect, image })
    })
}

/// The mouse moved. Once it is far enough, the page may still say no.
pub fn start(cx: &mut Cx, mouse: Mouse) {
    let is_far = |drag: &mut Drag| {
        let (x, y) = (mouse.x - drag.from.x, mouse.y - drag.from.y);
        !drag.is_started && x.abs().max(y.abs()) >= drag.far
    };
    let world = cx.world.clone();
    let Some(mut drag) = world.input.dragging.borrow_mut().take_if(is_far) else { return };
    let source = drag.source;
    if let Some(text) = drag.text {
        if !is_selected(cx, text) {
            return;
        }
        drag.items = match text {
            Text::Page(_, document, _) => typing::selected_items(cx, document),
            Text::Field(node, ..) => {
                let text = selected_field_text(&world.document.borrow(), node);
                text.map(|text| ("text/plain".to_owned(), text)).into_iter().collect()
            }
        };
        if drag.items.is_empty() {
            return press_after_all(cx, &drag);
        }
    } else if let Some(address) = address(cx, source) {
        drag.items.push(("text/uri-list".to_owned(), address));
    }
    // Pages keep where in the element that was, to put it down the same way.
    let pressed = Mouse { modifiers: mouse.modifiers, ..drag.from };
    let Some(told) = tell(cx, drag.carried(), source, "dragstart", pressed, "none", None) else { return };
    if !told.goes_on {
        // The user can still select something else from there.
        return press_after_all(cx, &drag);
    }
    (drag.items, drag.allowed, drag.is_started) = (told.items, told.allowed, true);
    show(cx, &drag, told.image);
    // From here on, nobody hears of the mouse itself, not even that it is
    // released: <https://w3c.github.io/pointerevents/#the-pointercancel-event>
    if world.document.borrow().is_connected(drag.pressed) {
        send(cx, drag.pressed, "pointercancel", mouse, &[]);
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

/// Shows what is dragged at the mouse from now on, or what the page has for that.
fn show(cx: &mut Cx, drag: &Drag, image: Option<(NodeId, [f64; 2])>) {
    let node = image.map_or(drag.source, |(node, _)| node);
    let is_there = cx.world.document.borrow().is_connected(node);
    let Some(window) = cx.world.window_for(node).filter(|_| is_there) else { return };
    let [x, y] = place_of(cx, &window);
    let view = window.view.clone();
    let mut from = [drag.from.x - x, drag.from.y - y];
    let areas = match (image, drag.text) {
        (Some((node, [left, top])), _) => {
            let boxes = view.boxes(node);
            let first = |side: fn(&Rect) -> f64| boxes.iter().map(side).fold(f64::INFINITY, f64::min);
            from = [first(|area| area.x) + left, first(|area| area.y) + top];
            boxes
        }
        (None, Some(Text::Page(_, document, _))) => {
            typing::selected_range(cx, document).map_or_else(Vec::new, |range| range::areas(cx, &range))
        }
        (None, Some(Text::Field(node, ..))) => view.selected_areas(node),
        (None, None) => view.boxes(node),
    };
    view.show_dragged(&areas, from);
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
    let url = match link {
        Some(link) => cx.world.resolve(node, &link),
        None => loads::resolve(cx, node, &loads::address(cx, node)?),
    };
    url.map(String::from)
}

/// Tells pages where the drag is now, if anything changed or `is_new` says so.
pub fn follow(cx: &mut Cx, mouse: Mouse, is_new: bool) {
    let world = cx.world.clone();
    let has_moved = world.input.pointer.get().position() != Some((mouse.x, mouse.y));
    world.input.pointer.get().update(&world, mouse);
    let Some(mut drag) = world.input.dragging.take() else { return };
    world.embedder.move_dragged(Some([mouse.x, mouse.y]));
    let under = world.embedder.target_at(mouse.x, mouse.y);
    if is_new || has_moved || under != drag.over || mouse.modifiers != drag.modifiers {
        drag.modifiers = mouse.modifiers;
        tell(cx, drag.carried(), drag.source, "drag", mouse, "none", None);
        let moves = moves(cx, &drag, mouse);
        let usual = usual_effect(&drag.allowed, moves);
        let old = drag.over;
        if old != under {
            drag.over = under;
            if let Some(new) = under {
                tell(cx, drag.carried(), new, "dragenter", mouse, usual, old);
            }
            if let Some(old) = old {
                tell(cx, drag.carried(), old, "dragleave", mouse, "none", under);
            }
        }
        // Pages have to cancel this to take something. Text goes into fields
        // without that.
        let told = under
            .and_then(|node| Some((node, tell(cx, drag.carried(), node, "dragover", mouse, usual, None)?)));
        let mut place = None;
        drag.effect = match told {
            Some((node, told)) if told.goes_on => {
                let effect = own_effect(cx, &drag, node, mouse, moves);
                if effect != "none" {
                    place = dropping::place_at(cx, node, mouse).map(Place::point);
                }
                effect.to_owned()
            }
            Some((_, told)) if allows(&drag.allowed, &told.effect) => told.effect,
            _ => "none".to_owned(),
        };
        // The page shows itself where something goes that it takes.
        world.embedder.show_drop_caret(place);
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
    world.embedder.move_dragged(None);
    world.embedder.show_drop_caret(None);
    world.input.buttons.set(world.input.buttons.get() & !button_bit(0));
    let effect = if drops { drag.effect.as_str() } else { "none" };
    if let Some(over) = drag.over {
        let kind = if effect == "none" { "dragleave" } else { "drop" };
        let told = tell(cx, drag.carried(), over, kind, mouse, effect, None);
        let is_left_to_us = kind == "drop" && told.is_some_and(|told| told.goes_on);
        // Listeners may have locked or removed what is there.
        if let Some(place) = is_left_to_us.then(|| dropping::place_at(cx, over, mouse)).flatten() {
            let moved = drag.text.filter(|_| effect == "move");
            if !is_inside(cx, drag.text, place, moved.is_some()) {
                let place = moved.map_or(place, |text| dropping::take_out(cx, text, place));
                dropping::insert(cx, place, &drag.items);
            }
        }
    }
    // The text may be gone from there.
    let is_there = world.document.borrow().is_connected(drag.source);
    let source = if is_there { drag.source } else { drag.pressed };
    tell(cx, drag.carried(), source, "dragend", mouse, effect, None);
    let under = world.embedder.target_at(mouse.x, mouse.y);
    hover(cx, mouse, under);
}

/// The control under the mouse that takes files, if the user can use it.
fn file_control(cx: &Cx, under: NodeId) -> Option<NodeId> {
    let node = {
        let tree = cx.world.document.borrow();
        let is_it = |node: &NodeId| files::is_control(&tree, *node) && !tree.is_disabled(*node);
        tree.flat_ancestors(under).find(is_it)
    };
    node.filter(|node| reachable(cx, *node))
}

/// Tells pages that the user has files from elsewhere over them. Of these, they
/// may only know how many there are, and of which types.
pub fn follow_files(cx: &mut Cx, mouse: Mouse, files: &[Blob]) -> (Landing, String) {
    let world = cx.world.clone();
    let carried = files_of(files);
    let under = world.embedder.target_at(mouse.x, mouse.y);
    let old = world.input.files_over.replace(under.map(|node| (node, mouse))).map(|(node, _)| node);
    if old != under {
        if let Some(new) = under {
            tell(cx, carried, new, "dragenter", mouse, "copy", old);
        }
        if let Some(old) = old {
            tell(cx, carried, old, "dragleave", mouse, "none", under);
        }
    }
    let nobody = (Landing::Unwanted, "none".to_owned());
    let Some(node) = under else { return nobody };
    match tell(cx, carried, node, "dragover", mouse, "copy", None) {
        Some(told) if !told.goes_on && allows(carried.allowed, &told.effect) => (Landing::Taken, told.effect),
        Some(told) if !told.goes_on => (Landing::Refused, told.effect),
        Some(_) if file_control(cx, node).is_some() => (Landing::Taken, "copy".to_owned()),
        _ => nobody,
    }
}

fn files_of(files: &[Blob]) -> Carried<'_> {
    Carried { items: &[], files, allowed: "all" }
}

/// The user has the files somewhere else now.
pub fn files_left(cx: &mut Cx) {
    if let Some((over, mouse)) = cx.world.input.files_over.take() {
        tell(cx, files_of(&[]), over, "dragleave", mouse, "none", None);
    }
}

/// Drops files from elsewhere.
pub fn drop_files(cx: &mut Cx, mouse: Mouse, mut files: Vec<Blob>) -> Landing {
    // They are for the document that wanted them. A frame can show another one by now.
    let wanted = cx.world.input.files_over.get().map(|(node, _)| cx.world.info_document(node));
    let under = cx.world.embedder.target_at(mouse.x, mouse.y).map(|node| cx.world.info_document(node));
    if wanted.is_some() && wanted != under {
        files_left(cx);
        return Landing::Refused;
    }
    let (landing, effect) = follow_files(cx, mouse, &files);
    if landing != Landing::Taken {
        files_left(cx);
        return landing;
    }
    let Some((over, _)) = cx.world.input.files_over.take() else { return Landing::Unwanted };
    if tell(cx, files_of(&files), over, "drop", mouse, &effect, None).is_some_and(|told| !told.goes_on) {
        return Landing::Taken;
    }
    // Listeners may have locked or removed it.
    let is_there = cx.world.document.borrow().is_connected(over);
    let Some(node) = is_there.then(|| file_control(cx, over)).flatten() else { return Landing::Unwanted };
    // They have no way to show what is in a directory.
    files.retain(|file| file.bytes.directory().is_none());
    if files.is_empty() {
        return Landing::Refused;
    }
    if !files::is_multiple(&cx.world.document.borrow(), node) {
        files.truncate(1);
    }
    files::put(cx, node, files);
    Landing::Taken
}
