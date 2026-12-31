//! What the user does in elements that can be edited, and the events for it:
//! <https://w3c.github.io/input-events/>

use super::commands::{focused_control, host_around, is_within};
use super::delete::{KEEPING, PLAIN};
use super::{Editor, follow, selected};
use crate::dom::range::{self, LiveRange, Point};
use crate::dom::{events, text};
use crate::embedder::{Clip, TextStep};
use crate::fetch::blob::Blob;
use crate::html::{clipboard, data_transfer, input};
use crate::webidl::Cx;
use spook_css::{Display, WhiteSpace};
use spook_dom::{Document, Element, NodeId};
use spook_js::Value;
use std::collections::HashSet;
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
    /// Whether events tell of that range as it is, and not of the texts in it.
    pub is_exact: bool,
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

/// Sends `textInput`. Returns whether nothing canceled it.
fn send_text(cx: &mut Cx, host: NodeId, text: &str) -> bool {
    let Some(window) = cx.world.window_for(host) else { return true };
    cx.in_realm(window.realm, |cx| {
        let Ok(target) = cx.wrap(host) else { return true };
        cx.hold(&[target]);
        input::text_event(cx, target, text)
    })
}

/// Puts the caret at the start of an element that is edited from now on, unless
/// something is selected in there.
pub fn enter(cx: &mut Cx, host: NodeId) {
    let document = {
        let tree = cx.world.document.borrow();
        if super::nodes::host_of(&tree, host) != Some(host) {
            return;
        }
        tree.owner(host)
    };
    if let Some(ends) = selected(cx, document).filter(|ends| is_within(cx, host, *ends)) {
        // A toolbar can put focus back after the page has locked the
        // selected part of a draft. Keep genuine ranges, including their
        // direction, when they still reach editable content.
        let tree = cx.world.document.borrow();
        if [ends.0.0, ends.1.0]
            .iter()
            .any(|node| !tree.is_inert(*node) && super::nodes::host_of(&tree, *node).is_some())
        {
            return;
        }
    }
    let place = first_place(cx, host);
    range::with_selection(cx, document, |cx| _ = range::select(cx, place, place));
}

/// Where the caret is at first in an element that can be edited.
pub fn first_place(cx: &Cx, host: NodeId) -> Point {
    initial_caret(cx, host).unwrap_or((host, 0))
}

/// Keeps up with a place while the document changes.
pub fn keep_place(cx: &Cx, place: Point) -> Rc<LiveRange> {
    follow(cx, (place, place))
}

