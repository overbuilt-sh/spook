//! Which way the text of an element runs:
//! <https://html.spec.whatwg.org/multipage/dom.html#the-directionality>

use crate::{Document, Element, NodeId};
use icu_properties::CodePointMapData;
use icu_properties::props::BidiClass;

/// Whether the first letter with a direction runs from right to left.
pub fn first_strong(text: impl Iterator<Item = char>) -> Option<bool> {
    let classes = CodePointMapData::<BidiClass>::new();
    text.map(|c| classes.get(c)).find_map(|class| match class {
        BidiClass::LeftToRight => Some(false),
        BidiClass::RightToLeft | BidiClass::ArabicLetter => Some(true),
        _ => None,
    })
}

impl Element {
    /// <https://html.spec.whatwg.org/multipage/dom.html#auto-directionality-form-associated-element>
    pub fn is_auto_directionality_control(&self) -> bool {
        self.is_html("textarea")
            || (self.is_html("input")
                && matches!(
                    self.input_type(),
                    "hidden"
                        | "text"
                        | "search"
                        | "tel"
                        | "url"
                        | "email"
                        | "password"
                        | "submit"
                        | "reset"
                        | "button"
                ))
    }
}

impl Document {
    /// Whether the text of an element runs from right to left.
    pub fn is_rtl(&self, id: NodeId) -> bool {
        let around = std::iter::once(id).chain(self.ancestors(id));
        around
            .filter_map(|id| Some((id, self.element(id)?)))
            .find_map(|(id, e)| self.own_direction(id, e))
            .unwrap_or(false)
    }

    /// The direction of an element that does not follow its parent.
    pub fn own_direction(&self, id: NodeId, element: &Element) -> Option<bool> {
        let dir = element.attr("dir").filter(|_| element.namespace == crate::Namespace::Html);
        match dir.map(str::to_ascii_lowercase).as_deref() {
            Some("ltr") => Some(false),
            Some("rtl") => Some(true),
            Some("auto") => Some(self.text_is_rtl(id, element)),
            _ if element.is_html("bdi") => Some(self.text_is_rtl(id, element)),
            _ if element.is_html("input") && element.input_type() == "tel" => Some(false),
            _ => None,
        }
    }

    fn text_is_rtl(&self, id: NodeId, element: &Element) -> bool {
        if element.is_auto_directionality_control() {
            return first_strong(self.control_value(id).chars()).unwrap_or(false);
        }
        let (mut next, end) = (self.first_child(id), self.next_outside(id));
        while let Some(node) = next.filter(|_| next != end) {
            // Some elements decide for themselves, and some show no text.
            let is_skipped = self.element(node).is_some_and(|e| {
                ["bdi", "script", "style", "textarea"].iter().any(|name| e.is_html(name))
                    || matches!(
                        e.attr("dir").map(str::to_ascii_lowercase).as_deref(),
                        Some("ltr" | "rtl" | "auto")
                    )
            });
            if let Some(rtl) = self.text(node).and_then(|text| first_strong(text.chars())) {
                return rtl;
            }
            next = if is_skipped { self.next_outside(node) } else { self.next_in_tree(node) };
        }
        false
    }
}
