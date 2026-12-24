//! Text that a page keeps and shows itself, while keys and input methods change
//! it as if it was in the document: <https://w3c.github.io/edit-context/>

use super::nodes::host_of;
use super::selected;
use super::typing::{self, Input};
use crate::cssom::geometry::{DomRect, new_rect};
use crate::dom::{events, text};
use crate::embedder::{Rect, TextStep};
use crate::html::input;
use crate::webidl::Field::{Long, Str};
use crate::webidl::Member::{Attr, Field, Get, Handler, Method};
use crate::webidl::{Constructor, Cx, Interface, State, interface};
use spook_dom::{Document, Element, NodeId};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// All offsets are in UTF-16.
pub struct EditContext {
    text: RefCell<String>,
    /// As the page says, so it can go backwards or beyond the text.
    selection: Cell<(u32, u32)>,
    /// The part that an input method still changes.
    composing: Cell<Option<(u32, u32)>>,
    /// Whether the page wants to be asked for the text before it is changed.
    is_stale: Cell<bool>,
    /// The element that the user types in, or undefined.
    element: Cell<Value>,
    control: Cell<Option<Rect>>,
    selected: Cell<Option<Rect>>,
    characters: RefCell<(u32, Vec<Rect>)>,
}

impl State for EditContext {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element.get());
    }
}

impl EditContext {
    /// What is selected, from its start to its end.
    fn range(&self) -> (u32, u32) {
        self.within(self.selection.get())
    }

    fn within(&self, (from, to): (u32, u32)) -> (u32, u32) {
        let end = text::length(&self.text.borrow());
        (from.min(to).min(end), from.max(to).min(end))
    }

    fn replace(&self, (start, end): (u32, u32), new: &str) {
        let text = text::replace(&self.text.borrow(), start, end - start, new);
        self.text.replace(text);
    }

    /// Where windows of input methods belong.
    fn area(&self) -> Option<[f32; 4]> {
        let characters = self.characters.borrow();
        let at_caret = || {
            let (_, end) = self.range();
            // After the last character
            let after = |rect: &Rect| Rect { x: rect.x + rect.width, width: 0.0, ..*rect };
            let index = end.checked_sub(characters.0)? as usize;
            let before = || characters.1.get(index.checked_sub(1)?).map(after);
            characters.1.get(index).copied().or_else(before)
        };
        let rect = self.selected.get().or_else(at_caret).or(self.control.get())?;
        let sides = [rect.x, rect.y, rect.width, rect.height].map(|side| side as f32);
        sides.iter().all(|side| side.is_finite()).then_some(sides)
    }
}

/// The context that gets what the user types.
pub struct Active {
    pub host: NodeId,
    object: Value,
    state: Rc<EditContext>,
}

fn has_context(tree: &Document, node: NodeId) -> bool {
    tree.element(node).and_then(|element| element.extra.as_ref()).is_some_and(|e| e.edit_context.is_some())
}

/// The outermost element whose contents can be changed together with a node.
fn outermost(tree: &Document, node: NodeId) -> Option<NodeId> {
    let mut host = host_of(tree, node)?;
    while let Some(outer) = tree.parent(host).and_then(|parent| host_of(tree, parent)) {
        host = outer;
    }
    Some(host)
}

fn context_around(tree: &Document, node: NodeId) -> Option<NodeId> {
    outermost(tree, node).filter(|host| has_context(tree, *host))
}

fn attached(cx: &mut Cx, node: NodeId) -> Option<(Value, Rc<EditContext>)> {
    if !has_context(&cx.world.document.borrow(), node) {
        return None;
    }
    let element = cx.wrap(node).ok()?;
    let object = cx.cached_in(element, CACHED)?;
    Some((object, cx.state_of(object)?))
}

