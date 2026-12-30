//! `<selectedcontent>` shows what is in the chosen option of its `<select>`:
//! <https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element>
//!
//! The tree notes which selects chose something else. Here is when their copies
//! follow: at once after a script or the user chose, after everything of an
//! insertion is in place, and in a microtask after a removal or a move.

use super::{custom_elements, html_name, script};
use crate::dom::mutation;
use crate::streams::queue_microtask;
use crate::webidl::Cx;
use spook_dom::forms::select::{mirror, multiple};
use spook_dom::{Document, Namespace, NodeData, NodeId};
use spook_html::ChoiceChange;

pub fn is_used(cx: &Cx) -> bool {
    cx.world.document.borrow().has_selectedcontent()
}

fn take(cx: &Cx) -> Vec<NodeId> {
    cx.world.document.borrow_mut().take_changed_selects()
}

fn is_multiple(cx: &Cx, select: NodeId) -> bool {
    multiple(&cx.world.document.borrow(), select)
}

/// Updates everything that a changed choice shows in.
pub fn settle(cx: &mut Cx) {
    if is_used(cx) {
        take(cx).into_iter().for_each(|select| update(cx, select));
    }
}

/// Options that are put together outside of a document update nothing.
pub fn discard(cx: &Cx) {
    take(cx);
}

/// Nodes left their parent.
pub fn removed(cx: &mut Cx) {
    if is_used(cx) {
        take(cx).into_iter().for_each(|select| queue(cx, select));
    }
}

/// The insertion steps of nodes that are in a document now. [`connected`]
/// follows for each of them, which can be after scripts among them ran.
pub fn inserted(cx: &mut Cx, nodes: &[NodeId]) {
    if !is_used(cx) {
        return;
    }
    let mut selects = take(cx);
    {
        let document = cx.world.document.borrow();
        let is_one = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("selectedcontent"));
        selects.extend(nodes.iter().filter(|n| is_one(n)).filter_map(|n| document.reflected_select(*n)));
    }
    selects.into_iter().for_each(|select| queue(cx, select));
}

/// The post-connection steps of a node.
pub fn connected(cx: &mut Cx, node: NodeId) {
    if cx.world.stale_selects.borrow().is_empty() {
        return;
    }
    let select = {
        let document = cx.world.document.borrow();
        match document.element(node) {
            // With several choices, each new option would copy all others.
            Some(element) if element.is_html("option") => {
                document.select_of(node).filter(|select| !multiple(&document, *select))
            }
            Some(element) if element.is_html("selectedcontent") => document.reflected_select(node),
            _ => None,
        }
    };
    if let Some(select) = select {
        perform(cx, select);
    }
}

/// What a node that moves was part of.
pub struct Before {
    select: Option<NodeId>,
    contents: Vec<(NodeId, Option<NodeId>)>,
}

pub fn moving(cx: &Cx, node: NodeId) -> Option<Before> {
    let document = cx.world.document.borrow();
    if !document.has_selectedcontent() {
        return None;
    }
    let is_one = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("selectedcontent"));
    let inside = std::iter::once(node).chain(document.descendants(node)).filter(is_one);
    let contents = inside.map(|n| (n, document.reflected_select(n))).collect();
    Some(Before { select: document.select_of(node), contents })
}

pub fn moved(cx: &mut Cx, node: NodeId, before: Option<Before>) {
    let Some(before) = before else { return };
    let mut selects = take(cx);
    {
        let document = cx.world.document.borrow();
        let now = document.select_of(node);
        // The same option is chosen, but copies of all options are in order.
        if now == before.select && now.is_some_and(|select| !multiple(&document, select)) {
            selects.clear();
        }
        for (content, old) in before.contents {
            selects.extend(document.reflected_select(content).filter(|new| Some(*new) != old));
        }
    }
    selects.into_iter().for_each(|select| queue(cx, select));
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    if !is_used(cx) {
        return;
    }
    if name == "multiple" && old.is_some() != new.is_some() && html_name(cx, node) == "select" {
        discard(cx);
        if new.is_some() { copy_options(cx, node) } else { update(cx, node) }
    } else {
        settle(cx);
    }
}

/// The parser of a document inserted something, or is done with an element.
pub fn parser_stopped(cx: &mut Cx, changes: Vec<ChoiceChange>) {
    for select in take(cx) {
        let is_connected = cx.world.document.borrow().is_connected(select);
        if is_connected {
            arrived(cx, select);
        }
    }
    for change in changes {
        match change {
            ChoiceChange::Added(node) => {
                let select = {
                    let document = cx.world.document.borrow();
                    document.reflected_select(node).filter(|_| document.is_connected(node))
                };
                if let Some(select) = select {
                    arrived(cx, select);
                }
            }
            ChoiceChange::Closed(node) if html_name(cx, node) == "select" => {
                if is_multiple(cx, node) {
                    copy_options(cx, node);
                }
            }
            ChoiceChange::Closed(node) => {
                let select = {
                    let document = cx.world.document.borrow();
                    let select = document.select_of(node).filter(|_| document.is_selected(node));
                    select.filter(|select| !multiple(&document, *select))
                };
                if let Some(select) = select {
                    update(cx, select);
                }
            }
        }
    }
}

/// Insertion and post-connection steps follow each other in the parser.
fn arrived(cx: &mut Cx, select: NodeId) {
    if is_multiple(cx, select) { queue(cx, select) } else { update(cx, select) }
}

