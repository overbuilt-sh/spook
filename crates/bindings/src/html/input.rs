//! What the user does with the mouse and the keyboard:
//! <https://w3c.github.io/uievents/> and <https://w3c.github.io/pointerevents/>
//!
//! The engine calls these. Each returns whether the engine should do what it
//! does by default, such as scrolling.

pub(super) mod date;
mod dragging;
mod dropping;
mod slider;
mod steps;
pub(crate) mod undo;

use super::capture::{self, Capture};
use super::files::ChosenFile;
use super::overlays::{self, close_watcher};
use super::{access_keys, activation, choices, focus, forms, pickers, user_activation};
use crate::dom::events;
use crate::dom::range::{self, Point};
use crate::dom::text::length;
use crate::editing::typing;
use crate::embedder::{Alignment, Behavior, ClipItem, TextStep, TextUnit};
use crate::fetch::blob::{self, Blob};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, Element, Interaction, NodeId, SelectionDirection};
use spook_js::{Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use steps::word_around;

pub(super) use dragging::Carried;
pub use dragging::Landing;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mouse {
    /// From the corner of the viewport, in CSS pixels.
    pub x: f64,
    pub y: f64,
    /// 0 is the main button, 1 the middle one and 2 the other.
    pub button: u8,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy)]
struct Click {
    time: Instant,
    target: NodeId,
    marker: Option<(NodeId, Option<usize>)>,
    mouse: Mouse,
    count: u32,
}

impl Click {
    fn continues(self, target: NodeId, mouse: Mouse) -> bool {
        self.target == target
            && self.mouse.button == mouse.button
            && self.time.elapsed() < DOUBLE_CLICK
            && self.is_near(mouse)
    }

    fn is_near(self, mouse: Mouse) -> bool {
        (self.mouse.x - mouse.x).abs() < 4.0 && (self.mouse.y - mouse.y).abs() < 4.0
    }
}

