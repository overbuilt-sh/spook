//! What the user does in elements that can be edited, and the events for it:
//! <https://w3c.github.io/input-events/>

use super::commands::{host_around, is_within};
use super::delete::{KEEPING, PLAIN};
use super::{Editor, context, follow, selected};
use crate::dom::range::{self, LiveRange, Point};
use crate::dom::{events, text};
use crate::embedder::TextStep;
use crate::html::{clipboard, data_transfer, input};
use crate::webidl::Cx;
use spook_dom::{Element, NodeId};
use spook_js::Value;
use std::rc::Rc;

/// What the user is about to do, as events tell it.
#[derive(Default)]
pub struct Input<'a> {
    pub kind: &'a str,
    pub data: Option<&'a str>,
    /// A `DataTransfer`, or undefined.
    pub transfer: Value,
    pub is_composing: bool,
    /// What it changes, if that is not what is selected.
    pub range: Option<(Point, Point)>,
}

/// Sends `beforeinput` or `input`. Returns whether nothing canceled it.
pub fn send(cx: &mut Cx, host: NodeId, name: &str, input: &Input) -> bool {
    let Some(window) = cx.world.window_for(host) else { return true };
    cx.in_realm(window.realm, |cx| {
        let Ok(target) = cx.wrap(host) else { return true };
        let is_before = name == "beforeinput";
        let changed = input.range.filter(|_| is_before);
        let changed = changed.map_or(Value::Null, |(start, end)| range::new_static(cx, start, end));
        let data = input.data.map_or(Value::Null, |data| cx.vm.new_string(data));
        let kind = cx.vm.new_string(input.kind);
        cx.hold(&[target, changed, data, kind]);
        let view = cx.window().this.into();
        let fields = [
            ("data", data),
            ("dataTransfer", if input.transfer.is_undefined() { Value::Null } else { input.transfer }),
            ("inputType", kind),
            ("isComposing", input.is_composing.into()),
            ("view", view),
        ];
        // Input methods do not ask.
        let is_cancelable = is_before && !input.is_composing;
        let event = events::create(cx, "InputEvent", name, [true, is_cancelable, true], &fields);
        if let Some(event) = cx.state_of::<events::Event>(event) {
            event.set_field("targetRange", changed);
        }
        events::dispatch(cx, target, event)
    })
}

/// Puts the caret at the start of an element that is edited from now on, unless
/// something is selected in there.
pub fn enter(cx: &mut Cx, host: NodeId) {
    let place = {
        let tree = cx.world.document.borrow();
        let is_canvas = tree.element(host).is_some_and(|element| element.is_html("canvas"));
        if super::nodes::host_of(&tree, host) != Some(host) || is_canvas {
            return;
        }
        let is_open = |node: NodeId| {
            tree.element(node).is_some_and(|element| {
                !super::VOID.iter().any(|name| element.is_html(name))
                    && !element
                        .attr("contenteditable")
                        .is_some_and(|value| value.eq_ignore_ascii_case("false"))
            })
        };
        let is_blank = |node: &NodeId| tree.text(*node).is_some_and(|text| text.trim_ascii().is_empty());
        let mut place = (host, 0);
        while let Some((index, child)) = tree.children(place.0).enumerate().find(|(_, node)| !is_blank(node))
        {
            if let Some(text) = tree.text(child) {
                let blank = text.len() - text.trim_ascii_start().len();
                place = (child, blank as u32);
                break;
            }
            if !is_open(child) || tree.first_child(child).is_none() {
                place = (place.0, index as u32);
                break;
            }
            place = (child, 0);
        }
        place
    };
    let document = cx.world.document.borrow().owner(host);
    let is_there = selected(cx, document).is_some_and(|ends| is_within(cx, host, ends));
    if !is_there {
        range::with_selection(cx, document, |cx| _ = range::select(cx, place, place));
    }
}

/// The element that the user edits now, if any.
pub fn host_in_use(cx: &mut Cx) -> Option<NodeId> {
    let focused = cx.world.document.borrow().interaction().focused;
    let document = input::window_in_use(cx).document.get();
    let host = host_around(cx, document)?;
    let tree = cx.world.document.borrow();
    // If a frame has the focus, all of its document does.
    let is_elsewhere = focused.filter(|node| tree.owner(*node) == document).is_some_and(|node| {
        !tree.is_inclusive_descendant(host, node) && !tree.is_inclusive_descendant(node, host)
            || tree.element(node).is_some_and(Element::is_text_control)
    });
    (!is_elsewhere).then_some(host)
}

