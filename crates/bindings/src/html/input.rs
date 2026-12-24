//! What the user does with the mouse and the keyboard:
//! <https://w3c.github.io/uievents/> and <https://w3c.github.io/pointerevents/>
//!
//! The engine calls these. Each returns whether the engine should do what it
//! does by default, such as scrolling.

use super::capture::{self, Capture};
use super::overlays::{self, close_watcher};
use super::{
    access_keys, activation, choices, dates, focus, forms, gauges, pickers, signs, undo, user_activation,
};
use crate::dom::range::{self, Point};
use crate::dom::text::length;
use crate::dom::{events, mutation};
use crate::editing::typing;
use crate::embedder::{Clip, Row, TextStep, TextUnit};
use crate::fetch::blob::Blob;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::{Document, Element, Interaction, NodeId};
use spook_js::{Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

/// <https://w3c.github.io/uievents-key/>
#[derive(Clone, Debug, Default)]
pub struct Key {
    /// What the key means: a character, or a name such as "Enter".
    pub key: String,
    /// Which key it is, such as "KeyA".
    pub code: String,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

/// What is going on between events, and algorithms that must not nest.
#[derive(Default)]
pub struct Input {
    pub(super) pointer: Cell<super::pointer_lock::Pointer>,
    buttons: Cell<u16>,
    pub capture: Capture,
    /// Whether the page wants no mouse events until the mouse is released, as
    /// it handles those of the pointer.
    is_handled: Cell<bool>,
    /// The element that each button was pressed on.
    pressed: RefCell<Vec<(u8, NodeId)>>,
    /// The last click: when, where, and the how many-th in a row.
    last_click: Cell<Option<(Instant, f64, f64, u32)>>,
    /// Whether the user last chose what has the focus with the mouse. Scripts
    /// that move it on then show it no more than the mouse does, even if nothing
    /// has the focus in between.
    pub focused_by_mouse: Cell<bool>,
    /// Where the tab key goes on from while nothing has the focus:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point>
    pub start: Cell<Option<NodeId>>,
    /// The value of the focused control when it got the focus.
    before: RefCell<Option<(NodeId, String)>>,
    /// The end of a selection in a control that stays where it is.
    anchor: Cell<Option<u32>>,
    /// The word or line of a control that several clicks took, and how many. It
    /// stays selected while the mouse goes on to others.
    taken: Cell<Option<((u32, u32), u32)>>,
    /// What an input method selects in its text, for the change it makes next,
    /// and whether that is its last.
    composed: RefCell<Option<(u32, u32)>>,
    is_final: Cell<bool>,
    /// What the mouse selects in a page while its button is pressed.
    selecting: Cell<Option<Selecting>>,
    /// The document that the user selected something in.
    selected_in: Cell<Option<NodeId>>,
    /// What the user typed so far in the field of a date: the number and how many
    /// digits that has.
    pub digits: Cell<Option<(NodeId, u32, u32)>>,
    /// The control that got another value from a picker, which goes on.
    pub gave: Cell<Option<NodeId>>,
    /// What was last suggested for the control that the user types in, and the
    /// version of the document that had it.
    pub suggested: RefCell<Option<(NodeId, u64, Vec<pickers::Offer>)>>,
    /// What the user types to find an option of a `<select>`, and when.
    pub searched: RefCell<Option<(Instant, NodeId, String)>>,
    /// The slider that the mouse moves.
    pub sliding: RefCell<Option<gauges::Sliding>>,
    pub held_arrow: Cell<Option<signs::Held>>,
    steps: undo::Steps,
    /// How far along its line the caret of a control wants to be while it goes up
    /// and down, and where that brought it.
    along: Cell<Option<(NodeId, u32, f32)>>,
    /// Controls whose value the user changed.
    pub edited: RefCell<Vec<NodeId>>,
    /// The button that the space bar is pressed on.
    held: Cell<Option<NodeId>>,
    pub clicking: RefCell<Vec<NodeId>>,
    /// What the user chose for controls.
    pub files: RefCell<HashMap<NodeId, Vec<Blob>>>,
    /// Whether a link that is clicked now opens in another tab, and whether that
    /// is in front.
    pub beside: Cell<Option<bool>>,
    /// Whether what a click does now is because of the user.
    pub is_by_user: Cell<bool>,
    /// Where in a picture that submits a form the user clicked.
    pub clicked_at: Cell<[i32; 2]>,
    pub submitting: RefCell<Vec<NodeId>>,
    pub collecting: RefCell<Vec<NodeId>>,
    /// What an input method changes outside of controls.
    pub composing: RefCell<Option<typing::Composing>>,
}

impl Input {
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
    if let Some(node) = capture::settle(cx, mouse) {
        return Some(node);
    }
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
    let Some(window) = cx.world.window_for(target) else { return true };
    let [x, y] = place_of(cx, &window);
    let before = cx.world.input.pointer.get().position().filter(|_| kind.ends_with("move"));
    let moved = before.map_or([0.0; 2], |before| [mouse.x - before.0, mouse.y - before.1]);
    let mouse = Mouse { x: mouse.x - x, y: mouse.y - y, ..mouse };
    cx.in_realm(window.realm, |cx| send_here(cx, target, kind, mouse, moved, extra))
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
) -> bool {
    let is_enter = kind.ends_with("enter") || kind.ends_with("leave");
    let is_capture = kind.ends_with("capture");
    let is_pointer =
        is_capture || kind.starts_with("pointer") || matches!(kind, "click" | "auxclick" | "contextmenu");
    let Ok(object) = cx.wrap(target) else { return true };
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
        if cx.world.input.buttons.get() != 0 && kind.starts_with("pointer") {
            fields.push(("pressure", 0.5.into()));
        }
    }
    fields.extend(extra);
    let interface = match kind {
        "wheel" => "WheelEvent",
        _ if is_pointer => "PointerEvent",
        _ => "MouseEvent",
    };
    let event =
        events::create(cx, interface, kind, [!is_enter, !is_enter && !is_capture, !is_enter], &fields);
    events::dispatch(cx, object, event)
}

/// A disabled control gets no clicks and hides them from what is around it.
fn is_blocked(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    std::iter::once(node).chain(document.ancestors(node)).any(|n| document.is_disabled(n))
}

/// Finds what is under the mouse now, and tells what it left and entered.
fn hover(cx: &mut Cx, mouse: Mouse, new: Option<NodeId>) {
    let now = cx.world.document.borrow().interaction();
    let old = now.hovered;
    if old == new {
        return;
    }
    cx.world.document.borrow_mut().set_interaction(Interaction { hovered: new, ..now });
    let chain = |cx: &Cx, node: Option<NodeId>| -> Vec<NodeId> {
        let document = cx.world.document.borrow();
        let all = node.into_iter().flat_map(|n| document.flat_ancestors(n));
        all.filter(|n| document.element(*n).is_some()).collect()
    };
    let (left, entered) = (chain(cx, old), chain(cx, new));
    let related = |cx: &mut Cx, node: Option<NodeId>| {
        [("relatedTarget", node.and_then(|n| cx.wrap(n).ok()).unwrap_or(Value::Null))]
    };
    for kinds in [
        ["pointerout", "pointerleave", "pointerover", "pointerenter"],
        ["mouseout", "mouseleave", "mouseover", "mouseenter"],
    ] {
        if let Some(old) = old {
            let fields = related(cx, new);
            send(cx, old, kinds[0], mouse, &fields);
            for node in left.iter().filter(|n| !entered.contains(n)) {
                send(cx, *node, kinds[1], mouse, &fields);
            }
        }
        if let Some(new) = new {
            let fields = related(cx, old);
            send(cx, new, kinds[2], mouse, &fields);
            for node in entered.iter().rev().filter(|n| !left.contains(n)) {
                send(cx, *node, kinds[3], mouse, &fields);
            }
        }
    }
}

pub fn relative_motion(vm: &mut Vm, world: &Rc<World>, delta: (f64, f64), modifiers: Modifiers) {
    let pointer = world.input.pointer.get();
    let Some(target) = pointer.target() else { return };
    let (x, y) = pointer.position().unwrap_or_default();
    let mouse = Mouse { x, y, modifiers, ..Mouse::default() };
    let moved = [delta.0, delta.1];
    world.task(vm, |cx| {
        send_here(cx, target, "pointermove", mouse, moved, &[("button", (-1.0).into())]);
        if world.input.pointer.get().target() == Some(target) && !world.input.is_handled.get() {
            send_here(cx, target, "mousemove", mouse, moved, &[]);
        }
    });
}

fn button_target(cx: &mut Cx, mouse: Mouse) -> (Option<NodeId>, Mouse) {
    let pointer = cx.world.input.pointer.get();
    if let Some(target) = pointer.target() {
        let (x, y) = pointer.position().unwrap_or_default();
        return (Some(target), Mouse { x, y, ..mouse });
    }
    (target_of(cx, mouse), mouse)
}

pub fn mouse_moved(vm: &mut Vm, world: &Rc<World>, mouse: Mouse) {
    if world.input.pointer.get().target().is_some() {
        return;
    }
    world.task(vm, |cx| {
        let target = target_of(cx, mouse);
        hover(cx, mouse, target);
        if let Some(target) = target
            && cx.world.input.pointer.get().position() != Some((mouse.x, mouse.y))
        {
            let none = [("button", (-1.0).into())];
            send(cx, target, "pointermove", mouse, &none);
            if !cx.world.input.is_handled.get() && !is_blocked(cx, target) {
                send(cx, target, "mousemove", mouse, &[]);
            }
        }
        cx.world.input.pointer.get().update(&cx.world, mouse);
        gauges::drag(cx, mouse);
    });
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

/// `offset` is where in the text of a control the mouse is, if it is over one.
pub fn mouse_pressed(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, offset: Option<u32>) -> bool {
    world.task(vm, |cx| {
        let input = &cx.world.clone().input;
        let (target, mouse) = button_target(cx, mouse);
        if input.pointer.get().target().is_none() {
            hover(cx, mouse, target);
        }
        input.pointer.get().update(&cx.world, mouse);
        let others = input.buttons.get() & !button_bit(mouse.button);
        input.buttons.set(others | button_bit(mouse.button));
        if others == 0 {
            input.is_handled.set(false);
            input.capture.document.set(target.map(|target| cx.world.info_document(target)));
        }
        let count = match input.last_click.get() {
            Some((time, x, y, count))
                if time.elapsed() < DOUBLE_CLICK
                    && (x - mouse.x).abs() < 4.0
                    && (y - mouse.y).abs() < 4.0 =>
            {
                count + 1
            }
            _ => 1,
        };
        input.last_click.set(Some((Instant::now(), mouse.x, mouse.y, count)));
        let Some(target) = target else { return true };
        input.pressed.borrow_mut().retain(|(button, _)| *button != mouse.button);
        input.pressed.borrow_mut().push((mouse.button, target));
        if mouse.button == 0 {
            let now = cx.world.document.borrow().interaction();
            cx.world.document.borrow_mut().set_interaction(Interaction { active: Some(target), ..now });
        }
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
        // Canceling `pointerdown` also keeps the mouse events away.
        let goes_on = !input.is_handled.get()
            && !is_blocked(cx, target)
            && send(cx, target, "mousedown", mouse, &[button[0], button[1], ("detail", count.into())]);
        input.selecting.set(None);
        if goes_on && mouse.button == 0 {
            press(cx, target, mouse, count, offset);
            if offset.is_none() {
                start_selecting(cx, target, mouse, count);
            }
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

/// Moves the focus, and the caret in a text control.
fn press(cx: &mut Cx, target: NodeId, mouse: Mouse, count: u32, offset: Option<u32>) {
    let around: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.flat_ancestors(target).collect()
    };
    let new = around.into_iter().find(|n| focus::is_focusable(cx, *n));
    // A label gives the focus to its control only once it is clicked.
    let is_text = new.is_some_and(|n| is_text(cx, n));
    cx.world.input.focused_by_mouse.set(new.is_some());
    focus::set(cx, new, is_text);
    cx.world.input.start.set(new.or(Some(target)));
    if let Some(select) = new.filter(|n| super::html_name(cx, *n) == "select") {
        let Modifiers { control, meta, .. } = mouse.modifiers;
        return choices::press(cx, select, target, control || meta);
    }
    if new.is_some_and(|node| gauges::press(cx, node, mouse)) {
        return;
    }
    if let Some(node) = new.filter(|node| dates::is_dated(cx, *node)) {
        dates::press(cx, node, offset);
        if pickers::is_on_icon(cx, node, mouse) {
            pickers::open(cx, node);
        }
        return;
    }
    let (Some(node), true) = (new, is_text) else { return };
    if signs::press(cx, node, mouse) {
        return;
    }
    let text = forms::value(&cx.world.document.borrow(), node);
    let at = offset.unwrap_or(length(&text)).min(length(&text));
    let (start, end) = match count {
        1 if mouse.modifiers.shift => {
            let anchor = cx.world.input.anchor.get().unwrap_or(at);
            (anchor.min(at), anchor.max(at))
        }
        1 => (at, at),
        2 => word_around(&text, at),
        _ => line_around(&text, at),
    };
    cx.world.input.taken.set((count > 1).then_some(((start, end), count)));
    cx.world.input.steps.pause(node);
    if !(count == 1 && mouse.modifiers.shift) {
        cx.world.input.anchor.set(Some(start));
    }
    forms::select(cx, node, start, end);
    if count == 1 && !mouse.modifiers.shift {
        cx.world.input.suggested.take();
        pickers::suggest(cx, node);
    }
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
    let (is_control, is_dragged) = {
        let tree = cx.world.document.borrow();
        let any = |is_it: &dyn Fn(&Element) -> bool| {
            tree.flat_ancestors(target).filter_map(|node| tree.element(node)).any(is_it)
        };
        let is_control = |e: &Element| {
            ["button", "select", "input", "textarea", "iframe", "video", "audio"].iter().any(|n| e.is_html(n))
        };
        let is_dragged = |e: &Element| {
            (e.name == "a" && e.attr("href").is_some())
                || e.is_html("img")
                || e.is_html("canvas")
                || e.attr("draggable").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        };
        (any(&is_control), any(&is_dragged))
    };
    if is_control {
        return;
    }
    // These could be dragged somewhere, but double clicks select in them too.
    if is_dragged && count == 1 && !mouse.modifiers.shift {
        range::with_selection(cx, document, |cx| _ = range::clear(cx));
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
    // Known gap: left is the way back also where text runs the other way.
    let to = window.view.text_step(focus, step, forward).filter(|to| {
        // Text that can be changed is not left.
        let tree = cx.world.document.borrow();
        *to != focus
            && (!super::elements::is_editable(&tree, focus.0) || super::elements::is_editable(&tree, to.0))
    });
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
        let focused = cx.world.document.borrow().interaction().focused;
        let is_free = cx.world.input.held_arrow.get().is_none();
        if let Some(node) = focused.filter(|n| is_free && is_text(cx, *n)) {
            let (anchor, end) = match cx.world.input.taken.get() {
                None => (cx.world.input.anchor.get().unwrap_or(offset), offset),
                Some(((start, end), count)) => {
                    let text = forms::value(&cx.world.document.borrow(), node);
                    let around = if count == 2 { word_around } else { line_around };
                    // Between two words, the one that the mouse comes from counts.
                    if offset < start {
                        (end, around(&text, offset).0)
                    } else if offset <= end {
                        (start, end)
                    } else {
                        (start, around(&text, offset - 1).1)
                    }
                }
            };
            cx.world.input.anchor.set(Some(anchor));
            forms::select(cx, node, anchor.min(end), anchor.max(end));
            cx.view_of(node).reveal_caret(node, offset);
        }
    });
}

/// Returns whether the engine should show a menu.
pub fn mouse_released(vm: &mut Vm, world: &Rc<World>, mouse: Mouse) -> bool {
    world.task(vm, |cx| {
        let input = &cx.world.clone().input;
        let captured = capture::settle(cx, mouse);
        let under = cx.world.embedder.target_at(mouse.x, mouse.y);
        let (target, mouse) = button_target(cx, mouse);
        input.buttons.set(input.buttons.get() & !button_bit(mouse.button));
        if mouse.button == 0 {
            input.selecting.set(None);
            gauges::release(cx);
            signs::release(cx);
        }
        let count = input.last_click.get().map_or(1, |(.., count)| count);
        let which = (u32::from(mouse.button) + 1).into();
        let button = [("button", u32::from(mouse.button).into()), ("detail", count.into()), ("which", which)];
        if let Some(target) = target {
            overlays::light_dismiss(cx, target, false, |cx, node| is_outside(cx, node, mouse));
            let is_last = !input.is_pressed();
            send(cx, target, if is_last { "pointerup" } else { "pointermove" }, mouse, &button[..1]);
            if is_last {
                capture::end(cx, mouse);
            }
            if !input.is_handled.get() && !is_blocked(cx, target) {
                send(cx, target, "mouseup", mouse, &button);
            }
            if is_last && under != Some(target) {
                let under = cx.world.embedder.target_at(mouse.x, mouse.y);
                hover(cx, mouse, under);
            }
        }
        let now = cx.world.document.borrow().interaction();
        cx.world.document.borrow_mut().set_interaction(Interaction { active: None, ..now });
        let pressed = {
            let mut pressed = input.pressed.borrow_mut();
            let at = pressed.iter().position(|(b, _)| *b == mouse.button);
            at.map(|at| pressed.remove(at).1)
        };
        // A click is for what the mouse was over both times, or what captured it.
        let clicked = pressed.zip(captured.or(under)).and_then(|(a, b)| {
            let document = cx.world.document.borrow();
            if captured.is_some() {
                return Some(b).filter(|b| document.is_connected(*b));
            }
            let around: Vec<NodeId> = document.flat_ancestors(b).collect();
            document.flat_ancestors(a).find(|n| around.contains(n) && document.element(*n).is_some())
        });
        let is_menu = mouse.button == 2;
        let Some(clicked) = clicked.filter(|n| !is_blocked(cx, *n)) else { return is_menu };
        let Modifiers { shift, control, meta, .. } = mouse.modifiers;
        let is_apart = if cfg!(target_os = "macos") { meta } else { control };
        match mouse.button {
            0 => {
                input.beside.set((is_apart || shift).then_some(shift));
                send(cx, clicked, "click", mouse, &button);
                input.beside.set(None);
                if count == 2 && cx.world.document.borrow().is_connected(clicked) {
                    send(cx, clicked, "dblclick", mouse, &button);
                }
            }
            2 => {
                send(cx, clicked, "auxclick", mouse, &button);
                return send(cx, clicked, "contextmenu", mouse, &button);
            }
            _ => {
                let goes_on = send(cx, clicked, "auxclick", mouse, &button);
                let link = {
                    let document = cx.world.document.borrow();
                    let is_link = |n: &NodeId| {
                        document.element(*n).is_some_and(|e| matches!(e.name.as_str(), "a" | "area"))
                    };
                    document.flat_ancestors(clicked).find(is_link)
                };
                if let Some(link) = link.filter(|_| goes_on && mouse.button == 1) {
                    activation::follow(cx, link, Some(shift));
                }
            }
        }
        false
    })
}

/// Returns whether the page may be scrolled.
pub fn wheel_turned(vm: &mut Vm, world: &Rc<World>, mouse: Mouse, x: f64, y: f64) -> bool {
    world.task(vm, |cx| {
        let Some(target) = cx.world.embedder.target_at(mouse.x, mouse.y) else { return true };
        send(cx, target, "wheel", mouse, &[("deltaX", x.into()), ("deltaY", y.into())])
    })
}

/// The number that `keyCode` had: <https://w3c.github.io/uievents/#legacy-key-models>
fn key_code(key: &Key) -> u32 {
    let mut chars = key.key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match c {
            ';' | ':' => 186,
            '=' | '+' => 187,
            ',' | '<' => 188,
            '-' | '_' => 189,
            '.' | '>' => 190,
            '/' | '?' => 191,
            '`' | '~' => 192,
            '[' | '{' => 219,
            '\\' | '|' => 220,
            ']' | '}' => 221,
            '\'' | '"' => 222,
            _ => match key.code.strip_prefix("Digit").and_then(|d| d.chars().next()) {
                Some(digit) => digit.into(),
                None => c.to_ascii_uppercase().into(),
            },
        };
    }
    match key.key.as_str() {
        "Backspace" => 8,
        "Tab" => 9,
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
        other => other.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).map_or(0, |n| 111 + n),
    }
}

fn send_key(cx: &mut Cx, kind: &str, key: &Key) -> bool {
    let Modifiers { control, alt, meta, .. } = key.modifiers;
    if kind == "keydown" && !(control || alt || meta) {
        cx.world.input.focused_by_mouse.set(false);
    }
    let now = cx.world.document.borrow().interaction();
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
        let document = cx.window().document.get();
        if let Some(node) = target {
            if cx.world.info_document(node) == document {
                let _ = super::overlays::fullscreen::enter(cx, node);
            }
        } else {
            super::overlays::fullscreen::leave(cx, document, true);
        }
    });
}

