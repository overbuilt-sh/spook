//! What a button does to another element:
//! <https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-command>

use super::{dialog, popover};
use crate::dom::{events, mutation};
use crate::html::{forms, html_name, reflect};
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_js::JsResult;

const COMMANDS: [&str; 6] =
    ["toggle-popover", "show-popover", "hide-popover", "close", "request-close", "show-modal"];

/// The command of a button: a known one, or one that only means something to
/// scripts.
fn command_of(cx: &Cx, node: NodeId) -> Option<String> {
    let value = mutation::attr(cx, node, "command")?;
    if value.starts_with("--") {
        return Some(value);
    }
    COMMANDS.iter().find(|known| known.eq_ignore_ascii_case(&value)).map(|known| (*known).to_owned())
}

/// `button.command`
pub fn command(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let command = command_of(cx, node);
    cx.new_string(command.as_deref().unwrap_or(""))
}

fn is_valid(cx: &Cx, command: &str, target: NodeId) -> bool {
    match (command, html_name(cx, target).as_str()) {
        _ if command.starts_with("--") => true,
        (_, "") => false,
        ("close" | "request-close" | "show-modal", name) => name == "dialog",
        _ => true,
    }
}

/// What a click on a button does that belongs to no form, or only looks as if
/// it did.
pub fn activate(cx: &mut Cx, node: NodeId, clicked: Option<NodeId>) {
    let Some(target) = reflect::element(cx, node, "commandfor") else {
        return popover::activate(cx, node, clicked);
    };
    let Some(command) = command_of(cx, node).filter(|command| is_valid(cx, command, target)) else { return };
    let (Ok(object), Ok(source)) = (cx.wrap(target), cx.wrap(node)) else { return };
    let name = cx.vm.new_string(&command);
    let event = events::create(
        cx,
        "CommandEvent",
        "command",
        [false, true, false],
        &[("command", name), ("source", source)],
    );
    if !events::dispatch(cx, object, event) || !cx.world.document.borrow().is_connected(target) {
        return;
    }
    match command.as_str() {
        "show-popover" | "hide-popover" | "toggle-popover" => {
            let opens =
                command == "show-popover" || (command == "toggle-popover" && popover::can(cx, target, true));
            if !popover::can(cx, target, opens) {
                return;
            }
            _ = match opens {
                true => popover::show(cx, target, Some(node)),
                false => popover::hide(cx, target, true, true, Some(node)),
            };
        }
        command if html_name(cx, target) == "dialog" => dialog::command(cx, target, node, command),
        _ => {}
    }
}

/// The popover that a click on a button would show or hide:
/// <https://html.spec.whatwg.org/multipage/popover.html#get-the-target-popover>
pub fn popover_of(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let target =
        if html_name(cx, node) == "button" { reflect::element(cx, node, "commandfor") } else { None };
    let Some(target) = target else { return popover::target(cx, node) };
    {
        let document = cx.world.document.borrow();
        let kind = document.element(node)?.attr("type").unwrap_or("").to_ascii_lowercase();
        if document.is_disabled(node) || (forms::owner(&document, node).is_some() && kind != "button") {
            return None;
        }
    }
    let command = command_of(cx, node)?;
    // A custom command such as --inspect-popover does not prevent light dismissal.
    match command.as_str() {
        "show-popover" | "hide-popover" | "toggle-popover" => {
            mutation::attr(cx, target, "popover").map(|_| target)
        }
        _ => None,
    }
}
