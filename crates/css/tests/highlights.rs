//! Named highlight selectors and the cascade on their originating elements.

use spook_css::{
    Color, PseudoElement, Specificity, StyleEngine, StyleInput, Styles, Viewport, parse_selector_list,
    parse_stylesheet, supports,
};
use std::rc::Rc;

#[test]
fn highlight_requires_one_custom_ident_and_keeps_its_case() {
    let list = parse_selector_list(r"article .word::HIGHLIGHT( \54 ag )").unwrap();
    let selector = &list.0[0];
    assert_eq!(selector.highlight.as_deref(), Some("Tag"));
    assert_eq!(selector.subject.pseudo_element, Some(PseudoElement::Highlight));
    assert_eq!(selector.specificity, Specificity(0, 1, 2));
    assert!(supports("selector(::highlight(word))"));
    for arg in ["", "1", "*", "'name'", "default", "Inherit", "revert-layer", "a b", "a,b"] {
        assert!(!supports(&format!("selector(::highlight({arg}))")), "{arg}");
    }
    for css in [":highlight(a)", "::highlight", "::highlight(a).x", "::highlight(a) p"] {
        assert!(parse_selector_list(css).is_none(), "{css}");
    }
}

#[test]
fn highlights_cascade_independently_of_the_element_and_selection() {
    let document = spook_html::parse("<!doctype html><div><span class=word>text</span></div>");
    let node = document
        .descendants(document.root())
        .find(|id| document.element(*id).is_some_and(|e| e.is_html("span")))
        .unwrap();
    let sheet = parse_stylesheet(
        "div { --mark: #00f } div::highlight(Tag) { background: var(--mark); color: green }
         .word::highlight(Tag) { color: red !important; display: none }
         div .word::highlight(Tag) { color: black }
         ::highlight(tag) { color: white }
         ::selection { background: yellow }",
    );
    let engine = Rc::new(StyleEngine::new([sheet.into()]));
    let mut styles = Styles::default();
    styles.update(&StyleInput {
        engine: &engine,
        document: &document,
        root: document.root(),
        container: None,
        viewport: Viewport::screen(800.0, 600.0),
        units: &|font, _| font.size,
        fonts: 0,
    });
    let highlight = |name| styles.highlight(&document, node, name, &|font, _| font.size);
    assert_eq!(highlight("Tag"), Some([Some(Color::rgb(0, 0, 255)), Some(Color::rgb(255, 0, 0))]));
    assert_eq!(highlight("tag"), Some([None, Some(Color::WHITE)]));
    assert_eq!(highlight("missing"), None);
    let style = styles.map().get(&node).unwrap();
    assert_eq!(style.color, Color::BLACK);
    assert_eq!(style.display, spook_css::Display::Inline);
    let selection = styles.selection(&document, node, &|font, _| font.size);
    assert_eq!(selection, Some([Color::rgb(255, 255, 0), Color::BLACK]));
}