/// <https://w3c.github.io/uievents-key/>
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Key {
    /// What the key means: a character, or a name such as "Enter".
    pub key: String,
    /// Which key it is, such as "KeyA".
    pub code: String,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

/// What the events of the pointer, or those of the mouse, have told about where
/// it is. Listeners for the first can change what is there for the others.
#[derive(Clone, Copy, Default)]
struct Told {
    over: Option<NodeId>,
    /// What is around an element that was removed under the mouse. The mouse
    /// has entered this already, but no event told it to be over it.
    entered: Option<NodeId>,
    /// Whether it really is over that, and not only because what was removed had
    /// captured it.
    is_over_entered: bool,
    /// What was removed then, which may be put back.
    removed: Option<NodeId>,
}

/// Where [`Input::told`] has either of them, and the events that tell it.
const POINTER: usize = 0;
const COMPATIBILITY: usize = 1;
const BOUNDARY_EVENTS: [[&str; 4]; 2] = [
    ["pointerout", "pointerleave", "pointerover", "pointerenter"],
    ["mouseout", "mouseleave", "mouseover", "mouseenter"],
];

/// What is going on between events, and algorithms that must not nest.
#[derive(Default)]
pub struct Input {
    pub(super) pointer: Cell<super::pointer_lock::Pointer>,
    buttons: Cell<u16>,
    told: [Cell<Told>; 2],
    pub capture: Capture,
    /// Whether the page wants no mouse events until the mouse is released, as
    /// it handles those of the pointer.
    is_handled: Cell<bool>,
    /// Each button keeps its own count until release, even during a chord.
    pressed: RefCell<Vec<Click>>,
    last_click: Cell<Option<Click>>,
    /// Whether the page left the menu to the engine when it heard of it, which
    /// opens once the button is released.
    allows_menu: Cell<Option<bool>>,
    /// Whether the user last chose what has the focus with the mouse. Scripts
    /// that move it on then show it no more than the mouse does, even if nothing
    /// has the focus in between.
    pub focused_by_mouse: Cell<bool>,
    /// Where the tab key goes on from, including a click inside a focused panel:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point>
    pub(super) start: focus::Start,
    pub(super) maps: focus::KnownMaps,
    /// Marker focus is exposed through the scroller in document.activeElement.
    pub(super) marker: Cell<Option<(NodeId, focus::markers::Target)>>,
    /// The value of the focused control when it got the focus.
    before: RefCell<Option<(NodeId, String)>>,
    /// Distinguish a refocused field from the same uninterrupted edit.
    pub(super) focus_revision: Cell<u64>,
    /// The end of a selection in a control that stays where it is.
    anchor: Cell<Option<u32>>,
    /// A focus listener may select the field before the click places its caret.
    pub(super) pending_caret: Cell<Option<NodeId>>,
    pub(super) choices: choices::State,
    /// What was last suggested for the control that the user types in, and the
    /// version of the document that had it.
    pub(crate) suggested: RefCell<Option<(NodeId, u64, Vec<pickers::Offer>)>>,
    /// The control that got a value from the host which may still change.
    pub(super) gave: Cell<Option<NodeId>>,
    history: RefCell<undo::History>,
    /// What an input method selects in its text, for the change it makes next,
    /// and whether that is its last.
    composed: RefCell<Option<(u32, u32)>>,
    is_final: Cell<bool>,
    /// What the mouse selects in a page while its button is pressed.
    selecting: Cell<Option<Selecting>>,
    dragging: RefCell<Option<dragging::Drag>>,
    /// What the user has files from elsewhere over, and where the mouse was then.
    files_over: Cell<Option<(NodeId, Mouse)>>,
    field_drag: Cell<Option<FieldDrag>>,
    slider: Cell<Option<slider::Drag>>,
    /// The document that the user selected something in.
    selected_in: Cell<Option<NodeId>>,
    /// Whether the focused text field was edited during this focus visit.
    edited: Cell<bool>,
    pub clicking: RefCell<Vec<NodeId>>,
    /// Whether the last key was the one that pastes text without its look.
    pastes_plainly: Cell<bool>,
    /// Whether a link that is clicked now opens in another tab, and whether that
    /// is in front.
    pub beside: Cell<Option<bool>>,
    /// Whether what a click does now is because of the user.
    pub is_by_user: Cell<bool>,
    pub submitting: RefCell<Vec<NodeId>>,
    pub resetting: RefCell<Vec<NodeId>>,
    pub collecting: RefCell<Vec<NodeId>>,
    /// What an input method changes outside of controls.
    pub composing: RefCell<Option<typing::Composing>>,
}

impl Input {
    /// Only an accepted press in the field itself can start a drag.
    pub fn dragged_field(&self) -> Option<NodeId> {
        self.field_drag.get().map(|drag| drag.node)
    }

    pub(super) fn set_anchor(&self, (start, end): (u32, u32), direction: SelectionDirection) {
        self.anchor.set(Some(if direction == SelectionDirection::Backward { end } else { start }));
    }

    pub(super) fn forget_edits(&self, node: NodeId) {
        self.history.borrow_mut().forget(node);
    }

    pub(super) fn cancel_slider(&self, node: NodeId) {
        if self.slider.get().is_some_and(|drag| drag.node == node) {
            self.slider.set(None);
        }
    }

    pub(super) fn field_type_changed(&self, node: NodeId, keeps_selection: bool) {
        self.cancel_slider(node);
        let Some(mut drag) = self.field_drag.get().filter(|drag| drag.node == node) else { return };
        // A replacement editor may retain the selection, but word boundaries
        // from the old display no longer apply (especially after masking).
        self.field_drag.set(if keeps_selection {
            drag.anchor = FieldAnchor::Caret(self.anchor.get().unwrap_or(0));
            Some(drag)
        } else {
            None
        });
    }

    pub(super) fn reset_edits(&self, document: &Document, node: NodeId) {
        self.forget_edits(node);
        if self.dragged_field() == Some(node) {
            self.field_drag.set(None);
        }
        self.cancel_slider(node);
        if let Some((field, before)) = self.before.borrow_mut().as_mut()
            && *field == node
        {
            self.edited.set(false);
            *before = forms::value(document, node);
            if let Some(extra) = document.element(node).and_then(|e| e.extra.as_ref()) {
                self.set_anchor(extra.selection, extra.selection_direction);
            } else {
                self.anchor.set(None);
            }
            self.composed.take();
            self.is_final.set(false);
        }
    }

    pub fn is_pressed(&self) -> bool {
        self.buttons.get() != 0
    }
}

/// The mouse selects text.
#[derive(Clone, Copy)]
struct Selecting {
    document: NodeId,
    /// What was pressed, which stays selected.
    anchor: (Point, Point),
    /// Whole ones of these are selected.
    unit: Option<TextUnit>,
    from: (f64, f64),
    /// Whether the page had a say in it already.
    is_started: bool,
}

#[derive(Clone, Copy)]
struct FieldDrag {
    node: NodeId,
    anchor: FieldAnchor,
    changed: bool,
}

#[derive(Clone, Copy)]
enum FieldAnchor {
    Caret(u32),
    /// The original word stays selected even when the drag reverses.
    Word(u32, u32),
    /// A press in selected text or a triple click keeps the range intact.
    Selected,
    Date,
}

/// How far the mouse moves before that is not just a click anymore.
const DRAG: f64 = 3.0;

const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(500);

fn modifier_fields(modifiers: Modifiers) -> [(&'static str, Value); 4] {
    [
        ("shiftKey", modifiers.shift.into()),
        ("ctrlKey", modifiers.control.into()),
        ("altKey", modifiers.alt.into()),
        ("metaKey", modifiers.meta.into()),
    ]
}

/// What the mouse is for: what has captured it, or what it is over. While it is
/// pressed, a window inside of the page or the page itself also hears of it when
/// it moves out of them.
fn target_of(cx: &mut Cx, mouse: Mouse) -> Option<NodeId> {
    let captured = capture::settle(cx, mouse);
    captured.or_else(|| free_target(cx, mouse))
}

fn free_target(cx: &Cx, mouse: Mouse) -> Option<NodeId> {
    let under = cx.world.embedder.target_at(mouse.x, mouse.y);
    let input = &cx.world.input;
    let Some(document) = input.capture.document.get().filter(|_| input.is_pressed()) else { return under };
    let Some(window) = cx.world.window_for(document) else { return under };
    let is_out = match under {
        Some(under) => window.navigable.container.is_some() && cx.world.info_document(under) != document,
        None => true,
    };
    let tree = cx.world.document.borrow();
    let root = tree.children(document).find(|n| tree.element(*n).is_some());
    root.filter(|root| is_out && tree.is_connected(*root)).or(under)
}

/// Sends a mouse or pointer event to a node. Returns whether nothing canceled it.
pub fn send(cx: &mut Cx, target: NodeId, kind: &str, mouse: Mouse, extra: &[(&'static str, Value)]) -> bool {
    send_mouse(cx, target, kind, mouse, extra, false)
}

fn send_mouse(
    cx: &mut Cx,
    target: NodeId,
    kind: &str,
    mouse: Mouse,
    extra: &[(&'static str, Value)],
    marker: bool,
) -> bool {
    let Some(window) = cx.world.window_for(target) else { return true };
    let [x, y] = place_of(cx, &window);
    let before = cx.world.input.pointer.get().position().filter(|_| kind.ends_with("move"));
    let moved = before.map_or([0.0; 2], |before| [mouse.x - before.0, mouse.y - before.1]);
    let mouse = Mouse { x: mouse.x - x, y: mouse.y - y, ..mouse };
    cx.in_realm(window.realm, |cx| send_here(cx, target, kind, mouse, moved, extra, marker))
}

/// Where a window is in that of the page.
pub fn place_of(cx: &Cx, window: &Window) -> [f64; 2] {
    let (mut place, mut next) = ([0.0; 2], window.navigable.container);
    while let Some(node) = next {
        let view = cx.view_of(node);
        let corner = view.boxes(node).first().copied().unwrap_or_default();
        let [top, _, _, left] = view.borders(node);
        place = [place[0] + corner.x + left, place[1] + corner.y + top];
        next = cx.world.window_for(node).and_then(|w| w.navigable.container);
    }
    place
}

fn send_here(
    cx: &mut Cx,
    target: NodeId,
    kind: &str,
    mouse: Mouse,
    moved: [f64; 2],
    extra: &[(&'static str, Value)],
    marker: bool,
) -> bool {
    let world = cx.world.clone();
    let has_raw = kind == "pointermove" && world.hears_raw_moves.get() && cx.window().is_secure;
    let target = if has_raw {
        send_here(cx, target, "pointerrawupdate", mouse, moved, extra, false);
        let Some(target) = still(cx, target) else { return true };
        target
    } else {
        target
    };
    let is_enter = kind.ends_with("enter") || kind.ends_with("leave");
    let is_capture = kind.ends_with("capture");
    let is_pointer =
        is_capture || kind.starts_with("pointer") || matches!(kind, "click" | "auxclick" | "contextmenu");
    let Ok(object) = cx.wrap(target) else { return true };
    // Only events of the pointer itself are between pixels in other browsers.
    let is_whole = kind.starts_with("mouse") || kind.ends_with("click") || kind == "contextmenu";
    let mouse = if is_whole { Mouse { x: mouse.x.floor(), y: mouse.y.floor(), ..mouse } } else { mouse };
    let mut fields: Vec<(&'static str, Value)> = vec![
        ("view", cx.window().this.into()),
        ("clientX", mouse.x.into()),
        ("clientY", mouse.y.into()),
        ("screenX", mouse.x.into()),
        ("screenY", mouse.y.into()),
        ("movementX", moved[0].into()),
        ("movementY", moved[1].into()),
        ("buttons", u32::from(cx.world.input.buttons.get()).into()),
    ];
    fields.extend(modifier_fields(mouse.modifiers));
    if is_pointer {
        let mouse_type = cx.vm.new_string("mouse");
        fields.extend([
            ("pointerType", mouse_type),
            ("pointerId", f64::from(capture::MOUSE).into()),
            ("isPrimary", Value::TRUE),
        ]);
        if cx.world.input.buttons.get() != 0 && (is_capture || kind.starts_with("pointer")) {
            fields.push(("pressure", 0.5.into()));
        }
    }
    fields.extend(extra);
    if is_pointer {
        // No button made the others happen. What comes first counts.
        fields.push(("button", (-1.0).into()));
    }
    let interface = match kind {
        "wheel" => "WheelEvent",
        _ if is_pointer => "PointerEvent",
        _ => "MouseEvent",
    };
    let is_cancelable = match kind {
        "wheel" => events::may_stop_wheel(cx, target),
        _ => !is_enter && !is_capture && kind != "pointerrawupdate",
    };
    let event = events::create(cx, interface, kind, [!is_enter, is_cancelable, !is_enter], &fields);
    if marker {
        events::dispatch_marker_click(cx, object, event)
    } else {
        events::dispatch(cx, object, event)
    }
}

/// Whether pressing something does nothing, as it is in a disabled control. It
/// still hears of that itself.
fn is_blocked(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    std::iter::once(node).chain(document.ancestors(node)).any(|n| document.blocks_clicks(n))
}

/// Whether something hears of clicks on it.
fn hears_clicks(cx: &Cx, node: NodeId) -> bool {
    !cx.world.document.borrow().blocks_clicks(node)
}

/// An element that is removed under the mouse leaves the mouse in what was
/// around it: <https://w3c.github.io/uievents/#events-mouseevent-event-order>
pub fn removing(cx: &Cx, node: NodeId) {
    let input = &cx.world.input;
    let document = cx.world.document.borrow();
    for told in &input.told {
        let now = told.get();
        let Some(inside) = now.over.or(now.entered) else { continue };
        if document.is_shadow_including_ancestor(node, inside) {
            let was_over = now.over.is_some() || now.is_over_entered;
            let around = document.flat_parent(node).or_else(|| document.parent(node));
            told.set(Told {
                over: None,
                entered: around.filter(|around| document.element(*around).is_some()),
                is_over_entered: was_over && !input.capture.is_on(),
                removed: Some(node),
            });
        }
    }
}

/// What a mouse event is for after a pointer event for the same: what was
/// around it if a listener removed it, but nothing that has come instead.
fn still(cx: &Cx, target: NodeId) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    let known = [Some(target), cx.world.input.told[POINTER].get().entered];
    known.into_iter().flatten().find(|node| document.is_connected(*node))
}

/// What a mouse event is for after a pointer event for the same. The mouse
/// enters that first if it is not what it was over.
fn mouse_target(cx: &mut Cx, mouse: Mouse, target: NodeId) -> Option<NodeId> {
    let target = still(cx, target)?;
    // It is not over what has locked it.
    if cx.world.input.pointer.get().target().is_none() {
        cross(cx, COMPATIBILITY, mouse, Some(target));
    }
    still(cx, target)
}

/// Finds what is under the mouse now, and tells what it left and entered.
pub(super) fn hover(cx: &mut Cx, mouse: Mouse, new: Option<NodeId>) {
    cross(cx, POINTER, mouse, new);
    let new = new.and_then(|new| still(cx, new));
    cross(cx, COMPATIBILITY, mouse, new);
}

/// Tells what the mouse left and entered with one kind of events:
/// <https://w3c.github.io/uievents/#events-mouseevent-event-order>
fn cross(cx: &mut Cx, which: usize, mouse: Mouse, new: Option<NodeId>) {
    let world = cx.world.clone();
    let [.., mouse_told] = &world.input.told;
    let now = cx.world.document.borrow().interaction();
    if which == POINTER && now.hovered != new {
        cx.world.document.borrow_mut().set_interaction(Interaction { hovered: new, ..now });
    }
    let told = world.input.told[which].get();
    let old = told.over;
    if old == new && told.entered.is_none() {
        return;
    }
    world.input.told[which].set(Told { over: new, ..Told::default() });
    let others = mouse_told.get().over;
    let around = told.entered;
    let inside = old.or(around);
    // What was put back under the mouse is entered again, without a word to what
    // is around it.
    let is_back = new
        .zip(told.removed)
        .is_some_and(|(new, removed)| cx.world.document.borrow().is_shadow_including_ancestor(removed, new));
    let chain = |cx: &Cx, node: Option<NodeId>| -> Vec<NodeId> {
        let document = cx.world.document.borrow();
        let all = node.into_iter().flat_map(|n| document.flat_ancestors(n));
        all.filter(|n| document.element(*n).is_some()).collect()
    };
    let (left, entered) = (chain(cx, inside), chain(cx, new));
    // Listeners may remove any of them.
    let is_there = |cx: &Cx, node: NodeId| cx.world.document.borrow().is_connected(node);
    let related = |cx: &mut Cx, node: Option<NodeId>| {
        [("relatedTarget", node.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null))]
    };
    // It has been over what was around a removed element since then, which only
    // shows now: <https://w3c.github.io/uievents/#events-mouseevent-event-order>
    let around = around.filter(|around| new != Some(*around) && !is_back && told.is_over_entered);
    let old = old.or(around);
    let [out, leave, over, enter] = BOUNDARY_EVENTS[which];
    if let Some(around) = around.filter(|around| is_there(cx, *around)) {
        let fields = related(cx, None);
        send(cx, around, over, mouse, &fields);
    }
    let fields = related(cx, new);
    if let Some(old) = old.filter(|old| is_there(cx, *old)) {
        send(cx, old, out, mouse, &fields);
    }
    for node in left.iter().filter(|n| !entered.contains(n)) {
        if is_there(cx, *node) {
            send(cx, *node, leave, mouse, &fields);
        }
    }
    let fields = related(cx, old);
    if let Some(new) = new.filter(|new| is_there(cx, *new)) {
        send(cx, new, over, mouse, &fields);
    }
    for node in entered.iter().rev().filter(|n| !left.contains(n)) {
        if is_there(cx, *node) {
            send(cx, *node, enter, mouse, &fields);
        }
    }
    // The mouse was on its way out of what a listener removed just now, and
    // never over what is around that.
    let left = mouse_told.get();
    if which == POINTER && others.is_some() && left.over.is_none() {
        mouse_told.set(Told { is_over_entered: false, ..left });
    }
}

pub fn relative_motion(vm: &mut Vm, world: &Rc<World>, delta: (f64, f64), modifiers: Modifiers) {
    let pointer = world.input.pointer.get();
    let Some(target) = pointer.target() else { return };
    let (x, y) = pointer.position().unwrap_or_default();
    let mouse = Mouse { x, y, modifiers, ..Mouse::default() };
    let moved = [delta.0, delta.1];
    world.task(vm, |cx| {
        let Some(window) = world.window_for(target) else { return };
        let [left, top] = place_of(cx, &window);
        let mouse = Mouse { x: x - left, y: y - top, ..mouse };
        cx.in_realm(window.realm, |cx| {
            send_here(cx, target, "pointermove", mouse, moved, &[], false);
            if world.input.pointer.get().target() == Some(target) && !world.input.is_handled.get() {
                send_here(cx, target, "mousemove", mouse, moved, &[], false);
            }
        });
    });
}

/// What has locked the pointer, and where that was.
fn locked_target(cx: &Cx, mouse: Mouse) -> Option<(NodeId, Mouse)> {
    let pointer = cx.world.input.pointer.get();
    let (x, y) = pointer.position().unwrap_or_default();
    pointer.target().map(|target| (target, Mouse { x, y, ..mouse }))
}

/// Hover may need updating after a redraw even with a stationary pointer.
/// Only actual motion should extend a field selection.
pub fn mouse_moved(vm: &mut Vm, world: &Rc<World>, mouse: Mouse) -> bool {
    if world.input.pointer.get().target().is_some() {
        return false;
    }
    if dragging::is_started(world) {
        world.task(vm, |cx| dragging::follow(cx, mouse, false));
        return false;
    }
    world.task(vm, |cx| {
        let target = target_of(cx, mouse);
        hover(cx, mouse, target);
        let moved = cx.world.input.pointer.get().position() != Some((mouse.x, mouse.y));
        if let Some(target) = target
            && moved
        {
            // If a listener for the events above removed it, only the mouse
            // events go to what was around it, as in other browsers.
            let is_there = cx.world.document.borrow().is_connected(target);
            let mut goes_on = !is_there || send(cx, target, "pointermove", mouse, &[]);
            if !cx.world.input.is_handled.get()
                && let Some(target) = mouse_target(cx, mouse, target)
            {
                goes_on &= send(cx, target, "mousemove", mouse, &[]);
            }
            if goes_on && cx.world.input.slider.get().is_some() {
                slider::drag(cx, mouse);
            }
        }
        let input = &cx.world.input;
        input.pointer.get().update(&cx.world, mouse);
        // Who moves the mouse during a first press is not clicking twice, even if
        // the next press is where this one was. Later ones select words or lines
        // while it moves, and go on counting.
        let is_drag = |click: Click| click.count == 1 && !click.is_near(mouse);
        if input.is_pressed() && input.last_click.get().is_some_and(is_drag) {
            input.last_click.set(None);
        }
        if moved {
            dragging::start(cx, mouse);
        }
        moved
    })
}

/// Where the mouse has something that it drags in the page.
pub fn dragged_at(world: &World) -> Option<[f64; 2]> {
    dragging::place(world)
}

/// The mouse still drags something, wherever it is. Hosts say so every now and
/// then until [`dragged_at`] has nothing anymore.
pub fn drag_rests(vm: &mut Vm, world: &Rc<World>) {
    world.task(vm, dragging::rest);
}

/// The user has files from elsewhere over the page. Only their types count.
pub fn files_over(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, kinds: &[String]) -> Landing {
    let file = |kind: &String| Blob { kind: kind.clone(), name: Some(String::new()), ..Blob::default() };
    let files: Vec<Blob> = kinds.iter().map(file).collect();
    world.task(vm, |cx| dragging::follow_files(cx, mouse, &files)).0
}

/// Whether they are still over what the page shows, as far as it knows.
pub fn has_files_over(world: &World) -> bool {
    world.input.files_over.get().is_some()
}

/// The user has them elsewhere now.
pub fn files_left(vm: &mut Vm, world: &Rc<World>) {
    world.task(vm, dragging::files_left);
}

pub fn drop_files(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, files: Vec<ChosenFile>) -> Landing {
    world.task(vm, |cx| dragging::drop_files(cx, mouse, files.into_iter().map(Blob::from).collect()))
}

pub fn mouse_left(vm: &mut Vm, world: &Rc<World>) {
    // While it is pressed it still belongs to the page.
    if world.input.is_pressed() {
        return;
    }
    if !world.input.pointer.get().free() {
        return;
    }
    let (x, y) = world.input.pointer.take().position().unwrap_or_default();
    world.task(vm, |cx| hover(cx, Mouse { x, y, ..Mouse::default() }, None));
}

fn button_bit(button: u8) -> u16 {
    [1, 4, 2].get(usize::from(button)).copied().unwrap_or(0)
}

fn marker_at(cx: &Cx, target: NodeId, mouse: Mouse) -> Option<(NodeId, Option<usize>)> {
    let window = cx.world.window_for(target)?;
    let [x, y] = place_of(cx, &window);
    cx.view_of(target).marker_owner_at(target, mouse.x - x, mouse.y - y)
}

/// Whether the mouse is on what a `<details>` without a `<summary>` shows in
/// its place, which has no element to click.
fn is_on_default_summary(cx: &Cx, target: NodeId, mouse: Mouse) -> bool {
    let is_details = cx.world.document.borrow().element(target).is_some_and(|e| e.is_html("details"));
    let Some(window) = cx.world.window_for(target).filter(|_| is_details) else { return false };
    let [x, y] = place_of(cx, &window);
    cx.view_of(target).is_on_default_summary(target, mouse.x - x, mouse.y - y)
}

/// Whether pressing the button asks for a menu, as on macOS and Linux. On Windows
/// releasing it does.
const ASKS_ON_PRESS: bool = !cfg!(windows);

/// Tells the page that the user wants a menu. Returns whether the engine should
/// show its own.
fn ask_for_menu(cx: &mut Cx, target: NodeId, mouse: Mouse, count: u32) -> bool {
    let detail = [("button", 2.into()), ("detail", count.into()), ("which", 3.into())];
    send(cx, target, "contextmenu", mouse, &detail)
}

/// `offset` is where in the text of a control the mouse is, if it is over one.
pub fn mouse_pressed(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, offset: Option<u32>) -> bool {
    world.task(vm, |cx| {
        let input = &cx.world.clone().input;
        if mouse.button == 2 {
            input.allows_menu.set(None);
        }
        if dragging::is_started(&cx.world) {
            if mouse.button != 0 {
                return false;
            }
            // Nobody said that the button was released before.
            dragging::end(cx, mouse, false);
        }
        let locked = locked_target(cx, mouse);
        let (target, mouse) = match locked {
            Some((target, mouse)) => (Some(target), mouse),
            None => (target_of(cx, mouse), mouse),
        };
        if locked.is_none() {
            hover(cx, mouse, target);
        }
        input.pointer.get().update(&cx.world, mouse);
        let others = input.buttons.get() & !button_bit(mouse.button);
        input.buttons.set(others | button_bit(mouse.button));
        if others == 0 {
            input.is_handled.set(false);
            input.capture.document.set(target.map(|target| cx.world.info_document(target)));
        }
        let previous = input.last_click.take();
        if mouse.button == 0 {
            input.slider.set(None);
            input.field_drag.set(None);
            input.dragging.take();
        }
        input.pressed.borrow_mut().retain(|click| click.mouse.button != mouse.button);
        let Some(target) = target else { return true };
        let count = previous.filter(|c| c.continues(target, mouse)).map_or(1, |c| c.count + 1);
        let marker = if mouse.button == 0 { marker_at(cx, target, mouse) } else { None };
        let click = Click { time: Instant::now(), target, marker, mouse, count };
        input.last_click.set(Some(click));
        input.pressed.borrow_mut().push(click);
        if mouse.button == 0 {
            let now = cx.world.document.borrow().interaction();
            cx.world.document.borrow_mut().set_interaction(Interaction { active: Some(target), ..now });
        }
        // Listeners can move or hide what was pressed, which is dragged still.
        let is_plain = mouse.button == 0 && others == 0 && count == 1 && !mouse.modifiers.shift;
        let source = if is_plain { dragging::source_of(cx, target) } else { None };
        let text = if is_plain && source.is_none() { dragging::selected_at(cx, target, mouse) } else { None };
        let which = (u32::from(mouse.button) + 1).into();
        let button = [("button", u32::from(mouse.button).into()), ("which", which)];
        user_acts(cx, target);
        // Only the first button presses the pointer.
        if others != 0 {
            send(cx, target, "pointermove", mouse, &button);
        } else if !send(cx, target, "pointerdown", mouse, &button) {
            input.is_handled.set(true);
        }
        overlays::light_dismiss(cx, target, true, |cx, node| is_outside(cx, node, mouse));
        input.selecting.set(None);
        let pressed = target;
        let Some(target) = still(cx, target) else { return true };
        // Canceling `pointerdown` keeps the mouse events away.
        let entered = if input.is_handled.get() { Some(target) } else { mouse_target(cx, mouse, target) };
        let Some(target) = entered else { return true };
        // The place in the text of a field that is gone means nothing.
        let offset = offset.filter(|_| pressed == target);
        let goes_on = !input.is_handled.get()
            && hears_clicks(cx, target)
            && send(cx, target, "mousedown", mouse, &[button[0], button[1], ("detail", count.into())])
            && !is_blocked(cx, target);
        if goes_on && mouse.button == 0 && marker.is_none() {
            // Listeners may have selected something else.
            let is_held =
                |cx: &mut Cx| pressed == target && text.is_some_and(|text| dragging::is_selected(cx, text));
            let keeps = is_held(cx);
            press(cx, target, mouse, (count, keeps), offset);
            if let Some(text) = text.filter(|_| keeps && is_held(cx)) {
                dragging::arm_text(cx, text, target, mouse);
            } else if offset.is_none() && input.slider.get().is_none() {
                start_selecting(cx, target, mouse, count);
            }
            if let Some(source) = source {
                input.selecting.set(None);
                dragging::arm(cx, source, mouse);
            }
        } else if goes_on && others == 0 && mouse.button != 0 {
            press_aside(cx, target, mouse, offset);
        }
        // Canceling the events before does not keep this one away.
        if ASKS_ON_PRESS
            && mouse.button == 2
            && let Some(target) = still(cx, target).filter(|target| hears_clicks(cx, *target))
        {
            let allowed = overlays::ask_for_menu(cx, |cx| ask_for_menu(cx, target, mouse, count));
            input.allows_menu.set(Some(allowed));
        }
        goes_on
    })
}

fn user_acts(cx: &Cx, target: NodeId) {
    if let Some(window) = cx.world.window_for(target) {
        user_activation::notify(cx, &window);
    }
}

/// Whether the mouse is not over an element's box.
fn is_outside(cx: &Cx, node: NodeId, mouse: Mouse) -> bool {
    let [x, y] = cx.world.window_for(node).map_or([0.0; 2], |window| place_of(cx, &window));
    let (x, y) = (mouse.x - x, mouse.y - y);
    !cx.view_of(node)
        .boxes(node)
        .iter()
        .any(|r| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height)
}

/// Moves the focus, and the caret in a text control unless what is selected there
/// can be dragged. That comes with how often the mouse was pressed.
fn press(
    cx: &mut Cx,
    target: NodeId,
    mouse: Mouse,
    (count, keeps_selection): (u32, bool),
    offset: Option<u32>,
) {
    if choices::press_styled(cx, target, |cx, select| is_outside(cx, select, mouse)) {
        return;
    }
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.flat_ancestors(target).collect()
    };
    let destination = around.into_iter().find_map(|n| focus::delegate(cx, n).map(|field| (n, field)));
    let new = destination.map(|(_, field)| field);
    // A label gives the focus to its control only once it is clicked.
    let is_text = new.is_some_and(|n| is_text(cx, n));
    cx.world.input.focused_by_mouse.set(new.is_some());
    let pending = new.filter(|_| is_text && count == 1);
    let previous = cx.world.input.pending_caret.replace(pending);
    // Editors need a focus indicator even when the pointer places the caret.
    // Keep field-specific selection handling separate from contenteditable.
    let visible = is_text || new.is_some_and(|n| cx.world.document.borrow().is_editing_host(n));
    focus::set(cx, new, visible);
    let selected = cx.world.input.pending_caret.replace(previous) != pending;
    // When a listener redirected focus or a component delegated it, the
    // press was not in the new field's text or on its dropdown.
    if cx.world.document.borrow().interaction().focused != new
        || destination.is_some_and(|(owner, field)| owner != field)
    {
        return;
    }
    if cx.world.document.borrow().is_connected(target) {
        cx.world.input.start.set(Some(target));
    }
    if let Some(select) = new.filter(|n| super::html_name(cx, *n) == "select") {
        let Modifiers { control, meta, .. } = mouse.modifiers;
        return choices::press(cx, select, target, control || meta);
    }
    if !is_text && new == Some(target) {
        return slider::press(cx, target, mouse);
    }
    let (Some(node), true) = (new, is_text) else { return };
    if node == target
        && cx.world.document.borrow().element(node).is_some_and(Element::is_number_input)
        && let Some(window) = cx.world.window_for(node)
    {
        let [x, y] = place_of(cx, &window);
        if let Some(up) = window.view.number_step_at(node, mouse.x - x, mouse.y - y) {
            step_number(cx, node, up);
            return;
        }
    }
    if node == target
        && let Some(window) = cx.world.window_for(node)
    {
        let [x, y] = place_of(cx, &window);
        if window.view.is_picker_sign_at(node, mouse.x - x, mouse.y - y) {
            pickers::open(cx, node);
            return;
        }
    }
    if date::pick(cx, node, offset.unwrap_or(0)) {
        let drag = FieldDrag { node, anchor: FieldAnchor::Date, changed: false };
        cx.world.input.field_drag.set(Some(drag));
        return;
    }
    if keeps_selection {
        return;
    }
    if node == target && count == 1 && !mouse.modifiers.shift {
        cx.world.input.suggested.take();
        pickers::suggest(cx, node);
    }
    let text = forms::editing_value(&cx.world.document.borrow(), node);
    let limit = length(&text);
    let at = offset.unwrap_or(limit).min(limit);
    // A script may have selected exactly the range that survived a blur.
    // Preserve the request even if the endpoints did not change. A collapsed
    // range still lets the click place the caret normally.
    if selected {
        let (start, end) = forms::selection(cx, node);
        if start != end {
            let anchor = if (start..=end).contains(&at) {
                FieldAnchor::Selected
            } else {
                FieldAnchor::Caret(cx.world.input.anchor.get().unwrap_or(start))
            };
            cx.world.input.field_drag.set(Some(FieldDrag { node, anchor, changed: true }));
            return;
        }
    }
    // Masked text has no visible word boundaries.
    let masked = || cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "password");
    let (anchor, start, end) = match count {
        1 => {
            let start = if mouse.modifiers.shift { cx.world.input.anchor.get().unwrap_or(at) } else { at };
            (FieldAnchor::Caret(start), start, at)
        }
        2 if !masked() => {
            let (first, last) = word_around(&text, at);
            (FieldAnchor::Word(first, last), first, last)
        }
        _ => (FieldAnchor::Selected, 0, limit),
    };
    let changed = forms::move_selection(cx, node, start, end);
    cx.world.input.field_drag.set(Some(FieldDrag { node, anchor, changed }));
}

/// Another button than the first moves the focus and the caret to text that can
/// be edited, which is what a menu or pasting is for then. It selects nothing by
/// moving, and what is selected stays if it is pressed in that.
fn press_aside(cx: &mut Cx, target: NodeId, mouse: Mouse, offset: Option<u32>) {
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        // Links in an editor are part of its text.
        let is_text = |n: &NodeId| {
            document.element(*n).is_some_and(|e| e.name == "a")
                && document.is_content_editable(*n)
                && !document.is_editing_host(*n)
        };
        document.flat_ancestors(target).filter(|n| !is_text(n)).collect()
    };
    let destination = around.into_iter().find_map(|n| focus::delegate(cx, n).map(|field| (n, field)));
    let Some((owner, node)) = destination else { return };
    let is_text = is_text(cx, node);
    if !is_text && !cx.world.document.borrow().is_editing_host(node) {
        return;
    }
    cx.world.input.focused_by_mouse.set(true);
    let pending = is_text.then_some(node);
    let previous = cx.world.input.pending_caret.replace(pending);
    focus::set(cx, Some(node), true);
    let selected = cx.world.input.pending_caret.replace(previous) != pending;
    // Listeners may have moved the focus or selected something themselves.
    if cx.world.document.borrow().interaction().focused != Some(node) || owner != node || selected {
        return;
    }
    if !is_text {
        return move_caret_aside(cx, target, mouse);
    }
    if date::current(cx, node).is_some() {
        return;
    }
    let limit = length(&forms::editing_value(&cx.world.document.borrow(), node));
    let at = offset.unwrap_or(limit).min(limit);
    let (start, end) = forms::selection(cx, node);
    let is_extended = mouse.modifiers.shift;
    if !is_extended && start != end && (start..=end).contains(&at) {
        return;
    }
    let start = if is_extended { cx.world.input.anchor.get().unwrap_or(at) } else { at };
    if forms::move_selection(cx, node, start, at) && start != at {
        events::fire_at(cx, node, "select", true, false);
    }
}

/// The same in an element whose contents can be edited.
fn move_caret_aside(cx: &mut Cx, target: NodeId, mouse: Mouse) {
    let Some(window) = cx.world.window_for(target) else { return };
    if !cx.world.document.borrow().is_connected(target) || !window.view.can_select(target) {
        return;
    }
    let document = window.document.get();
    let Some(place) = text_at(cx, document, mouse) else { return };
    let to = place.nearest;
    let known = range::ends_of(cx, document);
    let is_selected = known.is_some_and(|(anchor, focus)| {
        let tree = cx.world.document.borrow();
        let is_in_order = |a, b| range::compare_composed(&tree, a, b).is_le();
        let is_between = is_in_order(anchor, to) && is_in_order(to, focus);
        anchor != focus && (is_between || is_in_order(focus, to) && is_in_order(to, anchor))
    });
    let is_link = {
        let tree = cx.world.document.borrow();
        let is_link = |e: &Element| e.name == "a" && e.attr("href").is_some();
        tree.flat_ancestors(target).filter_map(|node| tree.element(node)).any(is_link)
    };
    // In a link this is for the link, and not for all up to there.
    let is_extended = mouse.modifiers.shift && !is_link;
    if is_selected && !is_extended {
        return;
    }
    let anchor = known.filter(|_| is_extended).map_or(to, |(anchor, _)| anchor);
    select_text(cx, document, anchor, to);
}

/// Where the mouse is in the text of a document.
fn text_at(cx: &Cx, document: NodeId, mouse: Mouse) -> Option<crate::embedder::TextPlace> {
    let window = cx.world.window_for(document)?;
    let [x, y] = place_of(cx, &window);
    window.view.text_at(mouse.x - x, mouse.y - y)
}

/// Selects in a document for the user.
fn select_text(cx: &mut Cx, document: NodeId, anchor: Point, focus: Point) {
    if let Some(before) = cx.world.input.selected_in.replace(Some(document))
        && before != document
    {
        range::with_selection(cx, before, |cx| _ = range::clear(cx));
    }
    let [anchor, focus] = in_one_tree(&cx.world.document.borrow(), anchor, focus);
    if range::ends_of(cx, document) != Some((anchor, focus)) {
        range::with_selection(cx, document, |cx| _ = range::select(cx, anchor, focus));
    }
}

/// The same places, or next to the hosts of the shadow trees that only one of
/// them is in.
fn in_one_tree(document: &Document, a: Point, b: Point) -> [Point; 2] {
    let trees = |(node, _): Point| {
        let root = document.root_of(node);
        std::iter::successors(Some(root), |root| Some(document.root_of(document.host(*root)?)))
            .collect::<Vec<_>>()
    };
    let (own, other) = (trees(a), trees(b));
    let Some(common) = own.iter().find(|root| other.contains(root)) else { return [a, b] };
    let lift = |point: Point, after: bool| {
        let mut point = point;
        while document.root_of(point.0) != *common {
            let host = document.host(document.root_of(point.0));
            let Some((host, parent)) = host.and_then(|host| Some((host, document.parent(host)?))) else {
                break;
            };
            point = (parent, document.index_of(host) + u32::from(after));
        }
        point
    };
    let is_backwards = range::compare(document, lift(b, false), lift(a, false)).is_lt();
    [lift(a, is_backwards), lift(b, !is_backwards)]
}

/// Whether the page lets the user select everything around a node. It is only
/// asked if nothing is selected yet.
fn may_select_all(cx: &mut Cx, document: NodeId, node: NodeId) -> bool {
    range::ends_of(cx, document).is_some_and(|(anchor, focus)| anchor != focus) || may_select(cx, node)
}

/// Whether the page lets the user select, starting at a node.
fn may_select(cx: &mut Cx, node: NodeId) -> bool {
    events::fire_at(cx, node, "selectstart", true, true)
}

/// The mouse was pressed over something that is not a text control.
fn start_selecting(cx: &mut Cx, target: NodeId, mouse: Mouse, count: u32) {
    // Scripts that heard of this may have removed it.
    let Some(window) = cx.world.window_for(target) else { return };
    if !cx.world.document.borrow().is_connected(target) || !window.view.can_select(target) {
        return;
    }
    let document = window.document.get();
    let (is_link, is_dragged) = {
        let tree = cx.world.document.borrow();
        let any = |is_it: &dyn Fn(&Element) -> bool| {
            tree.flat_ancestors(target).filter_map(|node| tree.element(node)).any(is_it)
        };
        let is_control = |e: &Element| {
            ["button", "select", "input", "textarea", "iframe", "video", "audio"].iter().any(|n| e.is_html(n))
        };
        if any(&is_control) {
            return;
        }
        let is_link = |e: &Element| (e.name == "a" || e.is_html("area")) && e.attr("href").is_some();
        let is_dragged = |e: &Element| {
            e.is_html("img")
                || e.is_html("canvas")
                || e.attr("draggable").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        };
        (any(&is_link), any(&is_dragged))
    };
    // These could be dragged somewhere, but double clicks select in them too.
    if (is_link || is_dragged) && count == 1 && !mouse.modifiers.shift {
        range::with_selection(cx, document, |cx| {
            // Activating a link clears a page range but leaves selected
            // field text available to the click handler, as a button does.
            if !is_link || !range::has_selected_control(cx) {
                _ = range::clear(cx);
            }
        });
        return;
    }
    let Some(place) = text_at(cx, document, mouse) else {
        range::with_selection(cx, document, |cx| _ = range::clear(cx));
        return;
    };
    let mut selecting = Selecting {
        document,
        anchor: (place.nearest, place.nearest),
        unit: None,
        from: (mouse.x, mouse.y),
        is_started: false,
    };
    // Only what was pressed can be a word of its text.
    let is_in_text = cx.world.document.borrow().flat_ancestors(place.under.0).any(|node| node == target);
    if count == 1 || !is_in_text {
        let known = range::ends_of(cx, document).filter(|_| mouse.modifiers.shift);
        if let Some((anchor, _)) = known {
            selecting.anchor = (anchor, anchor);
            selecting.is_started = true;
        }
        select_text(cx, document, selecting.anchor.0, place.nearest);
    } else {
        let unit = if count == 2 { TextUnit::Word } else { TextUnit::Paragraph };
        if !may_select(cx, place.under.0) {
            return;
        }
        let view = window.view.clone();
        let (start, end) = view.text_unit(place.under, unit).unwrap_or(selecting.anchor);
        (selecting.anchor, selecting.unit, selecting.is_started) = ((start, end), Some(unit), true);
        select_text(cx, document, start, end);
    }
    cx.world.input.selecting.set(Some(selecting));
}

/// The mouse moved, or what is below it, while its button is pressed. Returns
/// a place in what is selected if it selects text.
pub fn selection_dragged(vm: &mut Vm, world: &Rc<World>, mouse: Mouse) -> Option<NodeId> {
    let mut selecting = world.input.selecting.get()?;
    world.task(vm, |cx| {
        let Selecting { document, anchor: (start, end), unit, from, .. } = selecting;
        if !selecting.is_started {
            if (mouse.x - from.0).abs().max((mouse.y - from.1).abs()) < DRAG {
                return None;
            }
            selecting.is_started = true;
            let goes_on = may_select(cx, start.0);
            cx.world.input.selecting.set(goes_on.then_some(selecting));
            if !goes_on {
                return None;
            }
        }
        let window = cx.world.window_for(document)?;
        let place = text_at(cx, document, mouse)?;
        let (first, last) = match unit {
            Some(unit) => window.view.text_unit(place.under, unit)?,
            None => (place.nearest, place.nearest),
        };
        let is_before = {
            let tree = cx.world.document.borrow();
            // Changes of the page may have removed where it started.
            if !tree.is_connected(start.0) || !tree.is_connected(end.0) {
                cx.world.input.selecting.set(None);
                return None;
            }
            let [first, start] = in_one_tree(&tree, first, start);
            range::compare(&tree, first, start).is_lt()
        };
        let (anchor, focus) = if is_before { (end, first) } else { (start, last) };
        select_text(cx, document, anchor, focus);
        Some(start.0)
    })
}

/// The window that keys are for: that with the focus, or else where something
/// was selected last.
pub fn window_in_use(cx: &Cx) -> Rc<Window> {
    let focused = cx.world.document.borrow().interaction().focused;
    focus::window_with(&cx.world, focused.or(cx.world.input.selected_in.get()))
}

/// What keys do with the selection of a page. Returns whether they did anything.
fn select_with_key(cx: &mut Cx, key: &Key) -> bool {
    let is_mac = cfg!(target_os = "macos");
    let Modifiers { shift, control, alt, meta } = key.modifiers;
    let window = window_in_use(cx);
    let document = window.document.get();
    let is_command = if is_mac { meta && !control } else { control && !meta };
    if is_command && !shift && !alt && key.key.eq_ignore_ascii_case("a") {
        let root = {
            let tree = cx.world.document.borrow();
            let top = tree.children(document).find(|node| tree.element(*node).is_some());
            let body = top.and_then(|top| {
                tree.children(top).find(|node| tree.element(*node).is_some_and(|e| e.is_html("body")))
            });
            body.or(top).map(|node| (node, tree.children(node).count() as u32))
        };
        let Some((root, count)) = root else { return false };
        if may_select_all(cx, document, root) {
            select_text(cx, document, (root, 0), (root, count));
        }
        return true;
    }
    if !shift {
        return false;
    }
    let Some((step, forward)) = step_of(key) else { return false };
    let Some((anchor, focus)) = range::ends_of(cx, document) else { return false };
    let (anchor, focus) = visible_selection(cx, (anchor, focus));
    // Known gap: left is the way back also where text runs the other way.
    let to = crate::editing::next_caret(cx, focus, step, forward).filter(|to| *to != focus);
    if let Some(to) = to {
        if anchor == focus && !may_select(cx, anchor.0) {
            return true;
        }
        select_text(cx, document, anchor, to);
        window.view.reveal_text(to);
    }
    true
}

fn is_text(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(Element::is_text_control)
}

/// The mouse moved with its button pressed, over this place in the text of the
/// focused control.
pub fn text_dragged(vm: &mut Vm, world: &Rc<World>, offset: u32) {
    world.task(vm, |cx| {
        let Some(mut drag) = world.input.field_drag.get() else { return };
        let node = drag.node;
        if world.document.borrow().interaction().focused != Some(node) || !is_text(cx, node) {
            world.input.field_drag.set(None);
            return;
        }
        let (anchor, focus) = match drag.anchor {
            FieldAnchor::Date => {
                date::pick(cx, node, offset);
                return;
            }
            FieldAnchor::Caret(start) => (start, offset),
            FieldAnchor::Selected => return,
            FieldAnchor::Word(start, end) if (start..=end).contains(&offset) => (start, end),
            FieldAnchor::Word(start, end) => {
                let text = forms::editing_value(&world.document.borrow(), node);
                let (first, last) = word_around(&text, offset);
                if offset < start { (end, first) } else { (start, last) }
            }
        };
        drag.changed |= forms::move_selection(cx, node, anchor, focus);
        world.input.field_drag.set(Some(drag));
    });
}

/// Returns whether the engine should show a menu.
pub fn mouse_released(vm: &mut Vm, world: &Rc<World>, mouse: Mouse) -> bool {
    world.task(vm, |cx| {
        let input = &cx.world.clone().input;
        if dragging::is_started(&cx.world) {
            if mouse.button == 0 {
                dragging::end(cx, mouse, true);
            } else {
                input.buttons.set(input.buttons.get() & !button_bit(mouse.button));
            }
            return false;
        }
        let captured = capture::settle(cx, mouse);
        let under = cx.world.embedder.target_at(mouse.x, mouse.y);
        let locked = locked_target(cx, mouse);
        // Whatever wants the mouse since then does not get it anymore.
        let (target, mouse) = match locked {
            Some((target, mouse)) => (Some(target), mouse),
            None => (captured.or_else(|| free_target(cx, mouse)), mouse),
        };
        input.buttons.set(input.buttons.get() & !button_bit(mouse.button));
        if mouse.button == 0 {
            if let Some(drag) = input.dragging.take() {
                dragging::press_after_all(cx, &drag);
            }
            input.selecting.set(None);
        }
        let press = {
            let mut pressed = input.pressed.borrow_mut();
            let at = pressed.iter().position(|click| click.mouse.button == mouse.button);
            at.map(|at| pressed.remove(at))
        };
        let count = press.map_or(1, |click| click.count);
        let marker = press.and_then(|click| {
            let host = click.marker?;
            (under == Some(click.target) && marker_at(cx, click.target, mouse) == Some(host))
                .then_some((host, click.target))
        });
        let which = (u32::from(mouse.button) + 1).into();
        let button = [("button", u32::from(mouse.button).into()), ("detail", count.into()), ("which", which)];
        if locked.is_none() {
            // Listeners may have changed what is there since the mouse was pressed.
            hover(cx, mouse, target);
        }
        if let Some(target) = target.and_then(|target| still(cx, target)) {
            overlays::light_dismiss(cx, target, false, |cx, node| is_outside(cx, node, mouse));
            let is_last = !input.is_pressed();
            send(cx, target, if is_last { "pointerup" } else { "pointermove" }, mouse, &button[..1]);
            if is_last {
                capture::end(cx, mouse);
            }
            if !input.is_handled.get()
                && let Some(target) = mouse_target(cx, mouse, target)
                && hears_clicks(cx, target)
                && send(cx, target, "mouseup", mouse, &button)
                && !is_blocked(cx, target)
                && mouse.button == 0
                && let Some(press) = press
            {
                choices::release(cx, press.target, target, !press.is_near(mouse));
            }
            if is_last && locked.is_none() && under != Some(target) {
                let under = cx.world.embedder.target_at(mouse.x, mouse.y);
                hover(cx, mouse, under);
            }
        }
        if mouse.button == 0 {
            if input.slider.get().is_some() {
                slider::release(cx, mouse);
            }
            let now = cx.world.document.borrow().interaction();
            cx.world.document.borrow_mut().set_interaction(Interaction { active: None, ..now });
        }
        let pressed = press.map(|click| click.target);
        // A click is for what the mouse was over both times, or what captured it.
        // One that has locked the mouse gets it wherever that is.
        let locker = locked.map(|(target, _)| target);
        let clicked = pressed.zip(locker.or(captured).or(under)).and_then(|(a, b)| {
            let document = cx.world.document.borrow();
            if captured.is_some() {
                return Some(b).filter(|b| document.is_connected(*b));
            }
            let around: Vec<NodeId> = document.flat_ancestors(b).collect();
            document.flat_ancestors(a).find(|n| around.contains(n) && document.element(*n).is_some())
        });
        let clicked = clicked.filter(|n| hears_clicks(cx, *n));
        if mouse.button == 0 {
            if let Some(clicked) = clicked {
                let Modifiers { shift, control, meta, .. } = mouse.modifiers;
                let is_apart = if cfg!(target_os = "macos") { meta } else { control };
                input.beside.set((is_apart || shift).then_some(shift));
                let marker = marker.filter(|(_, target)| *target == clicked);
                let activation = marker.and_then(|((host, column), target)| {
                    Some((host, focus::markers::clicked_target(cx, host, target, column)?))
                });
                let toggles = pressed == Some(clicked)
                    && !is_blocked(cx, clicked)
                    && is_on_default_summary(cx, clicked, mouse);
                let allowed = send_mouse(cx, clicked, "click", mouse, &button, marker.is_some());
                input.beside.set(None);
                if allowed && let Some((host, target)) = activation {
                    focus::markers::click(cx, host, target);
                }
                // Listeners may have added a summary, which works by itself.
                if allowed && toggles && cx.world.document.borrow().main_summary(clicked).is_none() {
                    activation::toggle_details(cx, clicked);
                }
                if count == 2 && cx.world.document.borrow().is_connected(clicked) {
                    send(cx, clicked, "dblclick", mouse, &button);
                }
            }
            // The release may be outside the field, and click handlers may
            // have removed it, collapsed the range, or moved focus.
            if let Some(drag) = input.field_drag.take()
                && drag.changed
                && cx.world.document.borrow().interaction().focused == Some(drag.node)
                && is_text(cx, drag.node)
            {
                let (start, end) = forms::selection(cx, drag.node);
                if start != end {
                    events::fire_at(cx, drag.node, "select", true, false);
                }
            }
            return false;
        }
        let menu = if mouse.button == 2 { input.allows_menu.take() } else { None };
        let Some(clicked) = clicked else { return mouse.button == 2 && menu.unwrap_or(true) };
        let goes_on = send(cx, clicked, "auxclick", mouse, &button);
        if mouse.button == 2 {
            return match menu {
                Some(allowed) => allowed,
                None => ASKS_ON_PRESS || ask_for_menu(cx, clicked, mouse, count),
            };
        }
        let link = {
            let document = cx.world.document.borrow();
            let is_link =
                |n: &NodeId| document.element(*n).is_some_and(|e| matches!(e.name.as_str(), "a" | "area"));
            document.flat_ancestors(clicked).find(is_link)
        };
        if let Some(link) = link.filter(|_| goes_on && mouse.button == 1) {
            activation::follow(cx, link, Some(mouse.modifiers.shift));
        }
        false
    })
}

/// Returns whether the page may be scrolled.
pub fn wheel_turned(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, x: f64, y: f64) -> bool {
    world.task(vm, |cx| {
        let (target, mouse) = match locked_target(cx, mouse) {
            Some(locked) => locked,
            None => match cx.world.embedder.target_at(mouse.x, mouse.y) {
                Some(target) => (target, mouse),
                None => return true,
            },
        };
        send(cx, target, "wheel", mouse, &[("deltaX", x.into()), ("deltaY", y.into())])
    })
}

/// Whether a key types something, and is not one with a name such as "Enter".
/// That can be more than one letter: Arabic keyboards have a key for "لا", and a
/// dead key gives its accent together with a letter that cannot carry it.
pub(super) fn types_text(key: &str) -> bool {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(_), None) => true,
        (Some(first), Some(_)) => !first.is_ascii_alphabetic(),
        (None, _) => false,
    }
}

/// The number that `keyCode` had: <https://w3c.github.io/uievents/#legacy-key-models>
fn key_code(key: &Key) -> u32 {
    let mut chars = key.key.chars();
    let first = chars.next();
    if types_text(&key.key)
        && let Some(c) = first
    {
        if let Some(code) = pad_code(&key.code) {
            return code;
        }
        let own: Option<u32> = match c {
            _ if chars.next().is_some() => None,
            ' ' | '0'..='9' | 'A'..='Z' | 'a'..='z' => Some(c.to_ascii_uppercase().into()),
            ';' | ':' => Some(186),
            '=' | '+' => Some(187),
            ',' | '<' => Some(188),
            '-' | '_' => Some(189),
            '.' | '>' => Some(190),
            '/' | '?' => Some(191),
            '`' | '~' => Some(192),
            '[' | '{' => Some(219),
            '\\' | '|' => Some(220),
            ']' | '}' => Some(221),
            '\'' | '"' => Some(222),
            _ => None,
        };
        // Others count as what is there on an American keyboard. The numbers of
        // their characters are those of other keys: "%" would be the left arrow.
        return own.or_else(|| place_code(&key.code)).unwrap_or(0);
    }
    match key.key.as_str() {
        "Backspace" => 8,
        "Tab" => 9,
        "Clear" => 12,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Insert" => 45,
        "Delete" => 46,
        "Meta" => 91,
        "ContextMenu" => 93,
        "NumLock" => 144,
        "ScrollLock" => 145,
        "Dead" | "Process" => 229,
        other => other.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).map_or(0, |n| 111 + n),
    }
}

