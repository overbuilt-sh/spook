//! Text that is dropped into fields and editors, unless the page does something
//! else with it. The last steps of
//! <https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model>

use super::dragging::{self, Text};
use super::{Mouse, Typed, date, is_text, place_of, reachable, select_text, text_at, type_in};
use crate::dom::range::Point;
use crate::dom::text::length;
use crate::editing::{outer_host, typing};
use crate::html::{focus, forms};
use crate::webidl::Cx;
use spook_dom::NodeId;

/// Where text goes that is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A text control, and how far in its text.
    Field(NodeId, u32),
    /// An element that can be edited, and where in it.
    Editor(NodeId, Point),
}

impl Place {
    /// The node with the text, and how far in that.
    pub fn point(self) -> Point {
        match self {
            Self::Field(node, at) => (node, at),
            Self::Editor(_, at) => at,
        }
    }
}

/// The text of what is dragged. That of a link is its address.
pub fn text_of(items: &[(String, String)]) -> Option<&str> {
    let find = |kind: &str| items.iter().find(|(known, _)| known == kind).map(|(_, text)| text.as_str());
    let address = || find("text/uri-list")?.lines().find(|line| !line.is_empty() && !line.starts_with('#'));
    find("text/plain").or_else(address).filter(|text| !text.is_empty())
}

/// Where the mouse would drop text, if the user can write there.
pub fn place_at(cx: &Cx, under: NodeId, mouse: Mouse) -> Option<Place> {
    let (field, host) = {
        let tree = cx.world.document.borrow();
        if !tree.is_connected(under) {
            return None;
        }
        let is_field = |node: &NodeId| tree.element(*node).is_some_and(|e| e.is_text_control());
        (tree.flat_ancestors(under).find(is_field), outer_host(&tree, under))
    };
    if let Some(field) = field {
        let is_open = {
            let tree = cx.world.document.borrow();
            !tree.is_disabled(field) && tree.element(field).is_some_and(|e| e.attr("readonly").is_none())
        };
        if !is_open || !reachable(cx, field) || date::current(cx, field).is_some() {
            return None;
        }
        let window = cx.world.window_for(field)?;
        let [x, y] = place_of(cx, &window);
        let end = length(&forms::editing_value(&cx.world.document.borrow(), field));
        let at = window.view.control_text_at(field, mouse.x - x, mouse.y - y);
        return Some(Place::Field(field, at.map_or(end, |at| at.min(end))));
    }
    let host = host.filter(|host| reachable(cx, *host))?;
    let document = cx.world.document.borrow().owner(host);
    let nearest = text_at(cx, document, mouse).map(|place| place.nearest);
    // The text next to an empty editor is not in it.
    let inside = nearest.filter(|at| outer_host(&cx.world.document.borrow(), at.0) == Some(host));
    Some(Place::Editor(host, inside.unwrap_or_else(|| typing::first_place(cx, host))))
}

/// Removes text where it was dragged from, if the user can write there. Returns
/// where the place for it is then.
pub fn take_out(cx: &mut Cx, text: Text, place: Place) -> Place {
    if !dragging::is_selected(cx, text) {
        return place;
    }
    match (text, place) {
        (Text::Page(_, document, _), Place::Editor(host, at)) => {
            let place = typing::keep_place(cx, at);
            typing::remove_dragged(cx, document);
            Place::Editor(host, place.start.get())
        }
        (Text::Page(_, document, _), Place::Field(..)) => {
            typing::remove_dragged(cx, document);
            place
        }
        (Text::Field(node, _, (_, end)), _) => {
            let size = |cx: &Cx| length(&forms::editing_value(&cx.world.document.borrow(), node));
            let before = size(cx);
            type_in(cx, node, Typed::Moved);
            let gone = before.saturating_sub(size(cx));
            match place {
                Place::Field(other, at) if other == node && at >= end => {
                    Place::Field(node, at.saturating_sub(gone))
                }
                place => place,
            }
        }
    }
}

/// Puts what was dragged there, with the caret after it.
pub fn insert(cx: &mut Cx, place: Place, items: &[(String, String)]) {
    let Some(text) = text_of(items) else { return };
    let (Place::Field(node, _) | Place::Editor(node, _)) = place;
    if !cx.world.document.borrow().is_connected(node) {
        return;
    }
    match place {
        Place::Field(node, at) => {
            if !focus_on(cx, node) || !is_text(cx, node) {
                return;
            }
            let end = length(&forms::editing_value(&cx.world.document.borrow(), node));
            forms::move_selection(cx, node, at.min(end), at.min(end));
            type_in(cx, node, Typed::Dropped(text));
        }
        Place::Editor(host, at) => {
            // Listeners for the focus can change what is there.
            let place = typing::keep_place(cx, at);
            if !focus_on(cx, host) {
                return;
            }
            let at = place.start.get();
            let document = {
                let tree = cx.world.document.borrow();
                if !tree.is_connected(at.0) || outer_host(&tree, at.0) != Some(host) {
                    return;
                }
                tree.owner(host)
            };
            select_text(cx, document, at, at);
            typing::insert_dropped(cx, host, items, text);
        }
    }
}

/// Moves the focus to what gets the text. Returns whether it is there then.
fn focus_on(cx: &mut Cx, node: NodeId) -> bool {
    let around: Vec<NodeId> = cx.world.document.borrow().flat_ancestors(node).collect();
    // Without any, all of the document can be edited.
    let new = around.into_iter().find_map(|node| focus::delegate(cx, node));
    if cx.world.document.borrow().interaction().focused != new {
        cx.world.input.focused_by_mouse.set(true);
        focus::set(cx, new, true);
    }
    cx.world.document.borrow().interaction().focused == new
}