/// Returns whether the browser may still use the key, as nothing here did.
pub fn key_pressed(vm: &mut Vm, world: &Rc<World>, key: &Key) -> bool {
    world.task(vm, |cx| {
        let window = window_in_use(cx);
        if key.key != "Escape" {
            user_activation::notify(cx, &window);
        } else if super::overlays::fullscreen::leave(cx, cx.window().document.get(), true) {
            return false;
        }
        if !send_key(cx, "keydown", key) {
            return false;
        }
        if key.key == "Escape" && close_watcher::close_requested(cx, &window) {
            return false;
        }
        let is_shortcut = key.modifiers.control || key.modifiers.meta;
        let is_character = key.key.chars().count() == 1;
        if (is_character || key.key == "Enter") && !is_shortcut && !send_key(cx, "keypress", key) {
            return false;
        }
        !act(cx, key)
    })
}

/// Selects all of the text control with the focus, or of the document.
pub fn select_all(vm: &mut Vm, world: &Rc<World>) {
    let is_mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { meta: is_mac, control: !is_mac, ..Modifiers::default() };
    let key = Key { key: "a".into(), modifiers, ..Key::default() };
    world.task(vm, |cx| _ = act(cx, &key));
}

pub fn key_released(vm: &mut Vm, world: &Rc<World>, key: &Key) {
    world.task(vm, |cx| {
        let goes_on = send_key(cx, "keyup", key);
        // The space bar presses a button when it is let go.
        let now = cx.world.document.borrow().interaction();
        let Some(held) = cx.world.input.held.take().filter(|_| key.key == " ") else { return };
        cx.world.document.borrow_mut().set_interaction(Interaction { active: None, ..now });
        if goes_on && now.focused == Some(held) {
            activation::press(cx, held);
        }
    });
}