/// The number of a key of the number pad that types something.
fn pad_code(code: &str) -> Option<u32> {
    let name = code.strip_prefix("Numpad")?;
    Some(match name {
        "Multiply" => 106,
        "Add" => 107,
        "Subtract" => 109,
        "Decimal" => 110,
        "Divide" => 111,
        _ => 96 + name.parse::<u32>().ok().filter(|digit| *digit < 10)?,
    })
}

/// The number of the key that is there on an American keyboard.
fn place_code(code: &str) -> Option<u32> {
    let name = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit"));
    if let Some(c) = name.and_then(|name| name.chars().next()) {
        return Some(c.into());
    }
    Some(match code {
        "Space" => 32,
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        "IntlBackslash" => 226,
        _ => return None,
    })
}

/// Which one it is of keys that are there more than once:
/// <https://w3c.github.io/uievents/#dom-keyboardevent-location>
fn key_location(code: &str) -> u32 {
    match code {
        "ShiftLeft" | "ControlLeft" | "AltLeft" | "MetaLeft" => 1,
        "ShiftRight" | "ControlRight" | "AltRight" | "MetaRight" => 2,
        _ if code.starts_with("Numpad") => 3,
        _ => 0,
    }
}

fn send_key(cx: &mut Cx, kind: &str, key: &Key) -> bool {
    let Modifiers { control, alt, meta, .. } = key.modifiers;
    let now = cx.world.document.borrow().interaction();
    if kind == "keydown" && !(control || alt || meta) {
        cx.world.input.focused_by_mouse.set(false);
        // Key listeners can inspect the indicator before any default action
        // moves focus, or cancel that action and keep focus here.
        if now.focused.is_some() && !now.focus_visible {
            cx.world.document.borrow_mut().set_interaction(Interaction { focus_visible: true, ..now });
        }
    }
    // Those for a frame go to what is in it.
    let focused =
        now.focused.filter(|node| cx.world.navigable_in(*node).is_none_or(|own| own.window().is_none()));
    let document = window_in_use(cx).document.get();
    let target = focused.or_else(|| focus::active_in(cx, document)).unwrap_or(document);
    let realm = cx.world.window_for(target).unwrap_or_else(|| cx.window()).realm;
    cx.in_realm(realm, |cx| send_key_to(cx, target, kind, key))
}