/// The first editable line may follow empty markup or hidden templates.
/// Only skip indentation that collapses in the text's own white-space mode.
fn initial_caret(cx: &Cx, host: NodeId) -> Option<Point> {
    let view = cx.view_of(host);
    let tree = cx.world.document.borrow();
    let end = tree.next_outside(host);
    let mut next = tree.first_child(host);
    while let Some(node) = next.filter(|node| Some(*node) != end) {
        let parent = tree.parent(node)?;
        let is_folded = tree.element(parent).is_some_and(|e| e.is_html("details"))
            && view.layout_style(parent).is_some_and(|style| style.folds_away(&tree, node));
        if is_folded || tree.has_shadow_trees() && tree.flat_parent(node).is_none() {
            next = tree.next_outside(node);
            continue;
        }
        if let Some(text) = tree.text(node) {
            let style = view.layout_style(tree.flat_parent(node)?);
            if style.as_ref().is_none_or(|s| s.visible) && !tree.is_inert(node) {
                let space = style.map_or(WhiteSpace::NORMAL, |s| s.white_space);
                let collapsed = |c| {
                    space.collapses_spaces()
                        && (matches!(c, ' ' | '\t')
                            || !space.preserves_newlines() && matches!(c, '\n' | '\r'))
                };
                let shown = text.trim_start_matches(collapsed);
                if !shown.is_empty() {
                    return Some((node, (text.len() - shown.len()) as u32));
                }
            }
        } else if let Some(element) = tree.element(node) {
            let style = view.layout_style(node);
            let hidden = style.as_ref().map_or_else(
                || element.attr("hidden").is_some(),
                |s| s.display == Display::None || s.skips_content(),
            );
            if hidden {
                next = tree.next_outside(node);
                continue;
            }
            let fixed = element.attr("contenteditable").is_some_and(|v| v.eq_ignore_ascii_case("false"));
            if fixed || element.attr("inert").is_some() {
                return Some((parent, 0));
            }
            // A button can have an editable label. A textarea's child text
            // is its default value and is never part of the surrounding line.
            let object = super::nodes::OBJECTS.contains(&element.name.as_str())
                && !element.is_html("button")
                && !super::nodes::shows_fallback(&tree, node);
            if object || super::VOID.iter().any(|name| element.is_html(name)) {
                if style.is_none_or(|s| s.visible) {
                    return Some((parent, tree.index_of(node)));
                }
                next = tree.next_outside(node);
                continue;
            }
        }
        next = tree.next_in_tree(node);
    }
    None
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

/// Joining paragraphs also removes the collapsed spaces at their facing
/// edges. Report those characters without moving the script's selection.
fn paragraph_edges(cx: &Cx, (mut start, mut end): (Point, Point)) -> (Point, Point) {
    if start == end {
        return (start, end);
    }
    let tree = cx.world.document.borrow();
    let view = cx.view_of(start.0);
    let block = |node| {
        tree.element(node).is_some()
            && view
                .layout_style(node)
                .is_some_and(|s| matches!(s.display, Display::Block | Display::FlowRoot | Display::ListItem))
    };
    let edge = |node, leading| {
        let parent = tree.parent(node)?;
        let sibling = if leading { tree.previous_sibling(node) } else { tree.next_sibling(node) };
        if !block(sibling.unwrap_or(parent)) {
            return None;
        }
        let style = view.layout_style(parent)?;
        let space = style.white_space;
        if !space.collapses_spaces() {
            return None;
        }
        let text = tree.text(node)?;
        let collapses =
            |c| matches!(c, ' ' | '\t') || !space.preserves_newlines() && matches!(c, '\r' | '\n');
        if leading {
            let bytes = text.len() - text.trim_start_matches(collapses).len();
            (bytes > 0).then_some(bytes as u32)
        } else {
            let shown = text.trim_end_matches(collapses);
            (shown.len() < text.len()).then(|| text::length(shown))
        }
    };
    // Selecting the rule by child offsets still consumes any collapsed
    // whitespace in the adjacent text nodes.
    if start.0 == end.0 {
        if start.1.checked_add(1) == Some(end.1)
            && tree.element(start.0).is_some()
            && let Some(rule) = tree.children(start.0).nth(start.1 as usize)
            && tree.element(rule).is_some_and(|e| e.is_html("hr"))
        {
            if let Some(prev) = tree.previous_sibling(rule)
                && let Some(offset) = edge(prev, false)
            {
                start = (prev, offset);
            }
            if let Some(next) = tree.next_sibling(rule)
                && let Some(offset) = edge(next, true)
            {
                end = (next, offset);
            }
        }
        return (start, end);
    }
    if let Some(offset) = edge(start.0, false) {
        start.1 = start.1.min(offset);
    }
    if let Some(offset) = edge(end.0, true) {
        end.1 = end.1.max(offset);
    }
    (start, end)
}

// Joining an empty paragraph to a nonempty one consumes its sole caret
// placeholder. Only expand the event range, never the live selection.
fn deletion_end(cx: &Cx, (start, end): (Point, Point)) -> Point {
    if end.1 != 0 || start.0 == end.0 || start.1 == 0 {
        return end;
    }
    let tree = cx.world.document.borrow();
    if let Some(left) = tree.previous_sibling(end.0)
        && tree.last_child(left) == Some(start.0)
        && tree.text(start.0).is_some_and(|s| text::length(s) == start.1)
        && let Some(br) = tree.first_child(end.0)
        && tree.last_child(end.0) == Some(br)
        && tree.element(br).is_some_and(|e| e.is_html("br"))
        && !tree.is_inert(br)
        && super::nodes::outer_host(&tree, br) == super::nodes::outer_host(&tree, start.0)
        && [left, end.0]
            .into_iter()
            .all(|node| cx.view_of(node).layout_style(node).is_some_and(|s| s.display == Display::Block))
    {
        return (end.0, 1);
    }
    end
}

/// A script's range can outlive the boxes at its ends. Resolve the target
/// for the event and again after the handler, without changing the selection
/// if the event is canceled. Never move a deletion to unrelated text.
fn edit_range(
    cx: &Cx,
    host: NodeId,
    ends: (Point, Point),
    insert: bool,
    reset_inert: bool,
) -> Option<(Point, Point)> {
    let tree = cx.world.document.borrow();
    let (start, end) = ends;
    let view = cx.view_of(host);
    let at = if tree.is_inert(start.0) || start.0 != end.0 && tree.is_inert(end.0) {
        if !insert || !reset_inert || tree.is_inert(host) || view.hidden_ancestor(host).is_some() {
            return None;
        }
        first_place(cx, host)
    } else {
        let first = view.hidden_ancestor(start.0);
        let last = if start.0 == end.0 { first } else { view.hidden_ancestor(end.0) };
        let Some(hidden) = first.or(last) else { return Some(ends) };
        if !insert || hidden == host || !tree.is_inclusive_descendant(hidden, host) {
            return None;
        }
        // A partly hidden selection must not delete the concealed text.
        if first.is_none() {
            start
        } else if last.is_none() {
            end
        } else {
            view.caret_beside(host, hidden).or_else(|| Some((tree.parent(hidden)?, tree.index_of(hidden))))?
        }
    };
    Some((at, at))
}

// A common ancestor can enclose both a locked island and an independent
// editor inside it. Ordinary nested editable spans share an outer host.
fn selection_host(cx: &Cx, (start, end): (Point, Point)) -> Option<NodeId> {
    let tree = cx.world.document.borrow();
    let host = super::nodes::outer_host(&tree, start.0)?;
    (start.0 == end.0 || super::nodes::outer_host(&tree, end.0) == Some(host)).then_some(host)
}

// An inline selection can contain only locked siblings. If deletion skips
// all of them, inserting at the start would leave an extra character beside
// the protected content. Compare equivalent text and parent boundaries.
fn only_locked(cx: &Cx, start: Point, end: Point) -> bool {
    if start == end {
        return false;
    }
    let tree = cx.world.document.borrow();
    let boundary = |(node, offset): Point, after: bool| {
        if let Some(value) = tree.text(node) {
            if offset != if after { text::length(value) } else { 0 } {
                return None;
            }
            Some((tree.parent(node)?, tree.index_of(node) + u32::from(after)))
        } else {
            Some((node, offset))
        }
    };
    let (Some((parent, from)), Some((other, to))) = (boundary(start, true), boundary(end, false)) else {
        return false;
    };
    parent == other
        && from < to
        && tree
            .children(parent)
            .skip(from as usize)
            .take((to - from) as usize)
            .all(|node| tree.is_inert(node) || super::nodes::outer_host(&tree, node).is_none())
}

/// What can be part of the lines that become one once all between two places is
/// gone, except for what is between these. An editor can have thousands of others.
fn joined(tree: &Document, (start, end): (Point, Point), is_inline: &dyn Fn(NodeId) -> bool) -> Vec<NodeId> {
    let around = |node| std::iter::once(node).chain(tree.ancestors(node));
    let Some(common) = around(start.0).find(|node| tree.is_inclusive_descendant(end.0, *node)) else {
        return Vec::new();
    };
    let branch = |node, child: u32| match node == common {
        true => tree.children(common).nth(child as usize),
        false => around(node).find(|node| tree.parent(*node) == Some(common)),
    };
    let last = branch(end.0, end.1);
    let mut found: Vec<NodeId> = branch(start.0, start.1.saturating_sub(1)).into_iter().chain(last).collect();
    // The last line can go on after that, and also after what is around it.
    let mut inner = last;
    let mut outer = Some(common);
    while let Some(parent) = outer {
        let mut next = inner.and_then(|inner| tree.next_sibling(inner));
        while let Some(node) = next.filter(|node| is_inline(*node)) {
            found.push(node);
            next = tree.next_sibling(node);
        }
        if !is_inline(parent) {
            break;
        }
        inner = Some(parent);
        outer = tree.parent(parent);
    }
    found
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
    let is_taken = matches!(kind, "deleteByCut" | "deleteByDrag");
    let clipboard = is_taken || matches!(kind, "insertFromPaste" | "insertFromDrop");
    let insert = matches!(
        kind,
        "insertText" | "insertParagraph" | "insertLineBreak" | "insertFromPaste" | "insertFromDrop"
    );
    let Some(ends) = input.range.or_else(|| selected(cx, document)) else { return false };
    let formatting = kind.starts_with("format");
    let boundary = if formatting {
        let Some(boundary) = super::commands::formatting_host(cx, document) else { return false };
        Some(boundary)
    } else if insert || kind.starts_with("delete") {
        let Some(boundary) = selection_host(cx, ends) else { return false };
        Some(boundary)
    } else {
        None
    };
    let Some(target) = edit_range(cx, host, ends, insert, true) else { return false };
    let redirected = target != ends;
    let target = if input.range.is_none() { input::visible_selection(cx, target) } else { target };
    let mut reported = if input.is_exact { target } else { into_texts(cx, target) };
    if !input.is_exact && matches!(kind, "deleteContentForward" | "deleteContentBackward") {
        reported.1 = deletion_end(cx, reported);
    }
    let reported =
        if insert || kind.starts_with("delete") { paragraph_edges(cx, reported) } else { reported };
    let input = Input { kind, range: Some(reported), ..input };
    // Lines that are joined take along what is in them.
    let joined = match kind.starts_with("delete") {
        // Where that goes is only known later.
        true if target.0 == target.1 => vec![host],
        true if target.0.0 != target.1.0 => match Editor::new(cx, document) {
            Some(editor) => joined(&editor.tree(), target, &|node| editor.is_inline(node)),
            None => Vec::new(),
        },
        _ => Vec::new(),
    };
    // Listeners can lock more, which then has to stay.
    let islands: HashSet<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_locked = |node: &NodeId| super::nodes::is_locked(&tree, *node);
        let mut found: HashSet<NodeId> =
            range::contained(&tree, &LiveRange::new(target.0, target.1)).filter(is_locked).collect();
        let inside = joined.iter().flat_map(|node| std::iter::once(*node).chain(tree.descendants(*node)));
        found.extend(inside.filter(is_locked));
        found
    };
    // A nested undo can restore a different selection in the same editor.
    // Selection-only changes can still redirect the shortcut.
    let history = |cx: &Cx| cx.world.window_for(document).map(|window| window.editing.history.revision());
    let check_history = formatting || clipboard || (kind.starts_with("delete") && !input.is_composing);
    let revision = if check_history { history(cx) } else { None };
    if !send(cx, host, "beforeinput", &input) && !input.is_composing {
        return false;
    }
    let typed = match kind {
        "insertText" => input.data,
        "insertParagraph" | "insertLineBreak" => Some("\n"),
        _ => None,
    };
    if let Some(text) = typed
        && host_in_use(cx) == Some(host)
        && !send_text(cx, host, text)
    {
        return false;
    }
    // Scripts may have changed anything.
    let original = host;
    // Moving focus to a toolbar can leave a valid DOM selection behind.
    let current = if boundary.is_some() { host_in_use(cx) } else { host_around(cx, document) };
    let Some(host) = current else { return false };
    // The clipboard transfer belongs to the host that received beforeinput.
    if clipboard && host != original {
        return false;
    }
    if check_history && history(cx) != revision {
        return false;
    }
    if formatting {
        if super::commands::formatting_host(cx, document) != boundary {
            return false;
        }
    } else if let Some(boundary) = boundary {
        let Some(live) = selected(cx, document) else { return false };
        if selection_host(cx, live) != Some(boundary) {
            return false;
        }
    }
    if input.is_composing && (host != original || !can_compose(cx, host, ends)) {
        return false;
    }
    let Some(mut editor) = Editor::new(cx, document) else { return false };
    editor.is_typed = true;
    editor.islands = Some(islands);
    if !input.is_composing {
        let selection = editor.ends();
        if is_taken && selection.0 == selection.1 {
            return false;
        }
        let reset_inert = redirected && selection == ends;
        let Some(range) = edit_range(editor.cx, host, selection, insert, reset_inert) else { return false };
        let (start, end) = input::visible_selection(editor.cx, range);
        let is_replaced = |editor: &Editor| {
            let is_element = |node: &NodeId| editor.tree().element(*node).is_some();
            editor.contained(start, end).into_iter().filter(is_element).all(|node| editor.is_in_island(node))
        };
        if kind == "insertText" && only_locked(editor.cx, start, end) && !is_replaced(&editor) {
            return false;
        }
        if (start, end) != selection {
            editor.place(start, end);
        }
    }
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
    edit(cx, host, "insertText", Input { data: Some(text), ..Input::default() }, |editor| {
        editor.insert_text(text)
    });
}

