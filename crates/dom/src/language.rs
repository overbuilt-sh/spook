//! What documents say for all of their elements. The language of text:
//! <https://html.spec.whatwg.org/multipage/dom.html#the-lang-and-xml:lang-attributes>

use crate::{Document, Element, NodeId};

impl Document {
    /// The language of a node: that of the nearest element around it that says
    /// so, also outside of its shadow tree, or else that of its document.
    pub fn language(&self, id: NodeId) -> Option<&str> {
        let around = |id: &NodeId| self.host(*id).or_else(|| self.parent(*id));
        let mut last = id;
        for id in std::iter::successors(Some(id), around) {
            if let Some(language) = self.element(id).and_then(|element| element.declared_language()) {
                return Some(language);
            }
            last = id;
        }
        self.default_language(last)
    }

    /// The language of a document whose elements do not tell.
    pub fn default_language(&self, document: NodeId) -> Option<&str> {
        if self.languages.is_empty() {
            return None;
        }
        self.languages.get(&document).map(String::as_str)
    }

    /// Takes in what a header or a `<meta>` says. Neither may name several.
    /// <https://html.spec.whatwg.org/multipage/semantics.html#pragma-set-default-language>
    pub fn set_default_language(&mut self, document: NodeId, languages: &str) {
        let Some(language) = languages.split_ascii_whitespace().next() else { return };
        if languages.contains(',') || self.default_language(document) == Some(language) {
            return;
        }
        self.version += 1;
        self.languages.insert(document, language.to_owned());
        self.note_whole(document);
    }

    /// Looks whether a `<meta>` names the language of its document.
    pub fn read_language(&mut self, meta: NodeId) {
        let Some(element) = self.element(meta).filter(|element| element.is_html("meta")) else { return };
        let is_language =
            element.attr("http-equiv").is_some_and(|kind| kind.eq_ignore_ascii_case("content-language"));
        if is_language && let Some(languages) = element.attr("content").map(str::to_owned) {
            self.set_default_language(self.owner(meta), &languages);
        }
    }

    /// Looks whether a `<meta>` outside of the head tells whether its document can be dark.
    /// <https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme>
    pub fn read_scheme(&mut self, meta: NodeId) {
        let is_scheme = self.element(meta).is_some_and(Element::is_color_scheme);
        let is_in_head =
            self.parent(meta).and_then(|id| self.element(id)).is_some_and(|parent| parent.is_html("head"));
        if is_scheme && !is_in_head {
            self.scattered_schemes.insert(self.owner(meta));
        }
    }

    /// Whether a `<meta>` outside of the head may tell, or did once.
    pub fn has_scattered_schemes(&self, document: NodeId) -> bool {
        !self.scattered_schemes.is_empty() && self.scattered_schemes.contains(&document)
    }
}

impl Element {
    pub fn is_color_scheme(&self) -> bool {
        self.is_html("meta")
            && self.attr("name").is_some_and(|name| name.eq_ignore_ascii_case("color-scheme"))
    }
}