/// The same place in the texts at its ends, if there are any.
fn into_texts(cx: &Cx, (start, end): (Point, Point)) -> (Point, Point) {
    if start == end {
        return (start, end);
    }
    let tree = cx.world.document.borrow();
    let (mut from, mut to) = (start, end);
    while let Some(child) = tree.children(from.0).nth(from.1 as usize) {
        from = (child, 0);
    }
    while let Some(child) = to.1.checked_sub(1).and_then(|index| tree.children(to.0).nth(index as usize)) {
        to = (child, range::length(&tree, child));
    }
    let is_text = |(node, _): Point| tree.text(node).is_some();
    (if is_text(from) { from } else { start }, if is_text(to) { to } else { end })
}

/// Asks the page, changes the document, and tells the page.
fn edit(
    cx: &mut Cx,
    host: NodeId,
    kind: &'static str,
    input: Input,
    change: impl FnOnce(&mut Editor),
) -> bool {
    let document = cx.world.document.borrow().owner(host);
    let input = Input { kind, range: input.range.or_else(|| selected(cx, document)), ..input };
    let input = Input { range: input.range.map(|range| into_texts(cx, range)), ..input };
    if !send(cx, host, "beforeinput", &input) && !input.is_composing {
        return false;
    }
    // Scripts may have changed anything.
    let Some(host) = host_around(cx, document) else { return false };
    let Some(mut editor) = Editor::new(cx, document) else { return false };
    editor.is_typed = true;
    change(&mut editor);
    let is_changed = editor.end(kind, Some(host));
    if is_changed || input.is_composing {
        send(cx, host, "input", &input);
    }
    reveal(cx, document);
    is_changed
}

fn reveal(cx: &mut Cx, document: NodeId) {
    if let Some((_, focus)) = range::ends_of(cx, document) {
        cx.view_of(focus.0).reveal_text(focus);
    }
}

pub fn insert(cx: &mut Cx, host: NodeId, text: &str) {
    let input = Input { kind: "insertText", data: Some(text), ..Input::default() };
    if let Some(active) = context::of(cx, host) {
        return active.insert(cx, text, input);
    }
    edit(cx, host, "insertText", input, |editor| {
        editor.insert_text(text)
    });
}

pub fn insert_line(cx: &mut Cx, host: NodeId, is_paragraph: bool) {
    let is_paragraph = is_paragraph && !is_plain(cx, host);
    let kind = if is_paragraph { "insertParagraph" } else { "insertLineBreak" };
    if let Some(active) = context::of(cx, host) {
        return active.offer(cx, kind);
    }
    edit(cx, host, kind, Input::default(), |editor| {
        if is_paragraph { editor.insert_paragraph() } else { editor.insert_line_break() }
    });
}

fn is_plain(cx: &Cx, host: NodeId) -> bool {
    let tree = cx.world.document.borrow();
    let value = tree.element(host).and_then(|element| element.attr("contenteditable"));
    value.is_some_and(|value| value.eq_ignore_ascii_case("plaintext-only"))
}

/// Deletes what is selected, or as much as `step` says.
pub fn delete(cx: &mut Cx, host: NodeId, step: TextStep, forward: bool) {
    let kind = match (step, forward) {
        (TextStep::Word, true) => "deleteWordForward",
        (TextStep::Word, false) => "deleteWordBackward",
        (TextStep::LineEnd, true) => "deleteSoftLineForward",
        (TextStep::LineEnd, false) => "deleteSoftLineBackward",
        (_, true) => "deleteContentForward",
        (_, false) => "deleteContentBackward",
    };
    if let Some(active) = context::of(cx, host) {
        return active.delete(cx, kind, step, forward);
    }
    let document = cx.world.document.borrow().owner(host);
    let Some((start, end)) = selected(cx, document) else { return };
    let is_caret = start == end;
    let mut range = (start, end);
    if is_caret {
        let to = cx.view_of(start.0).text_step(start, step, forward);
        let to = to.filter(|to| is_within(cx, host, (*to, *to))).unwrap_or(start);
        range = if forward { (start, to) } else { (to, start) };
    }
    let is_letter = matches!(step, TextStep::Letter) || range.0 == range.1;
    edit(cx, host, kind, Input { range: Some(range), ..Input::default() }, |editor| {
        let is_same = editor.ends() == (start, end);
        if is_caret && !is_letter && is_same {
            editor.place(range.0, range.1);
        }
        if forward { editor.delete_forward() } else { editor.delete_backward() }
    });
}