/// <https://w3c.github.io/edit-context/#determine-the-active-editcontext>
pub fn in_use(cx: &mut Cx) -> Option<Active> {
    let host = {
        let tree = cx.world.document.borrow();
        let focused = tree.interaction().focused?;
        if tree.element(focused).is_some_and(Element::is_text_control) {
            return None;
        }
        context_around(&tree, focused)?
    };
    let (object, state) = attached(cx, host)?;
    cx.hold(&[object]);
    Some(Active { host, object, state })
}

/// The one in use, if it is that of an element.
pub fn of(cx: &mut Cx, host: NodeId) -> Option<Active> {
    in_use(cx).filter(|active| active.host == host)
}

/// Whether commands have to leave a document alone, as what is selected there
/// belongs to a context.
pub fn is_around(cx: &mut Cx, document: NodeId) -> bool {
    let selection = selected(cx, document);
    let tree = cx.world.document.borrow();
    let focused = tree.interaction().focused.filter(|node| tree.owner(*node) == document);
    if focused.is_some_and(|node| tree.element(node).is_some_and(Element::is_text_control)) {
        return false;
    }
    let nodes = focused.into_iter().chain(selection.map(|(start, _)| start.0));
    nodes.into_iter().any(|node| context_around(&tree, node).is_some())
}

/// What is in a `<canvas>` cannot be selected.
pub fn is_canvas(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(|element| element.is_html("canvas"))
}

// What the user does.

impl Active {
    /// Whether this still gets what the user types.
    fn is_in_use(&self, cx: &mut Cx) -> bool {
        in_use(cx).is_some_and(|now| Rc::ptr_eq(&now.state, &self.state))
    }

    /// Lets the page bring the text up to date if it wants to.
    fn refresh(&self, cx: &mut Cx) {
        if self.state.is_stale.replace(false) {
            self.send(cx, "Event", "contextrequest", &[]);
        }
    }

