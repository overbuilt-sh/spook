//! Keys that a page has for some of its elements:
//! <https://html.spec.whatwg.org/multipage/interaction.html#the-accesskey-attribute>

use super::input::{Key, window_in_use};
use super::{activation, assist, focus};
use crate::webidl::Cx;
use spook_dom::{Document, Element, NodeId};

/// The character that such a key stands for, if it is pressed with what
/// [`Element::access_key_label`] says.
fn letter(key: &Key) -> Option<char> {
    let held = key.modifiers;
    let is_held = if cfg!(target_os = "macos") {
        held.control && held.alt && !held.meta
    } else {
        held.alt && !held.control && !held.meta
    };
    if !is_held || key.repeat {
        return None;
    }
    // On a Mac, the keys mean other characters with the option key.
    let code = key.code.strip_prefix("Key").or(key.code.strip_prefix("Digit"));
    let name = code.filter(|_| cfg!(target_os = "macos")).unwrap_or(&key.key);
    let mut letters = name.chars();
    letters.next().filter(|_| letters.next().is_none()).and_then(|letter| letter.to_lowercase().next())
}

fn all_for(document: &Document, root: NodeId, letter: char) -> impl Iterator<Item = NodeId> {
    let is_for = move |node: &NodeId| document.element(*node).and_then(Element::access_key) == Some(letter);
    document.descendants(root).filter(is_for)
}

/// Whether a page has something for a key.
pub fn is_one(document: &Document, root: NodeId, key: &Key) -> bool {
    letter(key).is_some_and(|letter| all_for(document, root, letter).next().is_some())
}

/// Presses what a key is for. If that is more than one thing, it only goes from
/// one to the next.
pub fn press(cx: &mut Cx, key: &Key) -> bool {
    let Some(letter) = letter(key) else { return false };
    let root = window_in_use(cx).document.get();
    let mut found: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        let can = |node: &NodeId| !document.is_disabled(*node) && !document.is_inert(*node);
        all_for(&document, root, letter).filter(can).collect()
    };
    found.retain(|node| focus::is_visible(cx, *node));
    match found[..] {
        [] => return false,
        [one] => {
            assist::take_focus(cx, one);
            activation::press(cx, one);
        }
        _ => {
            let focused = cx.world.document.borrow().interaction().focused;
            let at = found.iter().position(|node| Some(*node) == focused).map_or(0, |at| at + 1);
            let next = found.iter().cycle().skip(at).take(found.len()).copied();
            if let Some(next) = next.into_iter().find(|node| focus::is_focusable(cx, *node)) {
                assist::take_focus(cx, next);
            }
        }
    }
    true
}
