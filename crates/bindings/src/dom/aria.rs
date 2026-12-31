//! What authors say about elements to those who do not see them:
//! <https://w3c.github.io/aria/#ARIAMixin>

use crate::html::custom_elements::internals_target;
use crate::webidl::Member::{self, Reflect};
use crate::webidl::Reflect::{Element, Elements, NullableStr};
use crate::webidl::{Cx, Reflect as Kind};
use crate::world::World;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, Value};
use std::cell::RefCell;
use std::collections::HashMap;

/// What custom elements say about themselves with their `ElementInternals`. It
/// counts wherever they lack the attribute.
#[derive(Default)]
pub struct Defaults {
    texts: RefCell<HashMap<(NodeId, String), String>>,
    elements: RefCell<HashMap<(NodeId, String), Vec<NodeId>>>,
}

impl Defaults {
    /// Forgets about nodes that are gone.
    pub fn sweep(&self, document: &Document) {
        self.texts.borrow_mut().retain(|(node, _), _| document.data(*node).is_some());
        self.elements.borrow_mut().retain(|(node, _), _| document.data(*node).is_some());
    }

    pub fn elements(&self, node: NodeId, attribute: &str) -> Option<Vec<NodeId>> {
        self.elements.borrow().get(&(node, attribute.to_owned())).cloned()
    }
}

/// What a custom element says about itself, by the name of the attribute.
pub fn default_of(world: &World, node: NodeId, attribute: &str) -> Option<String> {
    let texts = world.linked.defaults.texts.borrow();
    if texts.is_empty() { None } else { texts.get(&(node, attribute.to_owned())).cloned() }
}

/// Reads a member of an `ElementInternals`.
pub fn get(cx: &mut Cx, attribute: &'static str, kind: Kind) -> JsResult {
    let node = internals_target(cx)?;
    match kind {
        Kind::Element => {
            let found = cx.world.linked.defaults.elements(node, attribute);
            cx.wrap_opt(found.and_then(|found| found.first().copied()))
        }
        // It is always the same array, so it was made when it was set.
        Kind::Elements => cx.cached(attribute, |_| Ok(Value::Null)),
        _ => {
            let text = default_of(&cx.world, node, attribute);
            cx.nullable(text.as_deref())
        }
    }
}

/// Changes a member of an `ElementInternals`.
pub fn set(cx: &mut Cx, attribute: &'static str, kind: Kind) -> JsResult {
    let key = (internals_target(cx)?, attribute.to_owned());
    let world = cx.world.clone();
    world.linked.note();
    let defaults = &world.linked.defaults;
    if !matches!(kind, Kind::Element | Kind::Elements) {
        match cx.nullable_string(0)? {
            Some(text) => defaults.texts.borrow_mut().insert(key, text),
            None => defaults.texts.borrow_mut().remove(&key),
        };
        return Ok(Value::Undefined);
    }
    let elements = crate::html::reflect::elements_from(cx, kind)?;
    if matches!(kind, Kind::Elements) {
        let array = match &elements {
            Some(elements) => crate::html::reflect::array_of(cx, elements)?,
            None => Value::Null,
        };
        cx.set_cached(attribute, array);
    }
    match elements {
        Some(elements) => defaults.elements.borrow_mut().insert(key, elements),
        None => defaults.elements.borrow_mut().remove(&key),
    };
    Ok(Value::Undefined)
}

pub const ARIA: &[Member] = &[
    Reflect("role", "role", NullableStr),
    Reflect("ariaAtomic", "aria-atomic", NullableStr),
    Reflect("ariaAutoComplete", "aria-autocomplete", NullableStr),
    Reflect("ariaBrailleLabel", "aria-braillelabel", NullableStr),
    Reflect("ariaBrailleRoleDescription", "aria-brailleroledescription", NullableStr),
    Reflect("ariaBusy", "aria-busy", NullableStr),
    Reflect("ariaChecked", "aria-checked", NullableStr),
    Reflect("ariaColCount", "aria-colcount", NullableStr),
    Reflect("ariaColIndex", "aria-colindex", NullableStr),
    Reflect("ariaColIndexText", "aria-colindextext", NullableStr),
    Reflect("ariaColSpan", "aria-colspan", NullableStr),
    Reflect("ariaActiveDescendantElement", "aria-activedescendant", Element),
    Reflect("ariaActionsElements", "aria-actions", Elements),
    Reflect("ariaControlsElements", "aria-controls", Elements),
    Reflect("ariaDescribedByElements", "aria-describedby", Elements),
    Reflect("ariaDetailsElements", "aria-details", Elements),
    Reflect("ariaErrorMessageElements", "aria-errormessage", Elements),
    Reflect("ariaFlowToElements", "aria-flowto", Elements),
    Reflect("ariaLabelledByElements", "aria-labelledby", Elements),
    Reflect("ariaOwnsElements", "aria-owns", Elements),
    Reflect("ariaCurrent", "aria-current", NullableStr),
    Reflect("ariaDescription", "aria-description", NullableStr),
    Reflect("ariaDisabled", "aria-disabled", NullableStr),
    Reflect("ariaExpanded", "aria-expanded", NullableStr),
    Reflect("ariaHasPopup", "aria-haspopup", NullableStr),
    Reflect("ariaHidden", "aria-hidden", NullableStr),
    Reflect("ariaInvalid", "aria-invalid", NullableStr),
    Reflect("ariaKeyShortcuts", "aria-keyshortcuts", NullableStr),
    Reflect("ariaLabel", "aria-label", NullableStr),
    Reflect("ariaLevel", "aria-level", NullableStr),
    Reflect("ariaLive", "aria-live", NullableStr),
    Reflect("ariaModal", "aria-modal", NullableStr),
    Reflect("ariaMultiLine", "aria-multiline", NullableStr),
    Reflect("ariaMultiSelectable", "aria-multiselectable", NullableStr),
    Reflect("ariaOrientation", "aria-orientation", NullableStr),
    Reflect("ariaPlaceholder", "aria-placeholder", NullableStr),
    Reflect("ariaPosInSet", "aria-posinset", NullableStr),
    Reflect("ariaPressed", "aria-pressed", NullableStr),
    Reflect("ariaReadOnly", "aria-readonly", NullableStr),
    Reflect("ariaRelevant", "aria-relevant", NullableStr),
    Reflect("ariaRequired", "aria-required", NullableStr),
    Reflect("ariaRoleDescription", "aria-roledescription", NullableStr),
    Reflect("ariaRowCount", "aria-rowcount", NullableStr),
    Reflect("ariaRowIndex", "aria-rowindex", NullableStr),
    Reflect("ariaRowIndexText", "aria-rowindextext", NullableStr),
    Reflect("ariaRowSpan", "aria-rowspan", NullableStr),
    Reflect("ariaSelected", "aria-selected", NullableStr),
    Reflect("ariaSetSize", "aria-setsize", NullableStr),
    Reflect("ariaSort", "aria-sort", NullableStr),
    Reflect("ariaValueMax", "aria-valuemax", NullableStr),
    Reflect("ariaValueMin", "aria-valuemin", NullableStr),
    Reflect("ariaValueNow", "aria-valuenow", NullableStr),
    Reflect("ariaValueText", "aria-valuetext", NullableStr),
];