    fn send(&self, cx: &mut Cx, interface: &str, name: &str, fields: &[(&'static str, Value)]) {
        let realm = cx.vm.realm_of(self.object).unwrap_or(cx.vm.current_realm());
        cx.in_realm(realm, |cx| {
            let event = events::create(cx, interface, name, [false; 3], fields);
            events::dispatch(cx, self.object, event);
        });
    }

    /// Asks the page whether something may happen. Returns whether it can be
    /// done to the text now.
    fn ask(&self, cx: &mut Cx, input: Input) -> bool {
        self.refresh(cx);
        let range = if input.kind.starts_with("insert") { self.selected(cx) } else { None };
        let is_composing = input.is_composing;
        let goes_on = typing::send(cx, self.host, "beforeinput", &Input { range, ..input });
        (goes_on || is_composing) && self.is_in_use(cx)
    }

    /// What is selected in the element, as long as that shows its contents.
    fn selected(&self, cx: &mut Cx) -> Option<(crate::dom::range::Point, crate::dom::range::Point)> {
        if is_canvas(cx, self.host) {
            return None;
        }
        let document = cx.world.document.borrow().owner(self.host);
        let selection = selected(cx, document)?;
        super::commands::is_within(cx, self.host, selection).then_some(selection)
    }

    /// Replaces a part of the text, and tells the page.
    fn change(&self, cx: &mut Cx, range: (u32, u32), new: &str, selection: (u32, u32)) {
        self.state.replace(range, new);
        self.state.selection.set(selection);
        let text = cx.vm.new_string(new);
        cx.hold(&[text]);
        let fields = [
            ("updateRangeStart", range.0.into()),
            ("updateRangeEnd", range.1.into()),
            ("text", text),
            ("selectionStart", selection.0.into()),
            ("selectionEnd", selection.1.into()),
        ];
        self.send(cx, "TextUpdateEvent", "textupdate", &fields);
    }

    /// Something that the page has to do itself, if it wants to.
    pub fn offer(&self, cx: &mut Cx, kind: &str) {
        self.ask(cx, Input { kind, ..Input::default() });
    }

    pub fn insert(&self, cx: &mut Cx, new: &str, input: Input) {
        if self.ask(cx, input) && !new.is_empty() {
            let range = self.state.range();
            let end = range.0 + text::length(new);
            self.change(cx, range, new, (end, end));
        }
    }

    /// Deletes what is selected, or as much as `step` says.
    pub fn delete(&self, cx: &mut Cx, kind: &str, step: TextStep, forward: bool) {
        // Only the page knows where its lines end.
        let is_known = !matches!(step, TextStep::LineEnd);
        if !self.ask(cx, Input { kind, ..Input::default() }) || !is_known {
            return;
        }
        let (mut start, mut end) = self.state.range();
        if start == end {
            let to = input::step(&self.state.text.borrow(), start, forward, matches!(step, TextStep::Word));
            (start, end) = (start.min(to), start.max(to));
        }
        if start != end {
            self.change(cx, (start, end), "", (start, start));
        }
    }

    pub fn select_all(&self) {
        let end = text::length(&self.state.text.borrow());
        self.state.selection.set((0, end));
    }

    fn composition_event(&self, cx: &mut Cx, name: &str, text: &str) {
        let data = cx.vm.new_string(text);
        cx.hold(&[data]);
        self.send(cx, "CompositionEvent", name, &[("data", data)]);
    }

    /// Shows text that an input method is changing. `selection` is in that text.
    /// <https://w3c.github.io/edit-context/#update-the-editcontext>
    pub fn compose(&self, cx: &mut Cx, new: &str, selection: Option<(u32, u32)>, is_final: bool) {
        let state = &self.state;
        if state.composing.get().is_none() {
            if new.is_empty() {
                return;
            }
            if is_final {
                return self.insert(cx, new, Input { kind: "insertText", data: Some(new), ..Input::default() });
            }
            self.refresh(cx);
            self.composition_event(cx, "compositionstart", new);
            if !self.is_in_use(cx) {
                return;
            }
            state.composing.set(Some(state.range()));
            cx.world.input.composing_in.set(Some(self.host));
        }
        let kind = "insertCompositionText";
        let is_allowed =
            self.ask(cx, Input { kind, data: Some(new), is_composing: true, ..Input::default() });
        // Scripts may have ended it.
        let Some(range) = state.composing.get().filter(|_| is_allowed) else { return };
        let range = state.within(range);
        let (start, end) = (range.0, range.0 + text::length(new));
        state.composing.set(Some((start, end)));
        let at = |offset: u32| (start + offset).min(end);
        let selection = selection.map_or((end, end), |(from, to)| (at(from.min(to)), at(from.max(to))));
        self.change(cx, range, new, selection);
        if state.composing.get().is_some() {
            let parts = if is_final || new.is_empty() {
                Vec::new()
            } else if selection.0 == selection.1 {
                vec![(start, end, "thin")]
            } else {
                // The part that the user chooses something for
                let (from, to) = selection;
                let mut parts = vec![(start, from, "thin"), (from, to, "thick"), (to, end, "thin")];
                parts.retain(|(from, to, _)| from != to);
                parts
            };
            self.tell_formats(cx, parts);
        }
        if state.composing.get().is_some() {
            let fields = [("rangeStart", start.into()), ("rangeEnd", end.into())];
            self.send(cx, "CharacterBoundsUpdateEvent", "characterboundsupdate", &fields);
        }
        if is_final || new.is_empty() {
            finish_composing(cx);
        }
    }

    /// How the page should underline what an input method changes.
    fn tell_formats(&self, cx: &mut Cx, parts: Vec<(u32, u32, &'static str)>) {
        let mut formats = Vec::new();
        for (start, end, thickness) in parts {
            let format = TextFormat { range: [start, end], look: ["solid", thickness] };
            let Ok(format) = cx.create("TextFormat", format) else { return };
            cx.hold(&[format]);
            formats.push(format);
        }
        let formats: Value = cx.vm.new_array(formats).into();
        cx.hold(&[formats]);
        let realm = cx.vm.realm_of(self.object).unwrap_or(cx.vm.current_realm());
        cx.in_realm(realm, |cx| {
            let event = events::create(cx, "TextFormatUpdateEvent", "textformatupdate", [false; 3], &[]);
            if let Some(state) = cx.state_of::<events::Event>(event) {
                state.set_field(FORMATS, formats);
            }
            events::dispatch(cx, self.object, event);
        });
    }
}

/// Keeps what an input method was changing.
/// <https://w3c.github.io/edit-context/#deactivate-an-editcontext>
pub fn finish_composing(cx: &mut Cx) {
    let Some(host) = cx.world.input.composing_in.take() else { return };
    let Some((object, state)) = attached(cx, host) else { return };
    cx.hold(&[object]);
    let Some(range) = state.composing.take() else { return };
    let (start, end) = state.within(range);
    let text = text::slice(&state.text.borrow(), start, end - start);
    Active { host, object, state }.composition_event(cx, "compositionend", &text);
}

/// The focus goes to another element, or to none.
pub fn focus_moves(cx: &mut Cx, new: Option<NodeId>) {
    let Some(host) = cx.world.input.composing_in.get() else { return };
    let stays = new.is_some_and(|new| context_around(&cx.world.document.borrow(), new) == Some(host));
    if !stays {
        finish_composing(cx);
    }
}

// `HTMLElement.editContext`

const CACHED: &str = "editContext";

/// Tells the engine about the context of an element, if anything is new.
fn show(cx: &Cx, node: NodeId, new: Option<spook_dom::EditContext>) {
    let mut document = cx.world.document.borrow_mut();
    let known = document.element(node).and_then(|e| e.extra.as_ref()?.edit_context.clone());
    if known != new
        && let Some(element) = document.element_mut(node)
    {
        element.extra_mut().edit_context = new;
    }
}

fn set(cx: &mut Cx) -> JsResult {
    let (node, value) = (cx.this_node()?, cx.arg(0));
    let new = if value.is_nullish() { None } else { cx.state_of::<EditContext>(value) };
    if new.is_none() && !value.is_nullish() {
        return cx.type_error("The value is not an EditContext");
    }
    let is_allowed = {
        let document = cx.world.document.borrow();
        document.element(node).is_some_and(|element| element.can_host_shadow() || element.is_html("canvas"))
    };
    if !is_allowed {
        return cx.throw("NotSupportedError", "This element cannot have an EditContext");
    }
    let is_elsewhere = |new: &Rc<EditContext>| !new.element.get().is_undefined();
    if new.as_ref().is_some_and(|new| new.element.get() == cx.this) {
        return Ok(Value::Undefined);
    }
    if new.as_ref().is_some_and(is_elsewhere) {
        return cx.throw("NotSupportedError", "The EditContext belongs to another element");
    }
    if let Some((_, old)) = attached(cx, node) {
        if cx.world.input.composing_in.get() == Some(node) {
            finish_composing(cx);
            // Scripts may have changed anything.
            if old.element.get() != cx.this {
                return Ok(Value::Undefined);
            }
            if new.as_ref().is_some_and(is_elsewhere) {
                return cx.throw("NotSupportedError", "The EditContext belongs to another element");
            }
        }
        old.element.set(Value::Undefined);
    }
    if let Some(new) = &new {
        new.element.set(cx.this);
    }
    cx.set_cached(CACHED, if new.is_some() { value } else { Value::Null });
    show(cx, node, new.map(|new| spook_dom::EditContext { area: new.area() }));
    Ok(Value::Undefined)
}

pub const ATTRIBUTE: &[crate::webidl::Member] = &[Attr(
    "editContext",
    |cx| {
        cx.this_node()?;
        Ok(cx.cached_in(cx.this, CACHED).unwrap_or(Value::Null))
    },
    set,
)];

// Interfaces.

/// Changes where something is.
fn moved(cx: &mut Cx, state: &EditContext) -> JsResult {
    if let Some(node) = cx.node_of(state.element.get()) {
        show(cx, node, Some(spook_dom::EditContext { area: state.area() }));
    }
    Ok(Value::Undefined)
}

fn rect(cx: &mut Cx, value: Value) -> JsResult<Rect> {
    let rect = if cx.is(value, "DOMRect") { cx.state_of::<DomRect>(value) } else { None };
    match rect {
        Some(rect) => Ok(rect.sides.get()),
        None => cx.type_error("The value is not a DOMRect"),
    }
}

fn number(cx: &mut Cx, options: Option<ObjectId>, name: &str) -> JsResult<u32> {
    match cx.member(options, name)? {
        Some(value) => cx.vm.to_uint32(value),
        None => Ok(0),
    }
}

/// The values of a `sequence`, which no string is.
fn values(cx: &mut Cx, value: Value) -> JsResult<Vec<Value>> {
    if value.as_object().is_none() {
        return cx.type_error("The value is not a sequence");
    }
    cx.vm.values_of(value)
}

pub const EDIT_CONTEXT: Interface = interface("EditContext")
    .extends("EventTarget")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let end = number(cx, options, "selectionEnd")?;
        let start = number(cx, options, "selectionStart")?;
        let text = cx.member_string(options, "text")?.unwrap_or_default();
        cx.construct(EditContext {
            text: RefCell::new(text),
            selection: Cell::new((start, end)),
            composing: Cell::default(),
            is_stale: Cell::default(),
            element: Cell::new(Value::Undefined),
            control: Cell::default(),
            selected: Cell::default(),
            characters: RefCell::default(),
        })
    })
    .members(&[
        Method("updateText", 3, |cx| {
            let state = cx.state::<EditContext>()?;
            let (start, end, new) = (cx.ulong(0)?, cx.ulong(1)?, cx.string(2)?);
            state.replace(state.within((start, end)), &new);
            Ok(Value::Undefined)
        }),
        Method("updateSelection", 2, |cx| {
            let state = cx.state::<EditContext>()?;
            let selection = (cx.ulong(0)?, cx.ulong(1)?);
            state.selection.set(selection);
            Ok(Value::Undefined)
        }),
        Method("updateControlBounds", 1, |cx| {
            let state = cx.state::<EditContext>()?;
            state.control.set(Some(rect(cx, cx.arg(0))?));
            moved(cx, &state)
        }),
        Method("updateSelectionBounds", 1, |cx| {
            let state = cx.state::<EditContext>()?;
            state.selected.set(Some(rect(cx, cx.arg(0))?));
            moved(cx, &state)
        }),
        Method("updateCharacterBounds", 2, |cx| {
            let state = cx.state::<EditContext>()?;
            let start = cx.ulong(0)?;
            let mut rects = Vec::new();
            for value in values(cx, cx.arg(1))? {
                rects.push(rect(cx, value)?);
            }
            state.characters.replace((start, rects));
            moved(cx, &state)
        }),
        Method("invalidate", 0, |cx| {
            cx.state::<EditContext>()?.is_stale.set(true);
            Ok(Value::Undefined)
        }),
        Method("attachedElements", 0, |cx| {
            let element = cx.state::<EditContext>()?.element.get();
            let elements = if element.is_undefined() { Vec::new() } else { vec![element] };
            Ok(cx.vm.new_array(elements).into())
        }),
        Get("text", |cx| {
            let state = cx.state::<EditContext>()?;
            let text = state.text.borrow();
            cx.new_string(&text)
        }),
        Get("selectionStart", |cx| Ok(cx.state::<EditContext>()?.selection.get().0.into())),
        Get("selectionEnd", |cx| Ok(cx.state::<EditContext>()?.selection.get().1.into())),
        Get("characterBoundsRangeStart", |cx| Ok(cx.state::<EditContext>()?.characters.borrow().0.into())),
        Method("characterBounds", 0, |cx| {
            let rects = cx.state::<EditContext>()?.characters.borrow().1.clone();
            let mut objects = Vec::new();
            for rect in rects {
                let object = new_rect(cx, rect)?;
                cx.hold(&[object]);
                objects.push(object);
            }
            Ok(cx.vm.new_array(objects).into())
        }),
        Handler("ontextupdate"),
        Handler("ontextformatupdate"),
        Handler("oncharacterboundsupdate"),
        Handler("oncompositionstart"),
        Handler("oncompositionend"),
        Handler("oncontextrequest"),
    ]);

pub const TEXT_UPDATE_EVENT: Interface = events::event(
    "TextUpdateEvent",
    &[
        Field("updateRangeStart", Long(0)),
        Field("updateRangeEnd", Long(0)),
        Field("text", Str("")),
        Field("selectionStart", Long(0)),
        Field("selectionEnd", Long(0)),
    ],
);

pub const CHARACTER_BOUNDS_UPDATE_EVENT: Interface = events::event(
    "CharacterBoundsUpdateEvent",
    &[Field("rangeStart", Long(0)), Field("rangeEnd", Long(0))],
);

struct TextFormat {
    range: [u32; 2],
    look: [&'static str; 2],
}

impl State for TextFormat {}

/// One of the words of an `enum`, the first if there is none.
fn word(
    cx: &mut Cx,
    options: Option<ObjectId>,
    name: &str,
    words: &'static [&'static str],
) -> JsResult<&'static str> {
    let Some(given) = cx.member_string(options, name)? else { return Ok(words[0]) };
    match words.iter().find(|word| **word == given) {
        Some(word) => Ok(word),
        None => cx.type_error(&format!("The option {name} has no such value")),
    }
}