fn send_key_to(cx: &mut Cx, target: NodeId, kind: &str, key: &Key) -> bool {
    let Ok(target) = cx.wrap(target) else { return true };
    let code = if kind == "keypress" {
        if key.key == "Enter" { 13 } else { key.key.chars().next().map_or(0, u32::from) }
    } else {
        key_code(key)
    };
    let mut fields = vec![
        ("view", cx.window().this.into()),
        ("key", cx.vm.new_string(&key.key)),
        ("code", cx.vm.new_string(&key.code)),
        ("location", key_location(&key.code).into()),
        ("repeat", key.repeat.into()),
        ("keyCode", code.into()),
        ("which", code.into()),
    ];
    if kind == "keypress" {
        fields.push(("charCode", code.into()));
    }
    fields.extend(modifier_fields(key.modifiers));
    let event = events::create(cx, "KeyboardEvent", kind, [true; 3], &fields);
    events::dispatch(cx, target, event)
}

/// A native video control or the window asked to change fullscreen.
pub fn fullscreen(vm: &mut Vm, world: &Rc<World>, target: Option<NodeId>) {
    world.task(vm, |cx| {
        if let Some(node) = target {
            super::overlays::fullscreen::enter(cx, node);
        } else {
            super::overlays::fullscreen::leave(cx, cx.window().document.get());
        }
    });
}

