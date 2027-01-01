//! Form ownership and submission rules shared by keyboard input and selectors.

use crate::{Document, Element, Namespace, NodeId};

pub mod date;
pub mod email;
pub mod gauge;
pub mod moments;
pub mod number;
pub mod radio;
pub mod range;
pub mod select;

fn is_labelable(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && match element.name.as_str() {
            "input" => element.input_type() != "hidden",
            "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
            _ => element.is_custom_control(),
        }
}

/// The control that a `<label>` is for.
pub fn labeled(document: &Document, label: NodeId) -> Option<NodeId> {
    let is_control = |n: &NodeId| document.element(*n).is_some_and(is_labelable);
    match document.element(label)?.attr("for") {
        Some(id) => document.element_by_id(document.root_of(label), id).filter(is_control),
        None => document.descendants(label).find(is_control),
    }
}

/// Whether a control can be required: <https://html.spec.whatwg.org/multipage/input.html#do-not-apply>
pub fn can_be_required(element: &Element) -> bool {
    match element.name.as_str() {
        "input" => !matches!(
            element.input_type(),
            "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button"
        ),
        name => matches!(name, "select" | "textarea"),
    }
}

/// A press on a label or its text also presses the associated control, even
/// if that is disabled.
/// An interactive child such as a link has its own activation behavior.
pub fn pressed_control(document: &Document, target: NodeId) -> Option<NodeId> {
    for id in document.flat_ancestors(target) {
        let Some(element) = document.element(id) else { continue };
        if element.is_html("label") {
            return labeled(document, id);
        }
        if is_labelable(element) || element.is_html("summary") {
            return Some(id);
        }
        let interactive = match element.name.as_str() {
            "a" | "area" => element.link().is_some(),
            "audio" | "video" => element.attr("controls").is_some(),
            "img" => element.attr("usemap").is_some(),
            "details" | "embed" | "iframe" => true,
            "object" => element.holds_document(),
            _ => false,
        };
        if interactive {
            break;
        }
    }
    None
}

/// <https://html.spec.whatwg.org/multipage/forms.html#category-listed>
pub fn is_listed(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && (matches!(
            element.name.as_str(),
            "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
        ) || element.is_custom_control())
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner>
pub fn owner(document: &Document, node: NodeId) -> Option<NodeId> {
    let element = document.element(node).filter(|e| is_listed(e))?;
    let is_form = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("form"));
    if let Some(id) = element.attr("form").filter(|_| document.is_connected(node)) {
        return document.element_by_id(document.root_of(node), id).filter(is_form);
    }
    implicit_owner(document, node)
}

/// The parser can associate controls and images with a non-ancestor form.
pub fn implicit_owner(document: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(form) = document.element(node)?.extra.as_ref().and_then(|e| e.form)
        && document.contains(form)
        && document.root_of(form) == document.root_of(node)
    {
        return Some(form);
    }
    document.ancestors(node).find(|n| document.element(*n).is_some_and(|e| e.is_html("form")))
}

/// <https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button>
pub fn is_submit_button(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    if element.is_html("input") {
        return matches!(element.input_type(), "submit" | "image");
    }
    if !element.is_html("button") {
        return false;
    }
    let kind = element.attr("type").unwrap_or("");
    let is = |known: &str| kind.eq_ignore_ascii_case(known);
    if is("button") || is("reset") || is("submit") {
        return is("submit");
    }
    element.attr("command").is_none()
        && element.attr("commandfor").is_none()
        && !document.parent(node).and_then(|n| document.element(n)).is_some_and(|e| e.is_html("select"))
}

/// The first submitter in tree order, even when disabled. Only candidates
/// outside the form can come before its first matching descendant.
pub fn default_button(document: &Document, form: NodeId) -> Option<NodeId> {
    let matches = |n: &NodeId| is_submit_button(document, *n) && owner(document, *n) == Some(form);
    let inside = document.descendants(form).find(matches);
    let mut outside = document.external_form_controls(form);
    outside.retain(matches);
    if outside.is_empty() {
        return inside;
    }
    outside.extend(inside);
    document.in_order(document.root_of(form), outside).first().copied()
}

/// Without a default button, Enter only submits from the form's one text
/// or number field. Other controls, including dates, do not count.
pub fn is_implicit_field(document: &Document, form: NodeId, node: NodeId) -> bool {
    let field = |id| {
        document.element(id).is_some_and(|e| {
            e.is_html("input")
                && matches!(
                    e.input_type(),
                    "text" | "search" | "tel" | "url" | "email" | "password" | "number"
                )
        })
    };
    let another = |id| id != node && field(id) && owner(document, id) == Some(form);
    field(node)
        && !document.descendants(form).any(another)
        && !document.external_form_controls(form).into_iter().any(another)
}
