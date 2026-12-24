//! Choosing options of a `<select>` with the mouse, or from the list that the
//! host shows for it.

use super::activation::fire_input;
use super::{forms, input};
use crate::dom::events;
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::Vm;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// An entry in the list of a `<select>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The name of the options that follow.
    Group(String),
    Option {
        node: NodeId,
        label: String,
        is_enabled: bool,
        is_chosen: bool,
    },
}

/// A `<select>` wants its options to be shown, and the host answers with
/// [`pick`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceRequest {
    pub node: NodeId,
    /// Where it is in the window: left, top, width and height.
    pub area: [f32; 4],
    pub choices: Vec<Choice>,
}

/// Whether all options are seen without opening anything.
fn is_list(document: &Document, select: NodeId) -> bool {
    document.element(select).is_some_and(|e| {
        let size = e.attr("size").and_then(|size| size.trim().parse::<u32>().ok());
        e.attr("multiple").is_some() || size.is_some_and(|size| size > 1)
    })
}

fn is_select(document: &Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("select"))
}

fn label(document: &Document, node: NodeId) -> String {
    let given = document.element(node).and_then(|e| e.attr("label")).filter(|label| !label.is_empty());
    given.map_or_else(|| forms::option_text(document, node), str::to_owned)
}

/// Has the host show the options. Returns whether this is something with a list
/// to open.
pub fn open(cx: &mut Cx, select: NodeId) -> bool {
    let choices = {
        let document = cx.world.document.borrow();
        if !is_select(&document, select) || is_list(&document, select) || document.is_disabled(select) {
            return false;
        }
        let chosen = document.selected_options(select).first().copied();
        let mut group = None;
        let mut choices = Vec::new();
        for node in document.options(select) {
            if document.element(node).is_some_and(|e| e.attr("hidden").is_some()) {
                continue;
            }
            let is_group = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("optgroup"));
            let new = document.parent(node).filter(is_group);
            if let Some(new) = new.filter(|_| new != group) {
                choices.push(Choice::Group(label(&document, new)));
            }
            group = new;
            choices.push(Choice::Option {
                node,
                label: label(&document, node),
                is_enabled: !document.is_disabled(node),
                is_chosen: chosen == Some(node),
            });
        }
        choices
    };
    let [left, top] = cx.world.window_for(select).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let boxes = cx.view_of(select).boxes(select);
    if let Some(rect) = boxes.first() {
        let area = [left + rect.x, top + rect.y, rect.width, rect.height].map(|length| length as f32);
        cx.world.embedder.show_choices(ChoiceRequest { node: select, area, choices });
    }
    true
}

/// Selects an option that the user chose from the list of the host.
pub fn pick(vm: &mut Vm, world: &Rc<World>, select: NodeId, option: NodeId) {
    let can_be = {
        let document = world.document.borrow();
        document.is_connected(option)
            && document.select_of(option) == Some(select)
            && !document.is_disabled(option)
            && !document.is_disabled(select)
    };
    if can_be {
        world.task(vm, |cx| choose(cx, select, option, false));
    }
}

/// The mouse was pressed in a `<select>`.
pub fn press(cx: &mut Cx, select: NodeId, target: NodeId, adds: bool) {
    if open(cx, select) {
        return;
    }
    let option = {
        let document = cx.world.document.borrow();
        let mut around = std::iter::once(target).chain(document.ancestors(target));
        around.find(|n| document.select_of(*n) == Some(select)).filter(|n| !document.is_disabled(*n))
    };
    if let Some(option) = option {
        choose(cx, select, option, adds);
    }
}

/// Chooses the next option that starts with what the user types. Returns whether
/// the letter is for that.
pub fn find(cx: &mut Cx, select: NodeId, letter: &str) -> bool {
    /// Letters that come later start another word.
    const PAUSE: Duration = Duration::from_millis(1000);
    let searched = {
        let mut searched = cx.world.input.searched.borrow_mut();
        let known = searched.take().filter(|(at, node, _)| *node == select && at.elapsed() < PAUSE);
        let mut text = known.map(|(.., text)| text).unwrap_or_default();
        // A space on its own opens the list.
        if text.is_empty() && letter == " " {
            return false;
        }
        text.push_str(&letter.to_lowercase());
        *searched = Some((Instant::now(), select, text.clone()));
        text
    };
    let found = {
        let document = cx.world.document.borrow();
        let options: Vec<NodeId> =
            document.options(select).into_iter().filter(|n| !document.is_disabled(*n)).collect();
        let current = document.selected_options(select).first().copied();
        let at = current.and_then(|current| options.iter().position(|n| *n == current));
        // The same letter again goes on to the next one.
        let mut letters = searched.chars();
        let first = letters.next().unwrap_or_default();
        let is_same = letters.all(|c| c == first);
        let wanted = if is_same { first.to_string() } else { searched };
        let from = at.map_or(0, |at| at + usize::from(is_same));
        let mut around = (0..options.len()).map(|step| options[(from + step) % options.len()]);
        around.find(|n| label(&document, *n).to_lowercase().starts_with(&wanted))
    };
    if let Some(option) = found {
        choose(cx, select, option, false);
        cx.view_of(option).reveal(option);
    }
    true
}

/// `adds` leaves the others as they are, if there can be several.
pub fn choose(cx: &mut Cx, select: NodeId, option: NodeId, adds: bool) {
    let (old, options, is_multiple) = {
        let document = cx.world.document.borrow();
        let is_multiple = document.element(select).is_some_and(|e| e.attr("multiple").is_some());
        (document.selected_options(select), document.options(select), is_multiple)
    };
    if is_multiple && adds {
        forms::set_selected(cx, option, !old.contains(&option));
    } else {
        if is_multiple {
            options.into_iter().for_each(|other| forms::set_selected(cx, other, false));
        }
        forms::set_selected(cx, option, true);
    }
    if cx.world.document.borrow().selected_options(select) != old {
        fire_input(cx, select);
        events::fire_at(cx, select, "change", true, false);
    }
}