pub fn insert_line(cx: &mut Cx, host: NodeId, is_paragraph: bool) {
    let is_paragraph = is_paragraph && !is_plain(cx, host);
    let kind = if is_paragraph { "insertParagraph" } else { "insertLineBreak" };
    edit(cx, host, kind, Input::default(), |editor| {
        if is_paragraph { editor.insert_paragraph() } else { editor.insert_line_break() }
    });
}

fn is_plain(cx: &Cx, host: NodeId) -> bool {
    super::nodes::takes_only_text(&cx.world.document.borrow(), host)
}

/// Deletes what is selected, or as much as `step` says.
pub fn delete(cx: &mut Cx, host: NodeId, step: TextStep, forward: bool) {
    let document = cx.world.document.borrow().owner(host);
    let Some((start, end)) = selected(cx, document) else { return };
    let (start, end) = input::visible_selection(cx, (start, end));
    let is_caret = start == end;
    // A modifier chooses the extent only when there is no selection.
    let kind = match (if is_caret { step } else { TextStep::Letter }, forward) {
        (TextStep::Word, true) => "deleteWordForward",
        (TextStep::Word, false) => "deleteWordBackward",
        (TextStep::LineEnd, true) => "deleteSoftLineForward",
        (TextStep::LineEnd, false) => "deleteSoftLineBackward",
        (_, true) => "deleteContentForward",
        (_, false) => "deleteContentBackward",
    };
    let mut range = (start, end);
    let mut island = None;
    if is_caret {
        let mut to = cx.view_of(start.0).text_step(start, step, forward);
        if step == TextStep::Letter
            && let Some(at) = to
            && !is_plain(cx, host)
            && let Some(editor) = Editor::new(cx, document)
        {
            to = editor.edge_of_island(at.0, host, forward).or(to);
        }
        let mut to = to.filter(|to| is_within(cx, host, (*to, *to))).unwrap_or(start);
        // For a combining sequence the caret may travel farther than a
        // Backspace deletes. Tell listeners exactly which units will go.
        if step == TextStep::Letter
            && !forward
            && to.0 == start.0
            && to.1 < start.1
            && let Some(value) = cx.world.document.borrow().text(start.0)
        {
            to.1 = super::delete::backspace(value, start.1, true);
        }
        range = if forward { (start, to) } else { (to, start) };
        // The step went into a locked element, where the caret cannot be.
        if (step == TextStep::Letter || range.0 == range.1) && !is_plain(cx, host) {
            island = Editor::new(cx, document).and_then(|editor| editor.island_beside(start, forward));
            range = island.unwrap_or(range);
        }
    }
    let is_letter = matches!(step, TextStep::Letter) || range.0 == range.1;
    let uses_lists = !is_caret || matches!(step, TextStep::Letter);
    let planned = if uses_lists && !is_plain(cx, host) {
        Editor::new(cx, document).and_then(|mut editor| {
            editor.is_typed = true;
            editor.place(start, end);
            editor.plan_in_lists(forward)?.reported
        })
    } else {
        None
    };
    let is_exact = planned.or(island).is_some();
    let input = Input { range: planned.or(Some(range)), is_exact, ..Input::default() };
    edit(cx, host, kind, input, |editor| {
        // A listener may have changed the list or the selection.
        if uses_lists
            && !editor.is_plain_text(editor.ends().0.0)
            && let Some(plan) = editor.plan_in_lists(forward)
        {
            return editor.delete_in_lists(plan, forward);
        }
        let is_same = editor.ends() == (start, end);
        if is_caret && !is_letter && is_same {
            // A listener may have locked the far end of a word or line.
            if selection_host(editor.cx, range).is_none() {
                return;
            }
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
    edit(cx, host, kind, Input::default(), |editor| editor.switch_look(command));
    true
}

/// Undoes the last thing that was done, or does it again.
pub fn replay(cx: &mut Cx, document: NodeId, forward: bool, is_typed: bool) -> bool {
    let kind = if forward { "historyRedo" } else { "historyUndo" };
    let Some(window) = cx.world.window_for(document) else { return false };
    let state = window.editing.clone();
    let Some(host) = state.history.next_host(forward) else { return false };
    let boundary = |cx: &Cx| {
        let tree = cx.world.document.borrow();
        if !tree.is_connected(host) || tree.owner(host) != document || tree.is_inert(host) {
            return None;
        }
        super::nodes::outer_host(&tree, host)
    };
    let Some(original) = boundary(cx) else { return false };
    if is_typed {
        // History is document-wide. A listener can consume the pending step,
        // edit a different host, or extend the same step without changing its host.
        let revision = state.history.revision();
        // A common selection ancestor can stay editable while one endpoint
        // moves behind a read-only boundary.
        let active = |cx: &mut Cx| {
            let host = host_in_use(cx)?;
            let ends = selected(cx, document)?;
            Some((host, selection_host(cx, ends)?))
        };
        let Some(before) = active(cx) else { return false };
        if !send(cx, host, "beforeinput", &Input { kind, ..Input::default() })
            || state.history.revision() != revision
            || boundary(cx) != Some(original)
            || active(cx) != Some(before)
        {
            return true;
        }
    }
    if !state.history.replay(cx, document, forward, original) {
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
    let control = focused_control(cx, document);
    let selection = selected(cx, document);
    let target = if name != "paste"
        && range::field_selection(&cx.world, document).is_some_and(|node| !input::reachable(cx, node))
    {
        // The collapsed range before a hidden field does not select its parent.
        None
    } else if control.is_some() && (name == "paste" || selection.is_none_or(|(a, b)| a == b)) {
        control
    } else {
        selection.and_then(|(start, end)| clipboard_target(cx, document, start, end))
    };
    let target = target.or_else(|| crate::dom::document::body(&cx.world.document.borrow(), document));
    let Some(window) = cx.world.window_for(document) else { return true };
    cx.in_realm(window.realm, |cx| {
        let Ok(target) = cx.wrap(target.unwrap_or(document)) else { return true };
        let fields = [("clipboardData", transfer)];
        let event = events::create(cx, "ClipboardEvent", name, [true, true, true], &fields);
        events::dispatch(cx, target, event)
    })
}

/// A script can select a hidden subtree. Dispatch at the visible edge of
/// the selection, without moving its DOM range or copying adjacent text.
fn clipboard_target(cx: &Cx, document: NodeId, start: Point, end: Point) -> Option<NodeId> {
    let view = cx.view_of(document);
    let node = if let Some(hidden) = view.hidden_ancestor(start.0) {
        let tree = cx.world.document.borrow();
        let host = super::nodes::host_of(&tree, start.0).unwrap_or(document);
        let range = LiveRange::new(start, end);
        let visible = range::contained(&tree, &range)
            .chain(std::iter::once(end.0))
            .find(|node| tree.text(*node).is_some() && view.hidden_ancestor(*node).is_none());
        drop(tree);
        visible
            .or_else(|| view.caret_beside(host, hidden).map(|point| point.0))
            .or_else(|| cx.world.document.borrow().parent_element(hidden))?
    } else {
        start.0
    };
    let tree = cx.world.document.borrow();
    if tree.element(node).is_some() { Some(node) } else { tree.parent_element(node) }
}

/// A selection can straddle two inline elements with no visible content in
/// between. Keep the clipboard intact in that case, but allow a rich fragment
/// containing an image or other visible object with no plain-text equivalent.
fn has_content(cx: &Cx, start: Point, end: Point) -> bool {
    let tree = cx.world.document.borrow();
    let view = cx.view_of(start.0);
    let shown = |node| view.hidden_ancestor(node).is_none();
    let range = LiveRange::new(start, end);
    if start.0 == end.0 && tree.text(start.0).is_some() {
        return shown(start.0);
    }
    tree.text(start.0).is_some_and(|s| start.1 < text::length(s) && shown(start.0))
        || end.1 > 0 && tree.text(end.0).is_some() && shown(end.0)
        || range::contained(&tree, &range).any(|node| {
            (tree.text(node).is_some_and(|s| !s.is_empty()) || tree.element(node).is_some()) && shown(node)
        })
}

/// Read the selection again after dispatch: a handler may have selected
/// something else, even while the same native field still has focus.
fn take(cx: &mut Cx, document: NodeId, cut: bool) -> bool {
    if let Some(node) = focused_control(cx, document)
        && range::field_selection(&cx.world, document) == Some(node)
        && cx.world.document.borrow().element(node).is_some_and(|e| e.input_type() == "password")
    {
        return true;
    }
    let history = |cx: &Cx| cx.world.window_for(document).map(|window| window.editing.history.revision());
    let revision = cut.then(|| history(cx));
    let field = if cut { focused_control(cx, document) } else { None };
    let field_history = field.map(|node| (node, input::undo::revisions(cx, node)));
    let transfer = data_transfer::new(cx, true, &[]);
    cx.hold(&[transfer]);
    let name = if cut { "cut" } else { "copy" };
    if !clipboard_event(cx, document, name, transfer) {
        let given = data_transfer::items(cx, transfer);
        data_transfer::close(cx, transfer);
        if !given.is_empty() {
            clipboard::put(cx, given);
        }
        return true;
    }
    data_transfer::close(cx, transfer);
    // A nested history action supersedes the default cut. Do not publish
    // the restored selection or delete it. Selection-only redirects still
    // use the live range below.
    if revision.is_some_and(|before| history(cx) != before)
        || field_history.is_some_and(|(node, before)| input::undo::revisions(cx, node) != before)
    {
        return true;
    }
    if let Some(node) = focused_control(cx, document)
        && range::field_selection(&cx.world, document) == Some(node)
    {
        if !input::reachable(cx, node) || cut && input::editable_part(cx, node).is_none() {
            return true;
        }
        let Some(text) = input::selected_text(&cx.world) else { return true };
        clipboard::put(cx, vec![("text/plain".to_owned(), text)]);
        return !cut || input::type_in(cx, node, input::Typed::Cut);
    }
    let Some((start, end)) = selected(cx, document).filter(|(a, b)| a != b) else { return true };
    let host = if cut {
        let Some(host) = host_around(cx, document) else { return false };
        Some(host)
    } else {
        None
    };
    let Some(items) = items_between(cx, start, end) else { return true };
    clipboard::put(cx, items);
    let Some(host) = host else { return true };
    edit(cx, host, "deleteByCut", Input::default(), |editor| editor.delete_selection(PLAIN))
}

/// A part of a page as text and, if there is any, as markup.
fn items_between(cx: &mut Cx, start: Point, end: Point) -> Option<Vec<(String, String)>> {
    let text = range::rendered_text(cx, start, end);
    if text.is_empty() && !has_content(cx, start, end) {
        return None;
    }
    let html = range::to_html(cx, start, end);
    let Clip { text, html } = Clip::from_selection(text, html);
    let mut items = vec![("text/plain".to_owned(), text)];
    items.extend(html.map(|html| ("text/html".to_owned(), html)));
    Some(items)
}

/// What is selected in a document, from its start to its end.
pub fn selected_range(cx: &mut Cx, document: NodeId) -> Option<LiveRange> {
    selected(cx, document).map(|(start, end)| LiveRange::new(start, end))
}

/// What is dragged of a page with its selection.
pub fn selected_items(cx: &mut Cx, document: NodeId) -> Vec<(String, String)> {
    let ends = selected(cx, document).filter(|(start, end)| start != end);
    ends.and_then(|(start, end)| items_between(cx, start, end)).unwrap_or_default()
}

/// Whether the user could remove what is selected in a document.
pub fn can_remove(cx: &mut Cx, document: NodeId) -> bool {
    host_in_use(cx).is_some_and(|host| cx.world.document.borrow().owner(host) == document)
}

/// Removes what is selected in a document, as it was dragged somewhere else.
pub fn remove_dragged(cx: &mut Cx, document: NodeId) {
    if let Some(host) = host_around(cx, document) {
        edit(cx, host, "deleteByDrag", Input::default(), |editor| editor.delete_selection(PLAIN));
    }
}

pub fn copy(cx: &mut Cx, document: NodeId) -> bool {
    take(cx, document, false)
}

pub fn cut(cx: &mut Cx, document: NodeId) -> bool {
    take(cx, document, true)
}

/// Pastes something for the user: texts by their types, and files that only
/// pages know what to do with.
pub fn paste(cx: &mut Cx, items: &[(String, String)], files: &[Blob]) {
    let document = input::window_in_use(cx).document.get();
    let original = host_in_use(cx);
    let allow_html = original.is_some_and(|host| !is_plain(cx, host));
    // Text controls have no rich host and maintain their own undo stacks.
    let field = focused_control(cx, document);
    let field_history = field.map(|node| input::undo::revisions(cx, node));
    // A listener may redirect the selection, but a nested edit or undo owns
    // its new selection and redo stack. Check before sending beforeinput too.
    let history = |cx: &Cx| cx.world.window_for(document).map(|window| window.editing.history.revision());
    let revision = history(cx);
    let transfer = data_transfer::new(cx, false, items);
    cx.hold(&[transfer]);
    data_transfer::add_files(cx, transfer, files);
    let goes_on = clipboard_event(cx, document, "paste", transfer);
    data_transfer::close(cx, transfer);
    // Without any text, what is selected stays.
    if !goes_on || items.is_empty() {
        return;
    }
    // A paste listener can move the selection within the host, but must
    // not forward a second clipboard-bearing event to another editor.
    let current = host_in_use(cx);
    if current != original
        || history(cx) != revision
        || focused_control(cx, document) != field
        || field.map(|node| input::undo::revisions(cx, node)) != field_history
    {
        return;
    }
    let plain = items.iter().find(|(kind, _)| kind == "text/plain");
    let text = plain.map_or("", |(_, text)| text.as_str());
    if let Some(node) = field {
        input::type_in(cx, node, input::Typed::Pasted(text));
        return;
    }
    let Some(host) = current else { return };
    insert_items(cx, host, "insertFromPaste", items, text, allow_html);
}

/// Puts what was dragged where the caret is.
pub fn insert_dropped(cx: &mut Cx, host: NodeId, items: &[(String, String)], text: &str) {
    // Elements that can be edited may be in others.
    if let Some(host) =
        host_in_use(cx).filter(|inner| cx.world.document.borrow().is_inclusive_descendant(*inner, host))
    {
        insert_items(cx, host, "insertFromDrop", items, text, true);
    }
}

/// Inserts texts by their types: markup where that is allowed, or else `text`.
fn insert_items(
    cx: &mut Cx,
    host: NodeId,
    kind: &'static str,
    items: &[(String, String)],
    text: &str,
    allow_html: bool,
) {
    let markup = items.iter().find(|(kind, _)| kind == "text/html").map(|(_, markup)| markup.as_str());
    let markup = markup.filter(|_| allow_html && !is_plain(cx, host));
    let transfer = data_transfer::new(cx, false, items);
    cx.hold(&[transfer]);
    // Unlike that of clipboard events, this one can still be read later.
    let input = Input { transfer, ..Input::default() };
    edit(cx, host, kind, input, |editor| match markup {
        Some(markup) if !is_plain(editor.cx, host) => editor.paste_html(markup),
        _ => editor.paste_text(text),
    });
}

impl Editor<'_, '_> {
    /// Only the text of some nodes, line by line.
    pub fn insert_text_of(&mut self, fragment: NodeId) {
        const HIDDEN: &[&str] =
            &["script", "style", "title", "template", "noscript", "noframes", "noembed", "iframe"];
        let mut text = String::new();
        for node in self.tree().descendants(fragment) {
            let starts_line = self.is(node, &["br"]) || self.is_paragraph_breaker(node) && !text.is_empty();
            if starts_line && !text.ends_with('\n') || self.is(node, &["br"]) {
                text.push('\n');
            }
            if !self.is_text(node) {
                continue;
            }
            // It is in no document yet, so nothing has a style.
            let around = self.inclusive_ancestors(node);
            let is_in = |names: &[&str]| around.iter().any(|outer| self.is(*outer, names));
            if is_in(HIDDEN) {
                continue;
            }
            if is_in(&["pre", "listing", "xmp", "textarea"]) {
                text.push_str(&self.text(node));
                continue;
            }
            for letter in self.text(node).chars() {
                if !letter.is_ascii_whitespace() {
                    text.push(letter);
                } else if !text.ends_with([' ', '\n']) {
                    text.push(' ');
                }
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
        let ((node, _), _) = self.ends();
        // Pages with such styles read the lines from one text.
        let is_plain = self.is_plain_text(node) || self.breaks_in_text(node);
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

/// Marked text belongs to one editor. A handler can hide, replace or lock
/// that editor before the next update, or while the update is being sent.
fn can_compose(cx: &mut Cx, host: NodeId, ends: (Point, Point)) -> bool {
    if host_in_use(cx) != Some(host) || !is_within(cx, host, ends) {
        return false;
    }
    let tree = cx.world.document.borrow();
    [ends.0, ends.1]
        .into_iter()
        .all(|(node, at)| super::nodes::host_of(&tree, node).is_some() && at <= range::length(&tree, node))
        && edit_range(cx, host, ends, false, false).is_some()
}

fn interrupt_composing(cx: &mut Cx, host: NodeId) {
    cx.view_of(host).set_composing(None);
    input::composition_event(cx, host, "compositionend", "");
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
            if !can_compose(cx, host, before) {
                return;
            }
            let old = range::to_text(&cx.world.document.borrow(), &LiveRange::new(before.0, before.1));
            // As in text fields, nothing else happens if the page cancels it.
            if !input::composition_event(cx, host, "compositionstart", &old) {
                return;
            }
            let Some(now) = selected(cx, document).filter(|now| can_compose(cx, host, *now)) else {
                return interrupt_composing(cx, host);
            };
            let now = input::visible_selection(cx, now);
            follow(cx, now)
        }
    };
    input::composition_event(cx, host, "compositionupdate", new);
    let ends = (range.start.get(), range.end.get());
    if !can_compose(cx, host, ends) {
        return interrupt_composing(cx, host);
    }
    let mut composed = None;
    let what = Input { data: Some(new), is_composing: true, range: Some(ends), ..Input::default() };
    edit(cx, host, "insertCompositionText", what, |editor| {
        editor.place(ends.0, ends.1);
        editor.delete_selection(KEEPING);
        editor.insert_composed(new);
        let (start, end) = editor.ends();
        composed = Some(follow(editor.cx, (start, end)));
        let at = |offset: u32| if start.0 == end.0 { (start.0, (start.1 + offset).min(end.1)) } else { end };
        let (from, to) = selection.map_or((end, end), |(from, to)| (at(from.min(to)), at(from.max(to))));
        editor.place(from, to);
    });
    let Some(range) = composed else { return interrupt_composing(cx, host) };
    if new.is_empty() || is_final {
        input::composition_event(cx, host, "compositionend", new);
    } else if !can_compose(cx, host, (range.start.get(), range.end.get())) {
        return interrupt_composing(cx, host);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joining_lines_does_not_look_at_all_of_an_editor() {
        let chip = "<b contenteditable=false>@</b>";
        let many = "<p>x</p>".repeat(3000);
        for (html, chips) in [
            (format!("{many}<p>A<i id=a></i></p><p><i id=b></i>B {chip}</p>{many}{chip}"), 1),
            (format!("{many}<p>{chip}A<i id=a></i></p><i id=b></i>B {chip}{chip}{many}{chip}"), 3),
            (format!("{many}A<i id=a></i><ul><li><i id=b></i>B {chip}</li></ul>{many}{chip}"), 1),
            // The line goes on after an element that the end is in.
            (format!("{many}<u><p>A<i id=a></i></p><i id=b></i>B {chip}</u> C {chip}{many}{chip}"), 2),
        ] {
            let tree = spook_html::parse(&format!("<!doctype html>{html}"));
            let at = |id| (tree.element_by_id(tree.root(), id).unwrap(), 0);
            let is_inline = |node: NodeId| {
                let is_block = |e: &Element| ["body", "p", "ul", "li"].contains(&e.name.as_str());
                !tree.element(node).is_some_and(is_block)
            };
            let roots = joined(&tree, (at("a"), at("b")), &is_inline);
            let inside = roots.iter().flat_map(|node| std::iter::once(*node).chain(tree.descendants(*node)));
            let inside: Vec<NodeId> = inside.collect();
            assert!(inside.len() < 20, "{}", inside.len());
            let found = inside.iter().filter(|node| super::super::nodes::is_locked(&tree, **node)).count();
            assert_eq!(found, chips, "{}", html.replace(&many, "..."));
        }
    }
}