fn inert_selection(cx: &mut Cx, document: NodeId) -> bool {
    let Some((a, b)) = range::ends_of(cx, document) else { return false };
    let tree = cx.world.document.borrow();
    tree.is_inert(a.0) || a.0 != b.0 && tree.is_inert(b.0)
}

/// Returns whether the browser may still use the key, as nothing here did.
pub fn key_pressed(vm: &mut Vm, world: &Rc<World>, key: &Key) -> bool {
    // A quick click to reposition the caret after typing must not select
    // the word that was just entered.
    world.input.last_click.set(None);
    world.input.pastes_plainly.set(false);
    if key.key == "Escape" && dragging::is_started(world) {
        let (x, y) = world.input.pointer.get().position().unwrap_or_default();
        let mouse = Mouse { x, y, modifiers: key.modifiers, ..Mouse::default() };
        world.task(vm, |cx| dragging::end(cx, mouse, false));
        return false;
    }
    world.task(vm, |cx| {
        let window = window_in_use(cx);
        if key.key != "Escape" {
            user_activation::notify(cx, &window);
        } else if super::overlays::fullscreen::leave(cx, cx.window().document.get()) {
            return false;
        }
        let before = cx.world.document.borrow().interaction().focused;
        let marker = cx.world.input.marker.get();
        let slider = before
            .filter(|&node| slider::takes_key(cx, node, key))
            .map(|node| (node, cx.world.input.focus_revision.get()));
        let is_shortcut = key.modifiers.control || key.modifiers.meta;
        let inserts = !is_shortcut && (types_text(&key.key) || key.key == "Enter");
        let document = window.document.get();
        let was_editable = inserts
            && before.is_some_and(|node| cx.world.document.borrow().is_editing_host(node))
            && !inert_selection(cx, document);
        if !send_key(cx, "keydown", key) {
            return false;
        }
        // Outside macOS, Alt+Left/Right are browser history shortcuts.
        // Pages can cancel keydown, but a focused field must not move its
        // caret instead of letting the browser navigate.
        let Modifiers { alt, control, meta, shift } = key.modifiers;
        let is_plain_paste = (control || meta) && shift && key.key.eq_ignore_ascii_case("v");
        cx.world.input.pastes_plainly.set(is_plain_paste);
        if !cfg!(target_os = "macos")
            && alt
            && !control
            && !meta
            && !shift
            && matches!(key.key.as_str(), "ArrowLeft" | "ArrowRight")
        {
            return true;
        }
        if key.key == "Escape" && close_watcher::close_requested(cx, &window) {
            return false;
        }
        // Letters look for an option below, once the page heard of them.
        if (key.key == " " || !types_text(&key.key))
            && before == cx.world.document.borrow().interaction().focused
            && choices::picker_key(cx, key)
        {
            return false;
        }
        if inserts && !send_key(cx, "keypress", key) {
            return false;
        }
        // A listener can move focus. Do not arm a different button or
        // transfer a key to or from the wrong select or slider.
        let after = cx.world.document.borrow().interaction().focused;
        if marker.is_some()
            && marker != cx.world.input.marker.get()
            && matches!(
                key.key.as_str(),
                "Tab" | "Enter" | " " | "Home" | "End" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
            )
        {
            // A listener moved focus or detached the scroller. This marker's
            // key must not activate the control that now has focus.
            return false;
        }
        // If this key locked the selected part of a draft, do not restart
        // it on the first line. A later key can recover a stale caret.
        if was_editable && before == after && inert_selection(cx, document) {
            return false;
        }
        if let Some((node, focus)) = slider {
            if before == after && cx.world.input.focus_revision.get() == focus {
                slider::key(cx, node, key);
            }
            return false;
        }
        if before != after
            && (key.key == " "
                || (key.key == "Enter" && [before, after].into_iter().flatten().any(|n| is_button(cx, n)))
                || (radio_arrow(key) && [before, after].into_iter().flatten().any(|n| is_radio(cx, n)))
                || after.is_some_and(|node| slider::takes_key(cx, node, key))
                || (key.key != "Tab"
                    && [before, after]
                        .into_iter()
                        .flatten()
                        .any(|node| matches!(&*super::html_name(cx, node), "select" | "option"))))
        {
            return false;
        }
        !act(cx, key)
    })
}

/// Selects all of the text control with the focus, or of the document.
pub fn select_all(vm: &mut Vm, world: &Rc<World>) {
    edit_command(vm, world, "a", false);
}

pub fn replay_edit(vm: &mut Vm, world: &Rc<World>, forward: bool) {
    edit_command(vm, world, "z", forward);
}

/// Menu actions have the same default behavior as the corresponding shortcut,
/// without dispatching keyboard events to the page.
fn edit_command(vm: &mut Vm, world: &Rc<World>, key: &str, shift: bool) {
    world.input.last_click.set(None);
    let is_mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { meta: is_mac, control: !is_mac, shift, ..Modifiers::default() };
    let key = Key { key: key.into(), modifiers, ..Key::default() };
    world.task(vm, |cx| _ = act(cx, &key));
}

pub fn key_released(vm: &mut Vm, world: &Rc<World>, key: &Key) {
    world.task(vm, |cx| {
        let goes_on = send_key(cx, "keyup", key);
        // The space bar presses a button when it is let go.
        if key.key == " "
            && let Some(held) = cancel_key(&cx.world)
            && goes_on
            && cx.world.document.borrow().interaction().focused == Some(held)
            && presses_with_space(cx, held)
            && !cx.world.document.borrow().is_inert(held)
        {
            activation::press(cx, held);
        }
    });
}

/// End a Space press without a click, leaving any pointer press alone.
pub fn cancel_key(world: &World) -> Option<NodeId> {
    let mut document = world.document.borrow_mut();
    let now = document.interaction();
    let held = now.keyboard_active?;
    document.set_interaction(Interaction { keyboard_active: None, ..now });
    Some(held)
}

/// The user resizes an element with the mouse, which sets these properties in its
/// `style` attribute: <https://drafts.csswg.org/css-ui/#resize>
pub fn resized(vm: &mut Vm, world: &Rc<World>, node: NodeId, values: &[(String, String)]) {
    world.task(vm, |cx| {
        if let Ok(element) = cx.wrap(node) {
            _ = crate::cssom::declaration::set_inline(cx, element, values);
        }
    });
}

fn is_button(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(|e| {
        e.is_html("button")
            || (e.is_html("input") && matches!(e.input_type(), "submit" | "reset" | "button" | "image"))
    })
}

fn presses_with_space(cx: &Cx, node: NodeId) -> bool {
    is_button(cx, node)
        || cx.world.document.borrow().element(node).is_some_and(|e| {
            e.is_html("summary") || (e.is_html("input") && matches!(e.input_type(), "checkbox" | "radio"))
        })
        || focus::has_default_summary(&cx.world.document.borrow(), node)
}

/// What a key does by default. Returns whether it did anything.
fn act(cx: &mut Cx, key: &Key) -> bool {
    if access_keys::press(cx, key) {
        return true;
    }
    let is_shortcut = key.modifiers.control || key.modifiers.meta;
    let focused = cx.world.document.borrow().interaction().focused;
    if !is_shortcut && !key.modifiers.alt && focus::markers::press(cx, focused, key) {
        return true;
    }
    if let Some(node) = focused
        && let Some(handled) = date::key(cx, node, key)
    {
        return handled;
    }
    if key.key == "Tab" && !is_shortcut && !key.modifiers.alt {
        let next = focus::next(cx, key.modifiers.shift);
        // A label press may not have focused its control yet. Tab ends its
        // pressed appearance, but pointerup still uses the original hit.
        if next != focused {
            let mut document = cx.world.document.borrow_mut();
            let now = document.interaction();
            if now.active.and_then(|id| spook_dom::forms::pressed_control(&document, id)).is_some() {
                document.set_interaction(Interaction { active: None, ..now });
            }
        }
        focus::set(cx, next, true);
        if let Some(next) = next
            && cx.world.document.borrow().interaction().focused == Some(next)
            && focus::is_focusable(cx, next)
        {
            if is_text(cx, next) && !date::enter(cx, next, key.modifiers.shift) {
                forms::select(cx, next, 0, u32::MAX);
            }
            cx.view_of(next).reveal(next);
            focus::markers::enter(cx, next, key.modifiers.shift);
            if cx.view_of(next).has_caret() && !is_text(cx, next) {
                let document = cx.world.document.borrow().owner(next);
                select_text(cx, document, (next, 0), (next, 0));
            }
        }
        return true;
    }
    // Before rendering clears disabled focus, Tab still leaves the control
    // but keys must not change its value, open a picker or submit its form.
    if focused.is_some_and(|node| cx.world.document.borrow().is_disabled(node)) {
        return false;
    }
    if let Some(node) = focused.filter(|node| is_text(cx, *node)) {
        return reachable(cx, node) && edit(cx, node, key);
    }
    if let Some(host) = typing::host_in_use(cx)
        && edit_host(cx, host, key)
    {
        return true;
    }
    if choices::picker_key(cx, key) {
        return true;
    }
    if let Some(node) = focused.filter(|node| super::html_name(cx, *node) == "select") {
        if choices::key(cx, node, key) {
            return true;
        }
    } else if select_with_key(cx, key) {
        return true;
    }
    if browse_with_caret(cx, focused, key) {
        return true;
    }
    let Some(node) = focused else { return false };
    // A key listener can make the focused subtree inert before rendering
    // moves focus away. Do not arm Space or dispatch an Enter click.
    if matches!(key.key.as_str(), " " | "Enter") && cx.world.document.borrow().is_inert(node) {
        return false;
    }
    if super::media::controls::key(cx, node, key) {
        return true;
    }
    match key.key.as_str() {
        "Enter" => {
            let is_field = {
                let document = cx.world.document.borrow();
                document
                    .element(node)
                    .is_some_and(|e| e.is_html("input") && matches!(e.input_type(), "checkbox" | "radio"))
            };
            if is_field {
                submit_implicitly(cx, node);
            } else if activation::has_behavior(cx, node)
                || focus::has_default_summary(&cx.world.document.borrow(), node)
            {
                activation::press(cx, node);
            } else {
                return false;
            }
            true
        }
        " " if presses_with_space(cx, node) && !cx.world.document.borrow().is_disabled(node) => {
            if !key.repeat {
                let mut document = cx.world.document.borrow_mut();
                let now = document.interaction();
                document.set_interaction(Interaction { keyboard_active: Some(node), ..now });
            }
            true
        }
        " " => choices::open(cx, node),
        "ArrowDown" | "ArrowUp" if key.modifiers.alt && choices::open(cx, node) => true,
        _ if radio_arrow(key) => move_radio(cx, node, key),
        _ => false,
    }
}