/// Markup was parsed in one go, without stops at each option. In a fragment,
/// only an option that ends after a `<selectedcontent>` began is copied to it.
/// The rest waits for its insertion into a document.
pub fn parsed(cx: &mut Cx, root: NodeId, is_document: bool) {
    if !is_used(cx) {
        return;
    }
    discard(cx);
    let selects: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let mut selects = Vec::new();
        let mut roots = vec![root];
        while let Some(root) = roots.pop() {
            for node in document.shadow_including_descendants(root) {
                let Some(element) = document.element(node) else { continue };
                roots.extend(element.extra.as_ref().and_then(|extra| extra.content));
                if element.is_html("select") {
                    selects.push(node);
                }
            }
        }
        selects
    };
    for select in selects {
        if is_multiple(cx, select) {
            copy_options(cx, select);
        } else if is_document {
            update(cx, select);
        } else {
            let (option, contents) = {
                let document = cx.world.document.borrow();
                let Some(option) = document.selected_options(select).first().copied() else { continue };
                let contents = document.selectedcontents(select);
                let before = document.descendants(select).take_while(|n| *n != option);
                (option, before.filter(|n| contents.contains(n)).collect::<Vec<_>>())
            };
            contents.into_iter().for_each(|content| show(cx, content, Some(option)));
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/form-elements.html#queue-an-update-of-a-select's-descendant-selectedcontent-elements>
fn queue(cx: &mut Cx, select: NodeId) {
    let is_needed = {
        let document = cx.world.document.borrow();
        let window = cx.world.window_for(select);
        let is_parsed = || window.is_some_and(|window| script::is_open(&window, select));
        !document.selectedcontents(select).is_empty() && !(multiple(&document, select) && is_parsed())
    };
    if !is_needed || cx.world.stale_selects.borrow().contains(&select) {
        return;
    }
    let Ok(target) = cx.wrap(select) else { return };
    cx.world.stale_selects.borrow_mut().insert(select);
    queue_microtask(cx, vec![target], |cx, values| {
        let Some(select) = values.first().and_then(|value| cx.node_of(*value)) else { return };
        custom_elements::enter(cx);
        perform(cx, select);
        custom_elements::leave(cx);
    });
}

fn perform(cx: &mut Cx, select: NodeId) {
    if !cx.world.stale_selects.borrow().contains(&select) {
        return;
    }
    if is_multiple(cx, select) { copy_options(cx, select) } else { update(cx, select) }
}

/// <https://html.spec.whatwg.org/multipage/form-elements.html#update-a-select's-descendant-selectedcontent-elements>
fn update(cx: &mut Cx, select: NodeId) {
    let contents = cx.world.document.borrow().selectedcontents(select);
    if is_multiple(cx, select) {
        // The copies stay, and only their selectedness follows.
        let mut document = cx.world.document.borrow_mut();
        for content in contents {
            let copies: Vec<NodeId> = document.children(content).collect();
            copies.into_iter().for_each(|copy| mirror(&mut document, copy));
        }
        return;
    }
    cx.world.stale_selects.borrow_mut().remove(&select);
    for content in contents {
        let option = {
            let document = cx.world.document.borrow();
            if document.reflected_select(content) != Some(select) {
                continue;
            }
            document.selected_options(select).first().copied()
        };
        show(cx, content, option);
    }
}

/// Replaces what is in a `<selectedcontent>` with a copy of what is in an option.
fn show(cx: &mut Cx, content: NodeId, option: Option<NodeId>) {
    let copy = option.map(|option| {
        let fragment = mutation::create_in(cx, option, NodeData::Fragment);
        copy_children(cx, option, fragment);
        fragment
    });
    mutation::replace_all(cx, content, copy);
}

/// <https://html.spec.whatwg.org/multipage/form-elements.html#clone-a-select's-options-into-its-descendant-selectedcontent-elements>
fn copy_options(cx: &mut Cx, select: NodeId) {
    cx.world.stale_selects.borrow_mut().remove(&select);
    // They are all copied at once when the parser is done with the select.
    if cx.world.window_for(select).is_some_and(|window| script::is_open(&window, select)) {
        return;
    }
    let contents = cx.world.document.borrow().selectedcontents(select);
    for content in contents {
        let fragment = mutation::create_in(cx, content, NodeData::Fragment);
        let options = cx.world.document.borrow().options(select);
        for option in options {
            let Some(copy) = mutation::clone(cx, option, fragment, false) else { continue };
            if let Some(element) = cx.world.document.borrow_mut().element_mut(copy) {
                element.extra_mut().source_option = Some(option);
            }
            mirror(&mut cx.world.document.borrow_mut(), copy);
            copy_children(cx, option, copy);
            cx.world.document.borrow_mut().append(fragment, copy);
        }
        mutation::replace_all(cx, content, Some(fragment));
    }
}

fn copy_children(cx: &mut Cx, option: NodeId, target: NodeId) {
    let children: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document.children(option).filter(|child| !is_excluded(&document, *child)).collect()
    };
    for child in children {
        if let Some(copy) = mutation::clone_without(cx, child, target, true, is_excluded) {
            cx.world.document.borrow_mut().append(target, copy);
        }
    }
}

/// Copies of these would run or load a second time.
fn is_excluded(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|element| match element.namespace {
        Namespace::Html => {
            matches!(element.name.as_str(), "script" | "frame" | "iframe" | "embed" | "object")
        }
        Namespace::Svg => element.name == "script",
        _ => false,
    })
}