/// Changes how text looks for the user, with one of the commands for that.
pub fn format(cx: &mut Cx, host: NodeId, command: &'static str) -> bool {
    if is_plain(cx, host) {
        return false;
    }
    let kind = match command {
        "bold" => "formatBold",
        "italic" => "formatItalic",
        _ => "formatUnderline",
    };
    if let Some(active) = context::of(cx, host) {
        active.offer(cx, kind);
        return true;
    }
    edit(cx, host, kind, Input::default(), |editor| editor.switch_look(command));
    true
}

/// Undoes the last thing that was done, or does it again.
pub fn replay(cx: &mut Cx, document: NodeId, forward: bool, mut is_typed: bool) -> bool {
    let kind = if forward { "historyRedo" } else { "historyUndo" };
    if let Some(active) = context::in_use(cx).filter(|_| is_typed) {
        let goes_on = send(cx, active.host, "beforeinput", &Input { kind, ..Input::default() });
        if !goes_on || context::in_use(cx).is_some() {
            return true;
        }
        // The page takes no part in it anymore.
        is_typed = false;
    }
    let Some(window) = cx.world.window_for(document) else { return false };
    let state = window.editing.clone();
    let Some(host) = state.history.next_host(forward) else { return false };
    let is_there = |cx: &Cx| cx.world.document.borrow().is_connected(host);
    if !is_there(cx) {
        return false;
    }
    if is_typed && !send(cx, host, "beforeinput", &Input { kind, ..Input::default() }) {
        return true;
    }
    if !is_there(cx) || !state.history.replay(cx, document, forward) {
        return false;
    }
    send(cx, host, "input", &Input { kind, ..Input::default() });
    reveal(cx, document);
    true
}

/// Selects all of what the user edits, or of the document.
pub fn select_all(cx: &mut Cx, document: NodeId) {
    let host = host_around(cx, document);
    let root = {
        let tree = cx.world.document.borrow();
        let body = crate::dom::document::body(&tree, document);
        let root = host.or(body).or_else(|| crate::dom::document::root_element(&tree, document));
        root.map(|root| (root, range::length(&tree, root)))
    };
    range::with_selection(cx, document, |cx| match root {
        Some((root, end)) => _ = range::select(cx, (root, 0), (root, end)),
        None => _ = range::clear(cx),
    });
}

// The clipboard.

/// Sends `copy`, `cut` or `paste`. Returns whether nothing canceled it.
fn clipboard_event(cx: &mut Cx, document: NodeId, name: &str, transfer: Value) -> bool {
    let target = {
        let tree = cx.world.document.borrow();
        let focused = tree.interaction().focused.filter(|node| tree.owner(*node) == document);
        let is_control = focused.is_some_and(|node| tree.element(node).is_some_and(Element::is_text_control));
        focused.filter(|_| is_control)
    };
    // The selection may be anywhere.
    let host = context::in_use(cx).map(|active| active.host).filter(|_| target.is_none());
    let host = host.filter(|host| cx.world.document.borrow().owner(*host) == document);
    let is_inside =
        |cx: &mut Cx, host| selected(cx, document).is_some_and(|ends| is_within(cx, host, ends));
    let target = target.or(host.filter(|host| !is_inside(cx, *host))).or_else(|| {
        let (start, _) = selected(cx, document)?;
        let tree = cx.world.document.borrow();
        if tree.element(start.0).is_some() { Some(start.0) } else { tree.parent_element(start.0) }
    });
    let target = target.or_else(|| crate::dom::document::body(&cx.world.document.borrow(), document));
    let Some(window) = cx.world.window_for(document) else { return true };
    cx.in_realm(window.realm, |cx| {
        let Ok(target) = cx.wrap(target.unwrap_or(document)) else { return true };
        let fields = [("clipboardData", transfer)];
        let event = events::create(cx, "ClipboardEvent", name, [true, true, true], &fields);
        events::dispatch(cx, target, event)
    })
}

