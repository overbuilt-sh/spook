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

/// Whether the text in an element says nothing about what is around it.
fn decides_itself(element: &Element) -> bool {
    let is_dir = |dir: &str| ["ltr", "rtl", "auto"].iter().any(|word| dir.eq_ignore_ascii_case(word));
    element.namespace == crate::Namespace::Html
        && (matches!(element.name.as_str(), "bdi" | "script" | "style" | "textarea")
            || element.attr("dir").is_some_and(is_dir))
}

impl Document {
    /// Whether the text of an element runs from right to left.
    pub fn is_rtl(&self, id: NodeId) -> bool {
        let around = |id: &NodeId| self.host(*id).or_else(|| self.parent(*id));
        std::iter::successors(Some(id), around)
            .filter_map(|id| Some((id, self.element(id)?)))
            .find_map(|(id, e)| self.own_direction(id, e))
            .unwrap_or(false)
    }

    /// Whether an element runs like the first text in it.
    pub fn follows_text(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|element| {
            element.namespace == crate::Namespace::Html
                && match element.attr("dir").map(str::to_ascii_lowercase).as_deref() {
                    Some("auto") => true,
                    Some("ltr" | "rtl") => false,
                    _ => element.name == "bdi",
                }
        })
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
        let slotted = if element.is_html("slot") { self.slotted(id) } else { Vec::new() };
        if slotted.is_empty() {
            return self.contained_text_is_rtl(id).unwrap_or(false);
        }
        let found = slotted.into_iter().find_map(|node| match self.element(node) {
            Some(element) if decides_itself(element) => None,
            Some(_) => self.contained_text_is_rtl(node),
            None => self.text(node).and_then(|text| first_strong(text.chars())),
        });
        found.unwrap_or(false)
    }

    /// <https://html.spec.whatwg.org/multipage/dom.html#contained-text-auto-directionality>
    fn contained_text_is_rtl(&self, id: NodeId) -> Option<bool> {
        let (mut next, end) = (self.first_child(id), self.next_outside(id));
        while let Some(node) = next.filter(|_| next != end) {
            let element = self.element(node);
            if element.is_some_and(decides_itself) {
                next = self.next_outside(node);
                continue;
            }
            // What is in a slot runs like the host, not like what is in there.
            if element.is_some_and(|element| element.is_html("slot"))
                && let Some(host) = self.host(self.root_of(node))
            {
                return Some(self.is_rtl(host));
            }
            if let Some(rtl) = self.text(node).and_then(|text| first_strong(text.chars())) {
                return Some(rtl);
            }
            next = self.next_in_tree(node);
        }
        None
    }
}
