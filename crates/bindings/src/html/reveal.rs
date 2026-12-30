//! Showing what pages hide until somebody looks for it:
//! <https://html.spec.whatwg.org/multipage/interaction.html#ancestor-revealing-algorithm>

use crate::dom::{events, mutation};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::{Document, Element, NodeId};
use spook_js::Vm;
use std::rc::Rc;

/// What keeps an element from showing what is in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lid {
    UntilFound,
    Details,
}

/// All that hides a node until it is looked for, from the inside out.
fn lids(document: &Document, target: NodeId) -> Vec<(NodeId, Lid)> {
    let mut found = Vec::new();
    for node in document.flat_ancestors(target) {
        let Some(outer) = document.flat_parent(node) else { break };
        if document.element(node).is_some_and(|element| element.is_until_found()) {
            found.push((node, Lid::UntilFound));
        }
        let is_closed = |element: &Element| {
            element.is_html("details") && element.attr("open").is_none() && !document.is_main_summary(node)
        };
        if document.element(outer).is_some_and(is_closed) {
            found.push((outer, Lid::Details));
        }
    }
    found
}

/// Whether anything hides a node only until it is looked for.
pub fn is_covered(document: &Document, node: NodeId) -> bool {
    !lids(document, node).is_empty()
}

/// Opens all that hides a node until it is looked for. Returns false if a
/// listener changed the page so that the rest has to stay as it is.
pub fn uncover(cx: &mut Cx, target: NodeId) -> bool {
    let all = lids(&cx.world.document.borrow(), target);
    all.into_iter().all(|(node, lid)| lift(cx, node, lid))
}

fn lift(cx: &mut Cx, node: NodeId, lid: Lid) -> bool {
    if !is_on(cx, node, lid) {
        return false;
    }
    match lid {
        Lid::UntilFound => {
            events::fire_at(cx, node, "beforematch", true, false);
            if !is_on(cx, node, lid) {
                return false;
            }
            mutation::remove_attr(cx, node, "hidden");
        }
        Lid::Details => mutation::set_attr(cx, node, "open", ""),
    }
    true
}

/// Whether an element is in a document and still hides what is in it.
fn is_on(cx: &Cx, node: NodeId, lid: Lid) -> bool {
    let document = cx.world.document.borrow();
    document.is_connected(node)
        && document.element(node).is_some_and(|element| match lid {
            Lid::UntilFound => element.is_until_found(),
            Lid::Details => element.attr("open").is_none(),
        })
}

/// The same as [`uncover`], for hosts that go to a node on behalf of the user.
pub fn show(vm: &mut Vm, world: &Rc<World>, node: NodeId) -> bool {
    world.task(vm, |cx| {
        let Some(window) = cx.world.window_for(node) else { return true };
        cx.in_realm(window.realm, |cx| uncover(cx, node))
    })
}