/// What a key does in an element whose contents can be edited.
fn edit_host(cx: &mut Cx, host: NodeId, key: &Key) -> bool {
    let is_mac = cfg!(target_os = "macos");
    let Modifiers { shift, control, alt, meta } = key.modifiers;
    let is_command = if is_mac { meta && !control } else { control && !meta };
    let document = cx.world.document.borrow().owner(host);
    let by_word = if is_mac { alt } else { control };
    match key.key.as_str() {
        "Backspace" | "Delete" => {
            let step = if is_mac && meta {
                TextStep::LineEnd
            } else if by_word {
                TextStep::Word
            } else {
                TextStep::Letter
            };
            typing::delete(cx, host, step, key.key == "Delete");
        }
        "Enter" if !is_command => typing::insert_line(cx, host, !shift),
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" if !shift => {
            return move_caret(cx, document, host, key);
        }
        "z" | "Z" if is_command && !alt => return typing::replay(cx, document, shift, true),
        "y" if is_command && !is_mac => return typing::replay(cx, document, true, true),
        "a" | "A" if is_command && !shift && !alt => {
            if may_select_all(cx, document, host) {
                typing::select_all(cx, document);
            }
        }
        "b" | "i" | "u" if is_command && !shift && !alt => {
            let command = match key.key.as_str() {
                "b" => "bold",
                "i" => "italic",
                _ => "underline",
            };
            return typing::format(cx, host, command);
        }
        text if types_text(text) && !control && !meta => {
            typing::insert(cx, host, text);
        }
        _ => return false,
    }
    true
}

/// Moves the caret, or leaves it at one end of what was selected.
fn move_caret(cx: &mut Cx, document: NodeId, host: NodeId, key: &Key) -> bool {
    let Some((anchor, focus)) = range::ends_of(cx, document) else { return false };
    let Some((step, forward)) = step_of(key) else { return false };
    let (anchor, focus) = visible_selection(cx, (anchor, focus));
    if anchor != focus && step == TextStep::Letter {
        let is_reversed = range::compare(&cx.world.document.borrow(), anchor, focus).is_gt();
        let to = if forward == is_reversed { anchor } else { focus };
        select_text(cx, document, to, to);
        return true;
    }
    let view = cx.view_of(host);
    let to = crate::editing::next_caret(cx, focus, step, forward);
    let to = to.filter(|to| cx.world.document.borrow().is_inclusive_descendant(to.0, host));
    if let Some(to) = to {
        select_text(cx, document, to, to);
        view.reveal_text(to);
    }
    true
}

/// Moves the caret through text that cannot be changed, if the user wants one.
fn browse_with_caret(cx: &mut Cx, focused: Option<NodeId>, key: &Key) -> bool {
    /// How much text that can be changed it passes over.
    const MOST: usize = 10_000;
    let window = window_in_use(cx);
    if !window.view.has_caret() || key.modifiers.shift {
        return false;
    }
    // These need the arrow keys for themselves.
    let is_busy = |node| matches!(&*super::html_name(cx, node), "select" | "input" | "audio" | "video");
    let Some((step, forward)) = step_of(key).filter(|_| !focused.is_some_and(is_busy)) else { return false };
    let document = window.document.get();
    let from = range::ends_of(cx, document);
    let from = from.filter(|(_, focus)| cx.world.document.borrow().is_connected(focus.0));
    let to = if let Some((anchor, focus)) = from {
        if anchor != focus && step == TextStep::Letter {
            let is_reversed = range::compare(&cx.world.document.borrow(), anchor, focus).is_gt();
            Some(if forward == is_reversed { anchor } else { focus })
        } else {
            let mut to = window.view.text_step(focus, step, forward);
            for _ in 0..MOST {
                let Some(at) = to else { break };
                if !super::elements::is_editable(&cx.world.document.borrow(), at.0) {
                    break;
                }
                to = window.view.text_step(at, TextStep::Letter, forward).filter(|next| *next != at);
            }
            to.filter(|to| !super::elements::is_editable(&cx.world.document.borrow(), to.0))
        }
    } else {
        // It starts at the first text that shows.
        let [_, height] = window.view.viewport();
        let mut rows = (0..height as u32).step_by(8);
        rows.find_map(|y| window.view.text_at(1.0, y.into())).map(|place| place.nearest)
    };
    if let Some(to) = to {
        // The enter key follows the link that it is in, and the tab key goes on
        // from there.
        let around: Vec<NodeId> = cx.world.document.borrow().flat_ancestors(to.0).collect();
        let new = around.into_iter().find(|node| focus::is_focusable(cx, *node));
        focus::set(cx, new, true);
        cx.world.input.start.set(Some(to.0));
        select_text(cx, document, to, to);
        window.view.reveal_text(to);
    }
    true
}

/// How far a key goes in a text, and whether that is forward.
fn step_of(key: &Key) -> Option<(TextStep, bool)> {
    let is_mac = cfg!(target_os = "macos");
    let Modifiers { control, alt, meta, .. } = key.modifiers;
    let (by_word, to_end) = if is_mac { (alt, meta) } else { (control, false) };
    let step = match key.key.as_str() {
        "ArrowLeft" | "ArrowRight" if to_end => TextStep::LineEnd,
        "ArrowLeft" | "ArrowRight" if by_word => TextStep::Word,
        "ArrowLeft" | "ArrowRight" => TextStep::Letter,
        "ArrowUp" | "ArrowDown" if to_end => TextStep::Document,
        "ArrowUp" | "ArrowDown" => TextStep::Line,
        "Home" | "End" if is_mac || control => TextStep::Document,
        "Home" | "End" => TextStep::LineEnd,
        _ => return None,
    };
    Some((step, matches!(key.key.as_str(), "ArrowRight" | "ArrowDown" | "End")))
}

/// Arrow keys go through a group of radio buttons.
fn radio_arrow(key: &Key) -> bool {
    let Modifiers { control, alt, meta, .. } = key.modifiers;
    !(control || alt || meta)
        && matches!(key.key.as_str(), "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight")
}

fn is_radio(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(spook_dom::forms::radio::is_radio)
}

fn move_radio(cx: &mut Cx, node: NodeId, key: &Key) -> bool {
    if !is_radio(cx, node) {
        return false;
    }
    let mut group = {
        let document = cx.world.document.borrow();
        let mut group = forms::radio_group(&document, node);
        group.push(node);
        document.in_order(document.root_of(node), group)
    };
    group.retain(|n| focus::is_focusable(cx, *n));
    if group.len() < 2 {
        return false;
    }
    if let Some(at) = group.iter().position(|n| *n == node) {
        // Only horizontal navigation follows the focused radio's direction.
        let forward = match key.key.as_str() {
            "ArrowDown" => true,
            "ArrowUp" => false,
            _ => {
                let rtl = cx.view_of(node).computed_value(node, None, "direction").as_deref() == Some("rtl");
                (key.key == "ArrowRight") != rtl
            }
        };
        let by = if forward { 1 } else { -1 };
        let next = group[(at as isize + by).rem_euclid(group.len() as isize) as usize];
        focus::set(cx, Some(next), true);
        // Focus handlers can redirect, disable or regroup the destination.
        if cx.world.document.borrow().interaction().focused == Some(next)
            && focus::is_focusable(cx, next)
            && forms::radio_group(&cx.world.document.borrow(), node).contains(&next)
        {
            cx.view_of(next).reveal(next);
            activation::press(cx, next);
        }
    }
    true
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission>
fn submit_implicitly(cx: &mut Cx, node: NodeId) {
    let (form, button) = {
        let document = cx.world.document.borrow();
        let Some(form) = forms::owner(&document, node) else { return };
        let button = spook_dom::forms::default_button(&document, form);
        if button.is_none() && !spook_dom::forms::is_implicit_field(&document, form, node) {
            return;
        }
        (form, button)
    };
    match button {
        Some(button) => activation::press(cx, button),
        None => forms::try_submit(cx, form, None),
    }
}

// Editing text.

/// A script may collapse the selection inside a visible character. Use the
/// following caret for user actions without moving the DOM selection before
/// the page has a chance to cancel the action.
pub(crate) fn visible_selection(cx: &Cx, (start, end): (Point, Point)) -> (Point, Point) {
    if start == end
        && let Some(text) = cx.world.document.borrow().text(start.0)
    {
        let at = (start.0, steps::caret(text, start.1));
        return (at, at);
    }
    (start, end)
}

/// The next place a caret can be, or the end of the next word.
pub fn step(text: &str, at: u32, forward: bool, word: bool) -> u32 {
    steps::travel(text, at, forward, word).1
}

/// Explicit selections use UTF-16 offsets; collapsed carets move by grapheme,
/// word or to the beginning of the line.
fn deletion_range(text: &str, (start, end): (u32, u32), key: &Key) -> (u32, u32) {
    if start != end {
        return (start, end);
    }
    let forward = key.key == "Delete";
    if key.modifiers.meta && !forward {
        let offset = crate::dom::text::byte(text, start);
        let line = text[..offset].rfind('\n').map_or(0, |n| length(&text[..=n]));
        return (line, steps::caret(text, start));
    }
    let word = key.modifiers.alt || key.modifiers.control;
    let (at, other) = steps::travel(text, start, forward, word);
    (at.min(other), at.max(other))
}

pub(super) fn step_number(cx: &mut Cx, node: NodeId, up: bool) -> bool {
    let document = cx.world.document.borrow();
    let Some(element) = document.element(node).filter(|e| e.is_number_input()) else { return false };
    if document.is_disabled(node)
        || element.attr("readonly").is_some()
        || element.extra.as_ref().is_some_and(|e| e.composing.is_some())
    {
        return false;
    }
    let text = forms::editing_value(&document, node);
    let next = forms::number_step(element, &text, if up { 1.0 } else { -1.0 });
    drop(document);
    if let Some(next) = next
        && let Ok(value) = cx.text(next.into())
    {
        change(cx, node, (0, length(&text)), &value, "insertReplacementText");
    }
    true
}

/// What a key does in a text control.
fn edit(cx: &mut Cx, node: NodeId, key: &Key) -> bool {
    let (text, (start, end), is_area, readonly) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return false };
        let selection = element.extra.as_ref().map_or((0, 0), |e| e.selection);
        let text = forms::editing_value(&document, node);
        let limit = length(&text);
        let selection = (selection.0.min(limit), selection.1.min(limit));
        (text, selection, element.name == "textarea", element.attr("readonly").is_some())
    };
    let anchor = cx.world.input.anchor.get().filter(|a| *a == start || *a == end).unwrap_or(start);
    let caret = if anchor == start { end } else { start };
    let modifiers = key.modifiers;
    let is_command = modifiers.meta || modifiers.control;
    let by_word = modifiers.alt || modifiers.control;
    let is_number = || cx.world.document.borrow().element(node).is_some_and(Element::is_number_input);
    if key.key == "ArrowDown"
        && !is_command
        && !modifiers.shift
        && (modifiers.alt || !is_number())
        && pickers::open(cx, node)
    {
        return true;
    }
    if matches!(key.key.as_str(), "ArrowUp" | "ArrowDown")
        && !is_command
        && !modifiers.alt
        && !modifiers.shift
        && cx.world.document.borrow().element(node).is_some_and(Element::is_number_input)
    {
        return step_number(cx, node, key.key == "ArrowUp");
    }
    let line_start = |at: u32| {
        let offset = crate::dom::text::byte(&text, at);
        text[..offset].rfind('\n').map_or(0, |n| length(&text[..=n]))
    };
    let line_end = |at: u32| {
        let offset = crate::dom::text::byte(&text, at);
        text[offset..].find('\n').map_or_else(|| length(&text), |n| length(&text[..offset + n]))
    };
    let collapse = start != end && !modifiers.shift && !is_command;
    let target = match key.key.as_str() {
        "ArrowLeft" if modifiers.meta => Some(line_start(caret)),
        "ArrowRight" if modifiers.meta => Some(line_end(caret)),
        "ArrowLeft" if collapse => Some(start),
        "ArrowRight" if collapse => Some(end),
        "ArrowLeft" => Some(step(&text, caret, false, by_word)),
        "ArrowRight" => Some(step(&text, caret, true, by_word)),
        "Home" => Some(line_start(caret)),
        "End" => Some(line_end(caret)),
        "ArrowUp" if !is_area || modifiers.meta => Some(0),
        "ArrowDown" if !is_area || modifiers.meta => Some(length(&text)),
        "ArrowUp" | "ArrowDown" => Some(steps::another_line(&text, caret, key.key == "ArrowDown")),
        _ => None,
    };
    if let Some(at) = target {
        let anchor = if !modifiers.shift {
            at
        } else if start == end {
            steps::caret(&text, anchor)
        } else {
            anchor
        };
        forms::select_from(cx, node, anchor, at);
        return true;
    }
    if is_command && key.key.eq_ignore_ascii_case("a") {
        forms::select(cx, node, 0, u32::MAX);
        return true;
    }
    let is_mac = cfg!(target_os = "macos");
    let primary =
        if is_mac { modifiers.meta && !modifiers.control } else { modifiers.control && !modifiers.meta };
    if primary && !modifiers.alt && !readonly {
        match key.key.as_str() {
            "z" | "Z" => return undo::replay(cx, node, modifiers.shift, true),
            "y" if !is_mac && !modifiers.shift => return undo::replay(cx, node, true, true),
            _ => {}
        }
    }
    match key.key.as_str() {
        "Enter" if !is_area => {
            // A change listener may replace the default button, but the
            // pending Enter must not submit a newly associated form.
            let owner = forms::owner(&cx.world.document.borrow(), node);
            if commit(cx) && cx.world.document.borrow().interaction().focused == Some(node) {
                remember_value(cx);
                date::finish_part(cx, node);
                let same_field = {
                    let document = cx.world.document.borrow();
                    document.interaction().focused == Some(node)
                        && document.is_connected(node)
                        && !document.is_disabled(node)
                        && document.element(node).is_some_and(Element::is_text_control)
                        && forms::owner(&document, node) == owner
                };
                if same_field && reachable(cx, node) {
                    submit_implicitly(cx, node);
                }
            }
            true
        }
        _ if readonly => false,
        "Backspace" | "Delete" => {
            let forward = key.key == "Delete";
            let (from, to) = deletion_range(&text, (start, end), key);
            let kind = match (forward, by_word && start == end) {
                // This wins over words, as it does for how much goes.
                (false, _) if modifiers.meta && start == end => "deleteSoftLineBackward",
                (true, true) => "deleteWordForward",
                (true, false) => "deleteContentForward",
                (false, true) => "deleteWordBackward",
                (false, false) => "deleteContentBackward",
            };
            if from != to {
                change_with_key(cx, node, (from, to), "", kind, Some((key, &text)), None);
            }
            true
        }
        "Enter" => {
            change(cx, node, (start, end), "\n", "insertLineBreak");
            true
        }
        typed if types_text(typed) && !is_command => {
            change(cx, node, (start, end), typed, "insertText");
            true
        }
        _ => false,
    }
}