fn presses_with_space(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).is_some_and(|e| {
        e.is_html("button")
            || e.is_html("summary")
            || (e.is_html("input")
                && matches!(
                    e.input_type(),
                    "checkbox" | "radio" | "submit" | "reset" | "button" | "image" | "file" | "color"
                ))
    })
}

/// What a key does by default. Returns whether it did anything.
fn act(cx: &mut Cx, key: &Key) -> bool {
    if access_keys::press(cx, key) {
        return true;
    }
    let is_shortcut = key.modifiers.control || key.modifiers.meta;
    if key.key == "Tab" && !is_shortcut && !key.modifiers.alt {
        let focused = cx.world.document.borrow().interaction().focused;
        if focused.is_some_and(|node| dates::advance(cx, node, key.modifiers.shift)) {
            return true;
        }
        let next = focus::next(cx, key.modifiers.shift);
        focus::set(cx, next, true);
        if let Some(next) = next {
            if is_text(cx, next) {
                forms::select(cx, next, 0, u32::MAX);
            }
            if dates::is_dated(cx, next) {
                dates::start(cx, next, key.modifiers.shift);
            }
            cx.view_of(next).reveal(next);
            if cx.view_of(next).has_caret() && !is_text(cx, next) {
                let document = cx.world.document.borrow().owner(next);
                select_text(cx, document, (next, 0), (next, 0));
            }
        }
        return true;
    }
    let focused = cx.world.document.borrow().interaction().focused;
    if let Some(node) = focused.filter(|node| is_text(cx, *node)) {
        return edit(cx, node, key);
    }
    if let Some(host) = typing::host_in_use(cx)
        && edit_host(cx, host, key)
    {
        return true;
    }
    let is_list = focused.is_some_and(|node| super::html_name(cx, node) == "select");
    if !is_list && select_with_key(cx, key) {
        return true;
    }
    if browse_with_caret(cx, focused, key) {
        return true;
    }
    let Some(node) = focused else { return false };
    if !is_shortcut
        && !key.modifiers.alt
        && (gauges::key(cx, node, &key.key) || dates::key(cx, node, &key.key))
    {
        return true;
    }
    match key.key.as_str() {
        "Enter" => {
            let is_field = {
                let document = cx.world.document.borrow();
                document.element(node).is_some_and(|e| {
                    e.is_dated() || e.is_html("input") && matches!(e.input_type(), "checkbox" | "radio")
                })
            };
            if is_field {
                submit_implicitly(cx, node);
            } else if activation::has_behavior(cx, node) {
                activation::press(cx, node);
            } else {
                return false;
            }
            true
        }
        " " if presses_with_space(cx, node) && !cx.world.document.borrow().is_disabled(node) => {
            cx.world.input.held.set(Some(node));
            let now = cx.world.document.borrow().interaction();
            cx.world.document.borrow_mut().set_interaction(Interaction { active: Some(node), ..now });
            true
        }
        letter
            if is_list && !is_shortcut && letter.chars().count() == 1 && choices::find(cx, node, letter) =>
        {
            true
        }
        " " => choices::open(cx, node),
        "ArrowDown" | "ArrowUp"
            if key.modifiers.alt && (choices::open(cx, node) || pickers::open(cx, node)) =>
        {
            true
        }
        "ArrowDown" | "ArrowRight" => move_choice(cx, node, 1),
        "ArrowUp" | "ArrowLeft" => move_choice(cx, node, -1),
        "PageDown" if is_list => move_choice(cx, node, 10),
        "PageUp" if is_list => move_choice(cx, node, -10),
        "End" if is_list => move_choice(cx, node, isize::MAX),
        "Home" if is_list => move_choice(cx, node, isize::MIN),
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
        character if character.chars().count() == 1 && !control && !meta => {
            typing::insert(cx, host, character);
        }
        _ => return false,
    }
    true
}