pub const TEXT_FORMAT: Interface = interface("TextFormat")
    .constructor(0, |cx| {
        let options = cx.dict(0)?;
        let end = number(cx, options, "rangeEnd")?;
        let start = number(cx, options, "rangeStart")?;
        let style = word(cx, options, "underlineStyle", &["none", "solid", "dotted", "dashed", "wavy"])?;
        let thickness = word(cx, options, "underlineThickness", &["none", "thin", "thick"])?;
        cx.construct(TextFormat { range: [start, end], look: [style, thickness] })
    })
    .members(&[
        Get("rangeStart", |cx| Ok(cx.state::<TextFormat>()?.range[0].into())),
        Get("rangeEnd", |cx| Ok(cx.state::<TextFormat>()?.range[1].into())),
        Get("underlineStyle", |cx| {
            let look = cx.state::<TextFormat>()?.look;
            cx.new_string(look[0])
        }),
        Get("underlineThickness", |cx| {
            let look = cx.state::<TextFormat>()?.look;
            cx.new_string(look[1])
        }),
    ]);

/// Where an event keeps its formats, which are no attribute.
const FORMATS: &str = "formats";

pub const TEXT_FORMAT_UPDATE_EVENT: Interface = Interface {
    constructor: Constructor::New(1, |cx| {
        let options = cx.dict(1)?;
        let mut formats = Vec::new();
        if let Some(given) = cx.member(options, "textFormats")? {
            formats = values(cx, given)?;
            if formats.iter().any(|format| cx.state_of::<TextFormat>(*format).is_none()) {
                return cx.type_error("One of the formats is not a TextFormat");
            }
        }
        cx.hold(&formats);
        let event = events::construct(cx)?;
        let formats = cx.vm.new_array(formats).into();
        if let Some(event) = cx.state_of::<events::Event>(event) {
            event.set_field(FORMATS, formats);
        }
        Ok(event)
    }),
    ..events::event(
        "TextFormatUpdateEvent",
        &[Method("getTextFormats", 0, |cx| {
            let formats = cx.state::<events::Event>()?.field(FORMATS);
            let formats = if formats.is_undefined() { Vec::new() } else { cx.vm.values_of(formats)? };
            Ok(cx.vm.new_array(formats).into())
        })],
    )
};