/// What is done to a control, as if the user typed it.
pub enum Typed<'a> {
    Text(&'a str),
    Pasted(&'a str),
    Dropped(&'a str),
    Cut,
    /// Dragged to somewhere else.
    Moved,
    Backward,
    Forward,
}

/// Changes a text control where its caret is. Returns whether that is allowed.
pub fn type_in(cx: &mut Cx, node: NodeId, typed: Typed) -> bool {
    if !reachable(cx, node) {
        return false;
    }
    let selection = {
        let document = cx.world.document.borrow();
        let element = document.element(node).filter(|e| e.is_text_control() && e.attr("readonly").is_none());
        element
            .filter(|_| !document.is_disabled(node))
            .map(|e| e.extra.as_ref().map_or((0, 0), |e| e.selection))
    };
    let Some(selection) = selection else { return false };
    if let Some(date) = date::current(cx, node) {
        date::type_in(cx, node, date, typed);
        return true;
    }
    match typed {
        Typed::Text(text) => change(cx, node, selection, text, "insertText"),
        Typed::Pasted(text) => change(cx, node, selection, text, "insertFromPaste"),
        Typed::Dropped(text) => change(cx, node, selection, text, "insertFromDrop"),
        Typed::Cut | Typed::Moved if selection.0 == selection.1 => {}
        Typed::Cut => change(cx, node, selection, "", "deleteByCut"),
        Typed::Moved => change(cx, node, selection, "", "deleteByDrag"),
        Typed::Backward | Typed::Forward => {
            let is_forward = matches!(typed, Typed::Forward);
            let key = Key { key: if is_forward { "Delete" } else { "Backspace" }.into(), ..Key::default() };
            return edit(cx, node, &key);
        }
    }
    true
}

/// Pastes something where the caret is. With the shift key, neither the page
/// nor its editors get more than the text.
pub fn paste(vm: &mut Vm, world: &Rc<World>, clip: &ClipItem) {
    world.input.last_click.set(None);
    let is_plain = world.input.pastes_plainly.take();
    let picture = clip.png.as_ref().filter(|_| !is_plain).map(|file| Blob {
        bytes: file.as_slice().into(),
        kind: "image/png".to_owned(),
        // What others call it.
        name: Some("image.png".to_owned()),
        modified: blob::modified_now(),
    });
    let text = clip.text.clone().or_else(|| clip.html.is_some().then(String::new));
    let mut items: Vec<_> = text.map(|text| ("text/plain".to_owned(), text)).into_iter().collect();
    items.extend(clip.html.iter().filter(|_| !is_plain).map(|html| ("text/html".to_owned(), html.clone())));
    if items.is_empty() && picture.is_none() {
        return;
    }
    world.task(vm, |cx| typing::paste(cx, &items, picture.as_slice()));
}

/// Copies what is selected into the clipboard, and removes it if it is `cut`.
pub fn copy(vm: &mut Vm, world: &Rc<World>, cut: bool) {
    if cut {
        world.input.last_click.set(None);
    }
    world.task(vm, |cx| {
        let document = window_in_use(cx).document.get();
        if cut { typing::cut(cx, document) } else { typing::copy(cx, document) }
    });
}

// A listener may redirect the initial selection. Once marked text exists,
// only that exact span may be replaced, even if the caret moves within it.
#[derive(PartialEq)]
struct CompositionTarget {
    owner: NodeId,
    multiple: bool,
    kind: &'static str,
    value: String,
    marked: Option<(u32, u32)>,
}

fn composition_target(cx: &Cx, node: NodeId) -> Option<CompositionTarget> {
    let document = cx.world.document.borrow();
    let element = document.element(node)?;
    Some(CompositionTarget {
        owner: document.owner(node),
        multiple: element.is_email_input() && element.attr("multiple").is_some(),
        kind: element.input_type(),
        value: forms::editing_value(&document, node),
        marked: element.extra.as_ref().and_then(|extra| extra.composing),
    })
}

/// Shows text that an input method is still changing, and which part of it is
/// selected, in bytes. `is_final` ends that with this text. Nothing is left of
/// what is empty.
pub fn compose(vm: &mut Vm, world: &Rc<World>, text: &str, selected: Option<(usize, usize)>, is_final: bool) {
    if !text.is_empty() {
        world.input.last_click.set(None);
    }
    world.task(vm, |cx| {
        let focused = cx.world.document.borrow().interaction().focused;
        if !focused.is_some_and(|node| is_text(cx, node)) {
            if let Some(host) = typing::host_in_use(cx) {
                let units = |at: usize| length(text.get(..at).unwrap_or(text));
                let selected = selected.map(|(from, to)| (units(from), units(to)));
                typing::compose(cx, host, text, selected, is_final);
            }
            return;
        }
        let Some(node) = focused else { return };
        let Some((range, is_composing)) = editable_part(cx, node) else { return };
        if let Some(date) = date::current(cx, node) {
            if is_final {
                date::type_in(cx, node, date, Typed::Text(text));
            }
            return;
        }
        if !is_composing && text.is_empty() {
            return;
        }
        if !is_composing && is_final {
            return change(cx, node, range, text, "insertText");
        }
        let original = composition_target(cx, node);
        if !is_composing {
            let before = selected_text(&cx.world).unwrap_or_default();
            if !composition_event(cx, node, "compositionstart", &before)
                || editable_part(cx, node).is_none()
                || composition_target(cx, node) != original
            {
                return;
            }
        }
        composition_event(cx, node, "compositionupdate", text);
        if editable_part(cx, node).is_none() {
            end_composing(cx, node);
            return;
        }
        if composition_target(cx, node) != original {
            return;
        }
        // Composition beforeinput is non-cancelable, but its listeners can
        // still replace the editor. Publish the IME selection only afterwards.
        let Ok(target) = cx.wrap(node) else { return };
        edit_event(cx, target, "beforeinput", COMPOSED, text);
        let Some((range, _)) = editable_part(cx, node) else {
            end_composing(cx, node);
            return;
        };
        if composition_target(cx, node) != original {
            return;
        }
        let units = |at: usize| length(text.get(..at).unwrap_or(text));
        *cx.world.input.composed.borrow_mut() = selected.map(|(from, to)| (units(from), units(to)));
        cx.world.input.is_final.set(is_final || text.is_empty());
        change(cx, node, range, text, COMPOSED);
        if is_final || text.is_empty() {
            end_composing(cx, node);
        }
    });
}

/// Keeps what an input method was changing as it is.
pub fn finish_composing(vm: &mut Vm, world: &Rc<World>) {
    world.task(vm, |cx| {
        let focused = cx.world.document.borrow().interaction().focused;
        if let Some(node) = focused {
            end_composing(cx, node);
        }
        typing::finish_composing(cx);
    });
}

/// A handler can hide the field before the next rendering step moves
/// focus. Do not send it an edit while it is inaccessible.
pub(crate) fn reachable(cx: &Cx, node: NodeId) -> bool {
    !cx.world.document.borrow().is_inert(node) && cx.view_of(node).hidden_ancestor(node).is_none()
}

/// The part of a control's text that an input method changes, or what is
/// selected if none does that yet. Nothing if the user cannot change the text.
pub(crate) fn editable_part(cx: &Cx, node: NodeId) -> Option<((u32, u32), bool)> {
    let document = cx.world.document.borrow();
    if document.interaction().focused != Some(node) || !reachable(cx, node) {
        return None;
    }
    let element = document.element(node)?;
    if !element.is_text_control() || element.attr("readonly").is_some() || document.is_disabled(node) {
        return None;
    }
    let extra = element.extra.as_ref();
    let composing = extra.and_then(|extra| extra.composing);
    Some((composing.or(extra.map(|extra| extra.selection)).unwrap_or_default(), composing.is_some()))
}

pub fn composition_event(cx: &mut Cx, node: NodeId, name: &str, text: &str) -> bool {
    let Ok(target) = cx.wrap(node) else { return false };
    let view = cx.window().this.into();
    let fields = [("data", cx.vm.new_string(text)), ("view", view)];
    let is_cancelable = name != "compositionend";
    let event = events::create(cx, "CompositionEvent", name, [true, is_cancelable, true], &fields);
    events::dispatch(cx, target, event)
}

/// Whether a pending edit can continue after compositionend.
fn end_composing(cx: &mut Cx, node: NodeId) -> bool {
    let text = {
        let mut document = cx.world.document.borrow_mut();
        let is_composing =
            document.element(node).is_some_and(|e| e.extra.as_ref().is_some_and(|e| e.composing.is_some()));
        if !is_composing {
            return true;
        }
        let text = forms::editing_value(&document, node);
        let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) else {
            return false;
        };
        let (start, end) = extra.composing.take().unwrap_or_default();
        cx.world.input.history.borrow_mut().finish(node, extra);
        crate::dom::text::slice(&text, start, end.saturating_sub(start))
    };
    // Finishing the IME step itself changes history. Only listener changes
    // after that commit invalidate the pending operation.
    let history = undo::revisions(cx, node);
    let focus = cx.world.input.focus_revision.get();
    composition_event(cx, node, "compositionend", &text);
    cx.world.input.focus_revision.get() == focus && undo::revisions(cx, node) == history
}

/// The kind of change that input methods make.
const COMPOSED: &str = "insertCompositionText";

/// The selected text of the focused control, for copying.
pub fn selected_text(world: &World) -> Option<String> {
    let document = world.document.borrow();
    let node = document.interaction().focused?;
    let element = document.element(node)?;
    if !element.is_text_control()
        || range::field_selection(world, document.owner(node)) != Some(node)
        || document.is_inert(node)
        || world.window_for(node)?.view.hidden_ancestor(node).is_some()
    {
        return None;
    }
    if let Some(date) = spook_dom::forms::date::DateEdit::get(element) {
        return date::selected(date);
    }
    selected_field_text(&document, node)
}

pub(crate) fn selected_field_text(document: &Document, node: NodeId) -> Option<String> {
    let element = document.element(node).filter(|e| e.is_text_control() && e.input_type() != "password")?;
    let text = forms::editing_value(document, node);
    let (start, end) = forms::selected_bytes(&text, element.extra.as_ref()?.selection);
    text.get(start..end).filter(|t| !t.is_empty()).map(str::to_owned)
}

fn edit_event(cx: &mut Cx, target: Value, name: &str, kind: &str, new: &str) -> bool {
    let is_composing = kind == COMPOSED;
    let cancelable = name == "beforeinput" && !is_composing;
    let data =
        if (new.is_empty() && !is_composing) || new == "\n" { Value::Null } else { cx.vm.new_string(new) };
    let view = cx.window().this.into();
    let kind = cx.vm.new_string(kind);
    let fields = [("data", data), ("inputType", kind), ("isComposing", is_composing.into()), ("view", view)];
    let event = events::create(cx, "InputEvent", name, [true, cancelable, true], &fields);
    events::dispatch(cx, target, event)
}

/// Tells old listeners what is typed, after `beforeinput`. Returns whether
/// nothing canceled it: <https://w3c.github.io/uievents/#legacy-textevent-events>
pub(crate) fn text_event(cx: &mut Cx, target: Value, text: &str) -> bool {
    let data = cx.vm.new_string(text);
    let fields = [("data", data), ("view", cx.window().this.into())];
    let event = events::create(cx, "TextEvent", "textInput", [true; 3], &fields);
    events::dispatch(cx, target, event)
}

/// Replaces a part of a control's value for the user.
fn change(cx: &mut Cx, node: NodeId, range: (u32, u32), new: &str, kind: &'static str) {
    change_with_key(cx, node, range, new, kind, None, None);
}

pub(super) fn replace_field(
    cx: &mut Cx,
    node: NodeId,
    new: &str,
    kind: &'static str,
    allowed: &dyn Fn(&Cx) -> bool,
) {
    let Some((_, composing)) = editable_part(cx, node) else { return };
    if composing {
        if !cx.world.document.borrow().element(node).is_some_and(undo::allowed) {
            return;
        }
        let Some(mut original) = composition_target(cx, node) else { return };
        original.marked = None;
        if !end_composing(cx, node)
            || !allowed(cx)
            || editable_part(cx, node).is_none()
            || composition_target(cx, node).as_ref() != Some(&original)
        {
            return;
        }
    }
    let end = length(&forms::editing_value(&cx.world.document.borrow(), node));
    change_with_key(cx, node, (0, end), new, kind, None, Some(allowed));
}

fn change_with_key(
    cx: &mut Cx,
    node: NodeId,
    (start, end): (u32, u32),
    new: &str,
    kind: &'static str,
    deletion: Option<(&Key, &str)>,
    allowed: Option<&dyn Fn(&Cx) -> bool>,
) {
    let Ok(target) = cx.wrap(node) else { return };
    let is_composing = kind == COMPOSED;
    let (original_type, before_edit) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return };
        let special = (element.is_number_input() || element.is_email_input()).then(|| {
            (element.attr("multiple").is_some(), document.owner(node), document.control_value(node))
        });
        (element.input_type(), special)
    };
    let inserting = matches!(kind, "insertText" | "insertFromPaste" | "insertFromDrop" | "insertLineBreak");
    // Number and email editors already snapshot their raw values above.
    let is_taken = matches!(kind, "deleteByCut" | "deleteByDrag");
    let snapshot = ((inserting || is_taken) && before_edit.is_none()).then(|| {
        let document = cx.world.document.borrow();
        (document.owner(node), forms::editing_value(&document, node))
    });
    let clipboard = is_taken || matches!(kind, "insertFromPaste" | "insertFromDrop");
    let history = (clipboard || allowed.is_some()).then(|| undo::revisions(cx, node));
    let focus = cx.world.input.focus_revision.get();
    // compose dispatches beforeinput before installing the IME selection.
    if !is_composing && !edit_event(cx, target, "beforeinput", kind, new) {
        return;
    }
    let is_typed = matches!(kind, "insertText" | "insertLineBreak") && allowed.is_none();
    if is_typed && editable_part(cx, node).is_some() && !text_event(cx, target, new) {
        return;
    }
    let replacing = kind == "insertReplacementText" || allowed.is_some();
    if replacing && cx.world.input.focus_revision.get() != focus {
        return;
    }
    if allowed.is_some_and(|check| !check(cx))
        || history.is_some_and(|before| undo::revisions(cx, node) != before)
    {
        return;
    }
    // A handler may have replaced the field, moved focus, or locked it
    // (including by disabling an ancestor fieldset).
    let Some((mut selection, composing)) = editable_part(cx, node) else { return };
    if composing && allowed.is_some() {
        return;
    }
    if composing && clipboard {
        // A canceled clipboard edit leaves the preedit live. Otherwise commit
        // it as its own undo step before replacing the actual selection.
        if is_taken && selected_text(&cx.world).is_none() {
            return;
        }
        if !end_composing(cx, node) {
            return;
        }
        // compositionend may redirect focus, lock the field or start another edit.
        let Some((live, false)) = editable_part(cx, node) else { return };
        selection = live;
    }
    // A listener can redirect an insertion without replacing the value.
    // Composition and replacement edits have their own explicit ranges.
    let (start, end) = if inserting && allowed.is_none() { selection } else { (start, end) };
    // A cut handler may have moved the selection out of this field. Even
    // when it stays, only delete what is still selected after beforeinput.
    let (start, end) = if is_taken {
        let owner = cx.world.info_document(node);
        if range::field_selection(&cx.world, owner) != Some(node) {
            return;
        }
        let (from, to) = forms::selection(cx, node);
        if from == to {
            return;
        }
        (from, to)
    } else {
        (start, end)
    };
    let moved = {
        let mut document = cx.world.document.borrow_mut();
        let old = forms::editing_value(&document, node);
        let owner = document.owner(node);
        let Some(element) = document.element_mut(node) else { return };
        // Selection changes are allowed, but never cut or insert into a replacement editor.
        if snapshot.is_some_and(|(root, value)| {
            root != owner || value != old || element.input_type() != original_type
        }) {
            return;
        }
        let number = element.is_number_input();
        if (number || element.is_email_input()) != before_edit.is_some()
            || before_edit.is_some_and(|(multiple, root, text)| {
                original_type != element.input_type()
                    || multiple != element.attr("multiple").is_some()
                    || root != owner
                    || text != old
            })
        {
            return;
        }
        // A listener can move the selection, including to a boundary with
        // nothing left to delete. Never delete from a replacement value.
        let (start, end) = if let Some((key, text)) = deletion {
            if original_type != element.input_type() || text != old {
                return;
            }
            let (a, b) = element.extra.as_ref().map_or((0, 0), |e| e.selection);
            let limit = length(text);
            let range = deletion_range(text, (a.min(limit), b.min(limit)), key);
            if range.0 == range.1 {
                return;
            }
            range
        } else {
            (start, end)
        };
        // The script can put the caret inside a character. Keep explicit
        // selections and the exact range of an ongoing composition intact.
        let continuing = is_composing && element.extra.as_ref().is_some_and(|e| e.composing.is_some());
        let (start, end) = if start == end && !continuing {
            let at = steps::caret(&old, start);
            (at, at)
        } else {
            (start, end)
        };
        // Letters that become one in the end may take more room until then.
        let is_limited = !number && (!is_composing || cx.world.input.is_final.get());
        let limit = element.attr("maxlength").filter(|_| is_limited).and_then(super::reflect::parse_integer);
        let mut new =
            if element.name == "input" { new.replace(['\n', '\r'], "") } else { new.replace("\r\n", "\n") };
        if let Some(limit) = limit.and_then(|l| u32::try_from(l).ok()) {
            let room = limit.saturating_sub(length(&old) - (end - start).min(length(&old)));
            // A length in UTF-16 units must not split a surrogate pair.
            let bytes = crate::dom::text::byte(&new, room);
            // A replacement still removes the selection, even if none of
            // the inserted characters fit. A rejected keystroke does not edit.
            if bytes == 0 && !new.is_empty() && start == end && kind == "insertText" {
                return;
            }
            new.truncate(bytes);
        }
        let caret = start + length(&new);
        let text = crate::dom::text::replace(&old, start, end - start, &new);
        // Deletion must remain available even if it leaves e.g. "1-3"
        // while a user replaces the exponent separator in "1e-3".
        if number && !new.is_empty() && !spook_dom::forms::number::accepts(&text) {
            return;
        }
        let keep = undo::allowed(element);
        let editor = forms::has_editor(element);
        let extra = element.extra_mut();
        let before = extra.selection;
        let direction = extra.selection_direction;
        extra.value = Some(text);
        extra.value_from_type = false;
        extra.user_edited = true;
        extra.selection = (caret, caret);
        // Forward deletion can leave a script-positioned caret exactly
        // where it was. Preserve its direction as well as its offsets.
        if before != extra.selection || is_composing {
            extra.selection_direction = SelectionDirection::None;
        }
        extra.composing = is_composing.then_some((start, caret));
        if let Some((from, to)) = cx.world.input.composed.take().filter(|_| is_composing) {
            let within = |at: u32| (start + at).min(caret);
            extra.selection = (within(from.min(to)), within(from.max(to)));
        }
        cx.world.input.anchor.set(Some(extra.selection.0));
        if keep {
            let step = undo::Step {
                revision: 0,
                node,
                owner,
                text: old,
                before,
                after: extra.selection,
                direction,
                after_direction: extra.selection_direction,
                // Whole-field accessibility writes are individual undo steps,
                // even when their public input event is insertText.
                kind: if allowed.is_some() { "insertReplacementText" } else { kind },
            };
            cx.world.input.history.borrow_mut().record(step, extra, continuing);
        }
        editor && (before != extra.selection || direction != extra.selection_direction)
    };
    if moved {
        range::control_changed(cx, node);
    }
    changed(cx, node, target, kind, new);
    // An arrow step commits immediately. Blur during input may already have
    // committed it, or a listener may have replaced this field or its value.
    if kind == "insertReplacementText" && cx.world.input.edited.get() {
        let current = {
            let document = cx.world.document.borrow();
            document.interaction().focused == Some(node)
                && document.element(node).is_some_and(Element::is_number_input)
                && forms::value(&document, node) == new
        };
        if current {
            // Establish the next baseline before a change listener can edit.
            remember_value(cx);
            forms::show_feedback(&mut cx.world.document.borrow_mut(), node);
            events::fire_at(cx, node, "change", true, false);
        }
    }
}

