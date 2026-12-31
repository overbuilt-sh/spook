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
    for all in ["*", " * "] {
        let list = parse_selector_list(&format!("p::highlight({all})")).unwrap();
        assert_eq!(list.0[0].subject.pseudo_element, Some(PseudoElement::Highlight));
        assert_eq!(list.0[0].highlight, None);
    }
    for arg in
        ["", "1", "* a", "**", "a*", "*.a", "'name'", "default", "Inherit", "revert-layer", "a b", "a,b"]
    {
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

#[test]
fn all_highlights_have_the_same_below_their_own() {
    let document = spook_html::parse("<!doctype html><div><p><span>text</span></p></div>");
    let find = |name: &str| {
        let is_it = |id: &_| document.element(*id).is_some_and(|e| e.is_html(name));
        document.descendants(document.root()).find(is_it).unwrap()
    };
    let sheet = parse_stylesheet(
        r"span::highlight(a) { color: blue }
          span::highlight(\*) { color: lime }
          html span::highlight(*) { color: red; background: yellow }
          div::highlight(*) { color: blue; background: lime }
          div::highlight(a) { color: yellow }
          ::selection { color: lime }",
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
    let highlight =
        |tag: &str, name| styles.highlight(&document, find(tag), name, &|font, _| font.size).unwrap();
    let [red, lime, blue] =
        [[255, 0, 0], [0, 255, 0], [0, 0, 255]].map(|[r, g, b]| Some(Color::rgb(r, g, b)));
    let yellow = Some(Color::rgb(255, 255, 0));
    assert_eq!(highlight("span", "a"), [yellow, blue]);
    assert_eq!(highlight("span", "other"), [yellow, red]);
    assert_eq!(highlight("span", "*"), [yellow, lime]);
    assert_eq!(highlight("p", "a"), [lime, yellow]);
    assert_eq!(highlight("p", "other"), [lime, blue]);
    assert!(styles.target_text_paint(&document, find("p"), &|font, _| font.size).is_none());
}

#[test]
fn selection_lines_inherit_by_longhand_and_current_color_is_told_apart() {
    let document = spook_html::parse("<!doctype html><p><span>text</span></p>");
    let find = |name: &str| {
        let is_it = |id: &_| document.element(*id).is_some_and(|e| e.is_html(name));
        document.descendants(document.root()).find(is_it).unwrap()
    };
    let sheet = parse_stylesheet(
        "p { color: blue } p::selection { color: currentColor; text-decoration: underline red }
         span::selection { color: lime; text-decoration-line: inherit; text-decoration-color: currentColor }",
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
    let paint = |name| styles.highlight_paint(&document, find(name), None, &|font, _| font.size).unwrap();
    let outer = paint("p");
    assert!(outer.follows);
    let line = outer.decoration.unwrap();
    assert!(line.lines.under && !line.lines.through);
    assert_eq!(line.color, Some(Color::rgb(255, 0, 0)));
    let inner = paint("span");
    assert_eq!((inner.follows, inner.ink), (false, Some(Color::rgb(0, 255, 0))));
    let line = inner.decoration.unwrap();
    assert!(line.lines.under);
    assert_eq!(line.color, None);
}

#[test]
fn highlight_shadows_inherit_until_a_rule_says_none() {
    let document = spook_html::parse("<!doctype html><p><b>text</b><i>text</i><u>text</u></p>");
    let find = |name: &str| {
        let is_it = |id: &_| document.element(*id).is_some_and(|e| e.is_html(name));
        document.descendants(document.root()).find(is_it).unwrap()
    };
    let sheet = parse_stylesheet(
        "p { text-shadow: 9px 9px lime }
         p::selection, p::highlight(a) { color: blue; text-shadow: 1px 2px 3px red, 0 4px }
         b::selection, b::highlight(a) { color: lime }
         i::selection, i::highlight(a) { text-shadow: none }
         u::selection, u::highlight(a) { text-shadow: inherit }",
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
    for name in [None, Some("a")] {
        let shadows = |element| {
            let paint = styles.highlight_paint(&document, find(element), name, &|font, _| font.size);
            paint.unwrap().shadows
        };
        for element in ["p", "b", "u"] {
            let list = shadows(element).unwrap();
            assert_eq!(list.len(), 2, "{element}");
            assert_eq!((list[0].offset, list[0].blur), ([1.0, 2.0], 3.0));
            assert_eq!(list[0].color, Some(Color::rgb(255, 0, 0)));
            assert_eq!((list[1].offset, list[1].color), ([0.0, 4.0], None));
        }
        assert!(shadows("i").is_none());
    }
}

#[test]
fn little_can_come_after_a_pseudo_element() {
    let is_valid = |selector: &str| supports(&format!("selector({selector})"));
    for selector in [
        "::selection.a",
        "::selection:hover",
        "::target-text:hover",
        "::grammar-error#a",
        "::before.a",
        "::before::before",
        "::marker::marker",
        "::before::marker::marker",
        "::file-selector-button#id",
        "::file-selector-button:host",
        "::file-selector-button::before",
    ] {
        assert!(!is_valid(selector), "{selector}");
    }
    for selector in
        ["p::selection", "::before:hover", "::before::marker", "::file-selector-button:is(:hover)"]
    {
        assert!(is_valid(selector), "{selector}");
    }
}