/// Puts what is selected into the clipboard, or what the page wants there.
fn take(cx: &mut Cx, document: NodeId, name: &str) -> Option<bool> {
    let transfer = data_transfer::new(cx, true, &[]);
    cx.hold(&[transfer]);
    if !clipboard_event(cx, document, name, transfer) {
        let given = data_transfer::items(cx, transfer);
        data_transfer::close(cx, transfer);
        if !given.is_empty() {
            clipboard::put(cx, given);
        }
        return None;
    }
    data_transfer::close(cx, transfer);
    if name == "cut" && context::is_around(cx, document) {
        return None;
    }
    let text = input::selected_text(&cx.world);
    if let Some(text) = text {
        clipboard::put(cx, vec![("text/plain".to_owned(), text)]);
        return Some(true);
    }
    let selection = selected(cx, document).filter(|(start, end)| start != end)?;
    let window = cx.world.window_for(document)?;
    let shown = window.view.selected_text(selection.0, selection.1);
    let text = shown.filter(|text| !text.is_empty()).unwrap_or_else(|| {
        range::to_text(&cx.world.document.borrow(), &LiveRange::new(selection.0, selection.1))
    });
    let html = range::to_html(cx, selection.0, selection.1);
    let mut items = vec![("text/plain".to_owned(), text)];
    items.extend(html.map(|html| ("text/html".to_owned(), html)));
    clipboard::put(cx, items);
    Some(true)
}

pub fn copy(cx: &mut Cx, document: NodeId) -> bool {
    take(cx, document, "copy") != Some(false)
}

pub fn cut(cx: &mut Cx, document: NodeId) -> bool {
    if take(cx, document, "cut").is_none() {
        return true;
    }
    let control = cx.world.document.borrow().interaction().focused;
    let is_control = control
        .is_some_and(|node| cx.world.document.borrow().element(node).is_some_and(Element::is_text_control));
    if let Some(node) = control.filter(|_| is_control) {
        return input::type_in(cx, node, input::Typed::Cut);
    }
    let Some(host) = host_around(cx, document) else { return false };
    edit(cx, host, "deleteByCut", Input::default(), |editor| editor.delete_selection(PLAIN))
}

/// Pastes something for the user: texts by their types.
pub fn paste(cx: &mut Cx, items: &[(String, String)]) {
    let document = input::window_in_use(cx).document.get();
    let transfer = data_transfer::new(cx, false, items);
    cx.hold(&[transfer]);
    let goes_on = clipboard_event(cx, document, "paste", transfer);
    data_transfer::close(cx, transfer);
    if !goes_on {
        return;
    }
    let find = |kind: &str| items.iter().find(|(known, _)| known == kind).map(|(_, text)| text.as_str());
    let text = find("text/plain").unwrap_or_default();
    let focused = cx.world.document.borrow().interaction().focused;
    let is_control = focused
        .is_some_and(|node| cx.world.document.borrow().element(node).is_some_and(Element::is_text_control));
    if let Some(node) = focused.filter(|_| is_control) {
        input::type_in(cx, node, input::Typed::Pasted(text));
        return;
    }
    if let Some(active) = context::in_use(cx) {
        let transfer = data_transfer::new(cx, false, items);
        cx.hold(&[transfer]);
        return active.insert(cx, text, Input { kind: "insertFromPaste", transfer, ..Input::default() });
    }
    let Some(host) = host_in_use(cx) else { return };
    let markup = find("text/html").filter(|_| !is_plain(cx, host)).map(str::to_owned);
    let transfer = data_transfer::new(cx, false, items);
    cx.hold(&[transfer]);
    let input = if is_plain(cx, host) {
        Input { data: Some(text), ..Input::default() }
    } else {
        Input { transfer, ..Input::default() }
    };
    edit(cx, host, "insertFromPaste", input, |editor| match markup {
        Some(markup) => editor.paste_html(&markup),
        None => editor.paste_text(text),
    });
    data_transfer::close(cx, transfer);
}