fn changed(cx: &mut Cx, node: NodeId, target: Value, kind: &str, new: &str) {
    if cx.world.document.borrow().interaction().focused == Some(node) {
        cx.world.input.edited.set(true);
    }
    edit_event(cx, target, "input", kind, new);
    pickers::suggest(cx, node);
    // The user may have scrolled since focusing the control. Reveal it after
    // editing unless an input handler moved focus elsewhere.
    if cx.world.document.borrow().interaction().focused == Some(node) {
        cx.view_of(node).scroll_into_view(node, [Alignment::Nearest; 2], Behavior::Instant);
    }
}

/// A newly focused date starts on the first part. Committing with Enter
/// while focus stays put must leave the selected part in place.
pub fn remember(cx: &mut Cx) {
    let revision = &cx.world.input.focus_revision;
    revision.set(revision.get().wrapping_add(1));
    // Losing focus (including removal) ends a drag even if a listener
    // immediately gives the same control the focus back.
    cx.world.input.slider.set(None);
    cx.world.input.field_drag.set(None);
    cx.world.input.choices.clear();
    if let Some(node) = remember_value(cx) {
        let input = &cx.world.input;
        // Entering a field ends a click sequence elsewhere. Keep the
        // press that focused the field so a second click selects a word.
        if input.last_click.get().is_some_and(|click| click.target != node) {
            input.last_click.set(None);
        }
        input.selecting.set(None);
        range::select_control(cx, node);
        if !date::enter(cx, node, false)
            && cx.world.document.borrow().element(node).is_some_and(forms::has_editor)
        {
            range::control_changed(cx, node);
        }
    }
}

/// The user is done with a value that they chose instead of typing it.
pub(super) fn commit_given(cx: &mut Cx, node: NodeId) {
    if cx.world.document.borrow().interaction().focused == Some(node) {
        remember_value(cx);
    }
    forms::show_feedback(&mut cx.world.document.borrow_mut(), node);
    events::fire_at(cx, node, "change", true, false);
}

fn remember_value(cx: &Cx) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    let focused = document.interaction().focused;
    let text = focused.filter(|n| document.element(*n).is_some_and(Element::is_text_control));
    *cx.world.input.before.borrow_mut() = text.map(|n| (n, forms::value(&document, n)));
    cx.world.input.edited.set(false);
    cx.world.input.anchor.set(None);
    if let Some(extra) = text.and_then(|n| document.element(n)?.extra.as_ref()) {
        cx.world.input.set_anchor(extra.selection, extra.selection_direction);
    }
    text
}

/// Sends a `change` event if the user changed the control that had the focus.
/// Returns false if a listener started a new focus session, even on the same node.
pub fn commit(cx: &mut Cx) -> bool {
    let pending = cx.world.input.before.borrow().as_ref().map(|(id, _)| *id);
    let Some(node) = pending else { return true };
    // A compositionend listener can reset the pending edit or move focus.
    // Leave the edit available to those steps and never take another field's.
    let focus = cx.world.input.focus_revision.get();
    end_composing(cx, node);
    let input = &cx.world.input;
    if input.focus_revision.get() != focus {
        return false;
    }
    let Some((_, before)) = input.before.borrow_mut().take_if(|(id, _)| *id == node) else { return true };
    if !input.edited.take() {
        return true;
    }
    // Typing and then deleting the text counts as interaction even though
    // the final value does not warrant a change event.
    let is_changed = {
        let mut document = cx.world.document.borrow_mut();
        forms::show_feedback(&mut document, node);
        document.contains(node) && forms::value(&document, node) != before
    };
    if is_changed {
        events::fire_at(cx, node, "change", true, false);
    }
    cx.world.input.focus_revision.get() == focus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carets_move_by_characters_and_words() {
        let text = "ab e\u{301}\u{1F600} cd";
        assert_eq!(step(text, 3, true, false), 5);
        assert_eq!(step(text, 5, false, false), 3);
        assert_eq!(step(text, 5, true, false), 7);
        assert_eq!(step(text, 10, false, true), 8);
        assert_eq!(step(text, 0, true, true), 2);
        assert_eq!(step(text, 0, false, false), 0);
        assert_eq!(word_around(text, 1), (0, 2));
        assert_eq!(word_around("", 0), (0, 0));
        // These words have no spaces between them.
        let text = "a ภาษาไทยภาษาไทย";
        assert_eq!([2, 6, 9, 11].map(|at| step(text, at, true, true)), [6, 9, 13, 13]);
        assert_eq!([13, 9, 8, 6].map(|at| step(text, at, false, true)), [9, 6, 6, 2]);
        assert_eq!([2, 6, 8, 13].map(|at| word_around(text, at)), [(2, 6), (6, 9), (6, 9), (13, 16)]);
    }
}