/// Moves the caret, or leaves it at one end of what was selected.
fn move_caret(cx: &mut Cx, document: NodeId, host: NodeId, key: &Key) -> bool {
    let Some((anchor, focus)) = range::ends_of(cx, document) else { return false };
    let Some((step, forward)) = step_of(key) else { return false };
    if anchor != focus && step == TextStep::Letter {
        let is_reversed = range::compare(&cx.world.document.borrow(), anchor, focus).is_gt();
        let to = if forward == is_reversed { anchor } else { focus };
        select_text(cx, document, to, to);
        return true;
    }
    let view = cx.view_of(host);
    let to = view.text_step(focus, step, forward);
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

/// Arrow keys go through the options of a list or a group of radio buttons.
fn move_choice(cx: &mut Cx, node: NodeId, by: isize) -> bool {
    let name = super::html_name(cx, node);
    if name == "select" {
        let (options, current) = {
            let document = cx.world.document.borrow();
            let options: Vec<NodeId> =
                document.options(node).into_iter().filter(|n| !document.is_disabled(*n)).collect();
            let current = document.selected_options(node).first().copied();
            let at = current.and_then(|c| options.iter().position(|n| *n == c));
            (options, at)
        };
        let next = current.map_or(0, |at| at.saturating_add_signed(by)).min(options.len().saturating_sub(1));
        if let Some(next) = options.get(next).copied().filter(|_| current != Some(next)) {
            choices::choose(cx, node, next, false);
            cx.view_of(next).reveal(next);
        }
        return true;
    }
    let is_radio = mutation::attr(cx, node, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"));
    if name != "input" || !is_radio {
        return false;
    }
    let mut group = {
        let document = cx.world.document.borrow();
        let mut group = forms::radio_group(&document, node);
        group.push(node);
        group.sort_by(|a, b| document.compare(*a, *b));
        group
    };
    group.retain(|n| focus::is_focusable(cx, *n));
    if let Some(at) = group.iter().position(|n| *n == node) {
        let next = (at as isize + by).rem_euclid(group.len() as isize) as usize;
        focus::set(cx, Some(group[next]), true);
        activation::press(cx, group[next]);
    }
    true
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission>
fn submit_implicitly(cx: &mut Cx, node: NodeId) {
    let (form, button, fields) = {
        let document = cx.world.document.borrow();
        let Some(form) = forms::owner(&document, node) else { return };
        let controls = forms::listed_with_images(&document, form);
        let button = controls.iter().copied().find(|n| forms::is_submit_button(&document, *n));
        let is_field =
            |n: &&NodeId| document.element(**n).is_some_and(|e| e.is_html("input") && e.is_text_control());
        (form, button, controls.iter().filter(is_field).count())
    };
    match button {
        Some(button) => activation::press(cx, button),
        None if fields <= 1 => forms::try_submit(cx, form, None),
        None => {}
    }
}

// Editing text.

fn word_around(text: &str, at: u32) -> (u32, u32) {
    let units: Vec<char> = text.chars().flat_map(|c| std::iter::repeat_n(c, c.len_utf16())).collect();
    let at = (at as usize).min(units.len().saturating_sub(1));
    let Some(here) = units.get(at) else { return (0, 0) };
    let kind = |c: &char| (c.is_alphanumeric() || *c == '_', c.is_whitespace());
    let same = |c: &&char| kind(c) == kind(here);
    let start = at - units[..at].iter().rev().take_while(same).count();
    let end = at + units[at..].iter().take_while(same).count();
    (start as u32, end as u32)
}

/// The line around a place, with its end.
fn line_around(text: &str, at: u32) -> (u32, u32) {
    let at = crate::dom::text::byte(text, at);
    let start = text[..at].rfind('\n').map_or(0, |before| before + 1);
    let end = text[at..].find('\n').map_or(text.len(), |after| at + after + 1);
    (length(&text[..start]), length(&text[..end]))
}

/// Marks that belong to the character before them.
fn is_mark(c: char) -> bool {
    matches!(u32::from(c), 0x300..=0x36F | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0x200D)
}

/// The next place a caret can be, or the end of the next word.
pub fn step(text: &str, at: u32, forward: bool, word: bool) -> u32 {
    let (before, after) = text.split_at(crate::dom::text::byte(text, at));
    let chars: Vec<char> = if forward { after.chars().collect() } else { before.chars().rev().collect() };
    let is_word = |c: &&char| c.is_alphanumeric() || **c == '_';
    let count = if word {
        let gap = chars.iter().take_while(|c| !is_word(c)).count();
        gap + chars[gap..].iter().take_while(is_word).count()
    } else if forward {
        1 + chars.iter().skip(1).take_while(|c| is_mark(**c)).count()
    } else {
        1 + chars.iter().take_while(|c| is_mark(**c)).count()
    };
    let length: u32 = chars.iter().take(count).map(|c| c.len_utf16() as u32).sum();
    if forward { at + length } else { at - length }
}

fn is_number(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    document.element(node).is_some_and(|e| e.is_html("input") && e.input_type() == "number")
}

/// Counts up or down in a field for a number. Returns whether it is one.
fn step_number(cx: &mut Cx, node: NodeId, key: &Key) -> bool {
    let Modifiers { shift, control, alt, meta } = key.modifiers;
    if !is_number(cx, node) || shift || control || alt || meta {
        return false;
    }
    if forms::step_by(cx, node, if key.key == "ArrowUp" { 1.0 } else { -1.0 }) == Some(true) {
        activation::fire_input(cx, node);
        forms::changed(cx, node);
        remember(cx);
    }
    true
}

/// What keys with Control do in all text on a Mac.
fn mac_key(key: &Key) -> Option<Key> {
    let Modifiers { shift, control: true, alt: false, meta: false } = key.modifiers else { return None };
    let (name, meta) = match key.key.to_ascii_lowercase().as_str() {
        "a" => ("ArrowLeft", true),
        "e" => ("ArrowRight", true),
        "k" => ("Delete", true),
        "b" => ("ArrowLeft", false),
        "f" => ("ArrowRight", false),
        "p" => ("ArrowUp", false),
        "n" => ("ArrowDown", false),
        "d" => ("Delete", false),
        "h" => ("Backspace", false),
        _ => return None,
    };
    let modifiers = Modifiers { shift, meta, ..Modifiers::default() };
    Some(Key { key: name.into(), modifiers, ..key.clone() })
}

/// Undoes what the user did in a text control, or does it again. Returns whether
/// there was something.
pub fn replay(cx: &mut Cx, node: NodeId, forward: bool) -> bool {
    if !can_replay(cx, node, forward) {
        return false;
    }
    let kind = if forward { "historyRedo" } else { "historyUndo" };
    if !tell(cx, node, "beforeinput", kind, None) {
        return true;
    }
    let value = forms::value(&cx.world.document.borrow(), node);
    let Some((text, selection)) = cx.world.input.steps.go(node, &value, forward) else { return true };
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        let extra = element.extra_mut();
        (extra.value, extra.is_typed) = (Some(text), true);
        (extra.selection, extra.composing) = (selection, None);
    }
    cx.world.input.anchor.set(Some(selection.0));
    tell(cx, node, "input", kind, None);
    reveal(cx, node);
    pickers::suggest(cx, node);
    true
}

pub fn can_replay(cx: &Cx, node: NodeId, forward: bool) -> bool {
    let document = cx.world.document.borrow();
    let is_fixed = document.element(node).is_none_or(|e| e.attr("readonly").is_some());
    !is_fixed
        && !document.is_disabled(node)
        && cx.world.input.steps.has(node, &forms::value(&document, node), forward)
}

/// What a key does in a text control.
fn edit(cx: &mut Cx, node: NodeId, key: &Key) -> bool {
    let is_mac = cfg!(target_os = "macos");
    if let Some(key) = mac_key(key).filter(|_| is_mac) {
        return edit(cx, node, &key);
    }
    let (text, (start, end), is_area, readonly) = {
        let document = cx.world.document.borrow();
        let Some(element) = document.element(node) else { return false };
        let selection = element.extra.as_ref().map_or((0, 0), |e| e.selection);
        let text = forms::value(&document, node);
        let limit = length(&text);
        let selection = (selection.0.min(limit), selection.1.min(limit));
        (text, selection, element.name == "textarea", element.attr("readonly").is_some())
    };
    if !readonly && matches!(key.key.as_str(), "ArrowUp" | "ArrowDown") {
        let opens = key.modifiers.alt || key.key == "ArrowDown" && !is_number(cx, node);
        if opens && pickers::open(cx, node) || step_number(cx, node, key) {
            return true;
        }
    }
    let anchor = cx.world.input.anchor.get().filter(|a| *a == start || *a == end).unwrap_or(start);
    let caret = if anchor == start { end } else { start };
    let modifiers = key.modifiers;
    let is_command = modifiers.meta || modifiers.control;
    let by_word = modifiers.alt || modifiers.control;
    let undoes = if is_mac { modifiers.meta } else { modifiers.control };
    if undoes && !modifiers.alt && matches!(key.key.as_str(), "z" | "Z" | "y" | "Y") {
        let again = modifiers.shift || key.key.eq_ignore_ascii_case("y");
        return replay(cx, node, again);
    }
    // Lines as they are seen, which can be shorter than those of the text.
    let along = cx.world.input.along.take().filter(|(of, at, _)| (*of, *at) == (node, caret));
    let view = cx.view_of(node);
    let row = |to: Row| view.control_step(node, caret, to, along.map(|(.., along)| along));
    let line_start = |at: u32| {
        let offset = crate::dom::text::byte(&text, at);
        text[..offset].rfind('\n').map_or(0, |n| length(&text[..=n]))
    };
    let line_end = |at: u32| {
        let offset = crate::dom::text::byte(&text, at);
        text[offset..].find('\n').map_or(length(&text), |n| at + length(&text[offset..offset + n]))
    };
    let collapse = start != end && !modifiers.shift && !is_command;
    let target = match key.key.as_str() {
        "ArrowLeft" if modifiers.meta => {
            Some(row(Row::Start).map_or_else(|| line_start(caret), |(at, _)| at))
        }
        "ArrowRight" if modifiers.meta => Some(row(Row::End).map_or_else(|| line_end(caret), |(at, _)| at)),
        "ArrowLeft" if collapse => Some(start),
        "ArrowRight" if collapse => Some(end),
        "ArrowLeft" => Some(step(&text, caret, false, by_word)),
        "ArrowRight" => Some(step(&text, caret, true, by_word)),
        "Home" => Some(row(Row::Start).map_or_else(|| line_start(caret), |(at, _)| at)),
        "End" => Some(row(Row::End).map_or_else(|| line_end(caret), |(at, _)| at)),
        "ArrowUp" if !is_area || modifiers.meta => Some(0),
        "ArrowDown" if !is_area || modifiers.meta => Some(length(&text)),
        "ArrowUp" | "ArrowDown"
            if let Some((at, along)) = row(if key.key == "ArrowUp" { Row::Above } else { Row::Below }) =>
        {
            cx.world.input.along.set(Some((node, at, along)));
            Some(at)
        }
        "ArrowUp" => {
            let from = line_start(caret);
            Some(if from == 0 { 0 } else { (line_start(from - 1) + caret - from).min(from - 1) })
        }
        "ArrowDown" => {
            let (from, to) = (line_start(caret), line_end(caret));
            Some(if to == length(&text) { to } else { (to + 1 + caret - from).min(line_end(to + 1)) })
        }
        _ => None,
    };
    if let Some(at) = target {
        let anchor = if modifiers.shift { anchor } else { at };
        cx.world.input.anchor.set(Some(anchor));
        cx.world.input.steps.pause(node);
        forms::select(cx, node, anchor.min(at), anchor.max(at));
        cx.view_of(node).reveal_caret(node, at);
        return true;
    }
    if is_command && key.key.eq_ignore_ascii_case("a") {
        cx.world.input.anchor.set(Some(0));
        forms::select(cx, node, 0, u32::MAX);
        return true;
    }
    match key.key.as_str() {
        "Enter" if !is_area => {
            commit(cx);
            remember(cx);
            submit_implicitly(cx, node);
            true
        }
        _ if readonly => false,
        "Backspace" | "Delete" => {
            let forward = key.key == "Delete";
            let (from, to) = if start != end {
                (start, end)
            } else if modifiers.meta && !forward {
                let from = line_start(start);
                // Another time, it takes the end of the line before.
                (if from == start { step(&text, start, false, false) } else { from }, start)
            } else if modifiers.meta {
                let to = line_end(start);
                (start, if to == start { step(&text, start, true, false) } else { to })
            } else {
                let other = step(&text, start, forward, by_word);
                (start.min(other), start.max(other))
            };
            let kind = match (forward, by_word) {
                _ if start != end => "deleteContentBackward",
                (true, _) if modifiers.meta => "deleteSoftLineForward",
                (false, _) if modifiers.meta => "deleteSoftLineBackward",
                (true, true) => "deleteWordForward",
                (true, false) => "deleteContentForward",
                (false, true) => "deleteWordBackward",
                (false, false) => "deleteContentBackward",
            };
            if from != to {
                change(cx, node, (from, to), "", kind);
            }
            true
        }
        "Enter" => {
            change(cx, node, (start, end), "\n", "insertLineBreak");
            true
        }
        character if character.chars().count() == 1 && !is_command => {
            change(cx, node, (start, end), character, "insertText");
            true
        }
        _ => false,
    }
}

/// What is done to a control, as if the user typed it.
pub enum Typed<'a> {
    Text(&'a str),
    Pasted(&'a str),
    Cut,
    Backward,
    Forward,
}

/// Changes a text control where its caret is. Returns whether that is allowed.
pub fn type_in(cx: &mut Cx, node: NodeId, typed: Typed) -> bool {
    let selection = {
        let document = cx.world.document.borrow();
        let element = document.element(node).filter(|e| e.is_text_control() && e.attr("readonly").is_none());
        element
            .filter(|_| !document.is_disabled(node))
            .map(|e| e.extra.as_ref().map_or((0, 0), |e| e.selection))
    };
    let Some(selection) = selection else { return false };
    match typed {
        Typed::Text(text) => change(cx, node, selection, text, "insertText"),
        Typed::Pasted(text) => change(cx, node, selection, text, "insertFromPaste"),
        Typed::Cut if selection.0 == selection.1 => {}
        Typed::Cut => change(cx, node, selection, "", "deleteByCut"),
        Typed::Backward | Typed::Forward => {
            let is_forward = matches!(typed, Typed::Forward);
            let key = Key { key: if is_forward { "Delete" } else { "Backspace" }.into(), ..Key::default() };
            return edit(cx, node, &key);
        }
    }
    true
}

/// Pastes something where the caret is.
pub fn paste(vm: &mut Vm, world: &Rc<World>, clip: &Clip) {
    let mut items = vec![("text/plain".to_owned(), clip.text.clone())];
    items.extend(clip.html.iter().map(|html| ("text/html".to_owned(), html.clone())));
    world.task(vm, |cx| typing::paste(cx, &items));
}

/// Copies what is selected into the clipboard, and removes it if it is `cut`.
pub fn copy(vm: &mut Vm, world: &Rc<World>, cut: bool) {
    world.task(vm, |cx| {
        let document = window_in_use(cx).document.get();
        if cut { typing::cut(cx, document) } else { typing::copy(cx, document) }
    });
}

/// Shows text that an input method is still changing, and which part of it is
/// selected, in bytes. `is_final` ends that with this text. Nothing is left of
/// what is empty.
pub fn compose(vm: &mut Vm, world: &Rc<World>, text: &str, selected: Option<(usize, usize)>, is_final: bool) {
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
        let Some((mut range, is_composing)) = editable_part(cx, node) else { return };
        if !is_composing {
            if text.is_empty() {
                return;
            }
            if is_final {
                return change(cx, node, range, text, "insertText");
            }
            let before = selected_text(&cx.world).unwrap_or_default();
            composition_event(cx, node, "compositionstart", &before);
            // Scripts may have changed something.
            match editable_part(cx, node) {
                Some((now, _)) if cx.world.document.borrow().interaction().focused == Some(node) => {
                    range = now
                }
                _ => return,
            }
        }
        composition_event(cx, node, "compositionupdate", text);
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

/// The part of a control's text that an input method changes, or what is
/// selected if none does that yet. Nothing if the user cannot change the text.
fn editable_part(cx: &Cx, node: NodeId) -> Option<((u32, u32), bool)> {
    let document = cx.world.document.borrow();
    let element = document.element(node)?;
    if !element.is_text_control() || element.attr("readonly").is_some() || document.is_disabled(node) {
        return None;
    }
    let extra = element.extra.as_ref();
    let composing = extra.and_then(|extra| extra.composing);
    Some((composing.or(extra.map(|extra| extra.selection)).unwrap_or_default(), composing.is_some()))
}

pub fn composition_event(cx: &mut Cx, node: NodeId, name: &str, text: &str) {
    let Ok(target) = cx.wrap(node) else { return };
    let view = cx.window().this.into();
    let fields = [("data", cx.vm.new_string(text)), ("view", view)];
    let is_cancelable = name != "compositionend";
    let event = events::create(cx, "CompositionEvent", name, [true, is_cancelable, true], &fields);
    events::dispatch(cx, target, event);
}

fn end_composing(cx: &mut Cx, node: NodeId) {
    let text = {
        let mut document = cx.world.document.borrow_mut();
        let is_composing =
            document.element(node).is_some_and(|e| e.extra.as_ref().is_some_and(|e| e.composing.is_some()));
        if !is_composing {
            return;
        }
        let text = forms::value(&document, node);
        let part = document.element_mut(node).and_then(|element| element.extra_mut().composing.take());
        let (start, end) = part.unwrap_or_default();
        crate::dom::text::slice(&text, start, end.saturating_sub(start))
    };
    composition_event(cx, node, "compositionend", &text);
}

/// The kind of change that input methods make.
const COMPOSED: &str = "insertCompositionText";

/// The selected text of the focused control, for copying.
pub fn selected_text(world: &World) -> Option<String> {
    let document = world.document.borrow();
    let node = document.interaction().focused?;
    let element = document.element(node).filter(|e| e.is_text_control() && e.input_type() != "password")?;
    let text = forms::value(&document, node);
    let (start, end) = forms::selected_bytes(&text, element.extra.as_ref()?.selection);
    text.get(start..end).filter(|t| !t.is_empty()).map(str::to_owned)
}

/// Empties a control for the user.
pub fn clear(cx: &mut Cx, node: NodeId) {
    let end = length(&forms::value(&cx.world.document.borrow(), node));
    change(cx, node, (0, end), "", "deleteContentBackward");
}

/// Replaces a part of a control's value for the user.
fn change(cx: &mut Cx, node: NodeId, (start, end): (u32, u32), new: &str, kind: &str) {
    let is_composing = kind == COMPOSED;
    let data = Some(new).filter(|new| (!new.is_empty() || is_composing) && *new != "\n");
    if !tell(cx, node, "beforeinput", kind, data) && !is_composing {
        return;
    }
    {
        let mut document = cx.world.document.borrow_mut();
        let old = forms::value(&document, node);
        let Some(element) = document.element_mut(node) else { return };
        // Letters that become one in the end may take more room until then.
        let is_limited = !is_composing || cx.world.input.is_final.get();
        let limit = element.attr("maxlength").filter(|_| is_limited).and_then(super::reflect::parse_integer);
        let mut new =
            if element.name == "input" { new.replace(['\n', '\r'], "") } else { new.replace("\r\n", "\n") };
        if let Some(limit) = limit.and_then(|l| u32::try_from(l).ok()) {
            let room = limit.saturating_sub(length(&old) - (end - start).min(length(&old)));
            new = crate::dom::text::slice(&new, 0, room);
        }
        let caret = start + length(&new);
        let text = crate::dom::text::replace(&old, start, end - start, &new);
        let extra = element.extra_mut();
        let replaced = crate::dom::text::slice(&old, start, end - start);
        let part = (start, &*replaced, &*new);
        cx.world.input.steps.add(node, kind, part, extra.selection, (&old, &text));
        extra.value = Some(text);
        extra.is_typed = true;
        extra.selection = (caret, caret);
        extra.composing = is_composing.then_some((start, caret));
        if let Some((from, to)) = cx.world.input.composed.take().filter(|_| is_composing) {
            let within = |at: u32| (start + at).min(caret);
            extra.selection = (within(from.min(to)), within(from.max(to)));
        }
        cx.world.input.anchor.set(Some(extra.selection.0));
    }
    let mut edited = cx.world.input.edited.borrow_mut();
    if !edited.contains(&node) {
        edited.push(node);
    }
    drop(edited);
    tell(cx, node, "input", kind, data);
    reveal(cx, node);
    pickers::suggest(cx, node);
}

/// Scrolls until the end of what is selected in a text control is seen.
fn reveal(cx: &Cx, node: NodeId) {
    let selection = {
        let document = cx.world.document.borrow();
        document.element(node).and_then(|element| Some(element.extra.as_ref()?.selection))
    };
    if let Some((_, end)) = selection {
        cx.view_of(node).reveal_caret(node, end);
    }
}

/// Says that the user changes a text control. Returns whether scripts let that
/// happen.
fn tell(cx: &mut Cx, node: NodeId, name: &str, kind: &str, data: Option<&str>) -> bool {
    let Ok(target) = cx.wrap(node) else { return false };
    let is_composing = kind == COMPOSED;
    let data = data.map_or(Value::Null, |data| cx.vm.new_string(data));
    let view = cx.window().this.into();
    let kind = cx.vm.new_string(kind);
    let fields = [("data", data), ("inputType", kind), ("isComposing", is_composing.into()), ("view", view)];
    let is_cancelable = name == "beforeinput" && !is_composing;
    let event = events::create(cx, "InputEvent", name, [true, is_cancelable, true], &fields);
    events::dispatch(cx, target, event)
}

/// Remembers the value of the control that has the focus now.
pub fn remember(cx: &Cx) {
    let document = cx.world.document.borrow();
    let focused = document.interaction().focused;
    let text = focused.filter(|n| document.element(*n).is_some_and(Element::is_text_control));
    *cx.world.input.before.borrow_mut() = text.map(|n| (n, forms::value(&document, n)));
    cx.world.input.anchor.set(None);
}

/// Sends a `change` event if the user changed the control that had the focus.
pub fn commit(cx: &mut Cx) {
    let Some((node, before)) = cx.world.input.before.take() else { return };
    end_composing(cx, node);
    let is_changed = {
        let document = cx.world.document.borrow();
        document.contains(node) && forms::value(&document, node) != before
    };
    if is_changed && cx.world.input.edited.borrow().contains(&node) {
        forms::changed(cx, node);
    }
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
        assert_eq!(line_around("ab\ncd\n\ne", 4), (3, 6));
        assert_eq!(line_around("ab\ncd\n\ne", 6), (6, 7));
        assert_eq!(line_around("ab", 2), (0, 2));
    }

    #[test]
    fn control_moves_in_text_on_macs() {
        let control = Modifiers { control: true, shift: true, ..Modifiers::default() };
        let key = |name: &str, modifiers| Key { key: name.into(), modifiers, ..Key::default() };
        let start = Modifiers { meta: true, shift: true, ..Modifiers::default() };
        assert_eq!(
            mac_key(&key("a", control)).map(|k| (k.key, k.modifiers)),
            Some(("ArrowLeft".into(), start))
        );
        assert!(mac_key(&key("c", control)).is_none());
        assert!(mac_key(&key("a", Modifiers { meta: true, ..control })).is_none());
    }
}