impl Editor<'_, '_> {
    /// Only the text of some nodes, line by line.
    pub fn insert_text_of(&mut self, fragment: NodeId) {
        let mut text = String::new();
        for node in self.tree().descendants(fragment) {
            let starts_line = self.is(node, &["br"]) || self.is_paragraph_breaker(node) && !text.is_empty();
            if starts_line && !text.ends_with('\n') || self.is(node, &["br"]) {
                text.push('\n');
            }
            let is_shown =
                |node| self.parent(node).is_some_and(|p| !self.is(p, &["script", "style", "title"]));
            if self.is_text(node) && is_shown(node) {
                text.push_str(&self.text(node).replace('\n', " "));
            }
        }
        self.delete_selection(PLAIN);
        if !text.is_empty() {
            self.paste_text(&text);
        }
    }

    /// Each line of a text gets its own, as if it was typed.
    fn paste_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let is_plain = self.is_plain_text(self.ends().0.0);
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                if is_plain { self.insert_line_break() } else { self.insert_paragraph() }
            }
            if index == 0 || !line.is_empty() {
                self.insert_text(line);
            }
        }
    }
}

// Input methods.

/// Text that an input method is still changing.
pub struct Composing {
    host: NodeId,
    range: Rc<LiveRange>,
}

/// Shows text that an input method is changing. `selected` is in UTF-16.
pub fn compose(cx: &mut Cx, host: NodeId, new: &str, selection: Option<(u32, u32)>, is_final: bool) {
    let document = cx.world.document.borrow().owner(host);
    let known = cx.world.input.composing.take().filter(|known| known.host == host);
    let range = match known {
        Some(known) => known.range,
        None => {
            if new.is_empty() {
                return;
            }
            if is_final {
                return insert(cx, host, new);
            }
            let Some(before) = selected(cx, document) else { return };
            let old = range::to_text(&cx.world.document.borrow(), &LiveRange::new(before.0, before.1));
            input::composition_event(cx, host, "compositionstart", &old);
            let Some(now) = selected(cx, document).filter(|_| host_around(cx, document) == Some(host)) else {
                return;
            };
            follow(cx, now)
        }
    };
    input::composition_event(cx, host, "compositionupdate", new);
    let ends = (range.start.get(), range.end.get());
    if !is_within(cx, host, ends) {
        return;
    }
    let mut composed = ends;
    let what = Input { data: Some(new), is_composing: true, range: Some(ends), ..Input::default() };
    edit(cx, host, "insertCompositionText", what, |editor| {
        editor.place(ends.0, ends.1);
        editor.delete_selection(KEEPING);
        editor.insert_composed(new);
        composed = editor.ends();
        let (start, end) = composed;
        let at = |offset: u32| if start.0 == end.0 { (start.0, (start.1 + offset).min(end.1)) } else { end };
        let (from, to) = selection.map_or((end, end), |(from, to)| (at(from.min(to)), at(from.max(to))));
        editor.place(from, to);
    });
    let range = follow(cx, composed);
    if new.is_empty() || is_final {
        input::composition_event(cx, host, "compositionend", new);
    } else {
        cx.view_of(host).set_composing(Some(range.clone()));
        cx.world.input.composing.replace(Some(Composing { host, range }));
        return;
    }
    cx.view_of(host).set_composing(None);
}

/// Keeps what an input method was changing.
pub fn finish_composing(cx: &mut Cx) {
    let Some(Composing { host, range }) = cx.world.input.composing.take() else { return };
    cx.view_of(host).set_composing(None);
    let text = range::to_text(&cx.world.document.borrow(), &range);
    input::composition_event(cx, host, "compositionend", &text);
}

impl Editor<'_, '_> {
    /// Puts text where the caret is, and leaves the range around it.
    fn insert_composed(&mut self, new: &str) {
        if new.is_empty() {
            return;
        }
        self.insert_text(new);
        let (_, end) = self.ends();
        let length = text::length(new);
        if self.is_text(end.0) && end.1 >= length {
            self.place((end.0, end.1 - length), end);
        }
    }
}
