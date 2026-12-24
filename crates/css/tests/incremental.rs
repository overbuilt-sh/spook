//! Changes a document at random and compares the styles that are kept in
//! between to those worked out from nothing.

mod changes;

use changes::{Random, change, element};
use spook_css::{StyleEngine, StyleInput, Styles, Viewport, parse_stylesheet};
use spook_dom::{Document, NodeId};
use std::rc::Rc;

const CSS: &str = "
    :root { --a: 1px; --b: red; font-size: 10px }
    .a { color: red; --a: 2px } .b { width: calc(var(--a) * 3) } #x { height: 1rem } #y .c { margin: 1em }
    .a .b { color: blue } .a > .c { color: green } .b + .c { padding: 1px } .c ~ .a { padding: 2px }
    .a + .b + .c { top: 1px } .a ~ .b .c { top: 2px } .b .a + p > .c { top: 3px } .d { font-size: 2em }
    p:first-child { left: 1px } p:last-child { left: 2px } p:only-child { left: 3px }
    :nth-child(2n+1 of .a) { right: 1px } span:nth-of-type(2) { right: 2px } :nth-last-child(3) { right: 3px }
    :first-child .b { bottom: 1px } :first-child + .c { bottom: 2px } p:only-of-type .a { bottom: 3px }
    div:empty { height: 5px } :empty + .a { height: 6px } p:not(:empty) { height: 7px }
    :has(.d) { z-index: 1 } .a:has(> .b) { z-index: 2 } p:has(+ .c) { z-index: 3 } :has(:checked) { z-index: 4 }
    .a:has(:is(.b .c)) { column-gap: 1px } .b:has(:not(.a > .d, .c)) { column-gap: 2px }
    p:has(:is(.c + p .d)) { row-gap: 1px } .c:has(~ :nth-child(odd of .a)) { row-gap: 2px }
    .d:has(:lang(fr)) { row-gap: 3px } .d:has(:dir(rtl)) { column-gap: 3px }
    .a:has(.b ~ .c) .d { z-index: 5 } div:has(p:first-child) { opacity: 0.5 } .b:not(:has(.a)) { opacity: 0.6 }
    :is(.a .b, .c > .d) { order: 1 } .a:not(.b .c) + p { order: 2 } :where(.c, #x) p { order: 3 }
    [data-k] { flex-grow: 1 } [data-k=v] .a { flex-grow: 2 } [class*=c] { flex-grow: 3 } [style] { flex-grow: 4 }
    input:disabled { width: 1px } input:checked + * { width: 2px } input:placeholder-shown { width: 3px }
    fieldset:disabled p { width: 4px } input:read-write { height: 1px } :enabled ~ .d { height: 2px }
    :hover { cursor: pointer } .a:hover .b { cursor: help } :focus-within > .c { cursor: move } :focus { top: 9px }
    .b:active + p { cursor: wait } :target { top: 8px } :has(:hover) > .d { top: 7px } :has(:focus) { left: 7px }
    :dir(rtl) { text-align: right } :lang(ar) .a { text-align: center } [dir=rtl] > .b { text-align: left }
    .a::before { content: attr(data-k) } .b:hover::after { content: 'x' } p.d::before { content: 'y'; width: inherit }
    .c { & .a { margin-left: 1px } &.b { margin-left: 2px } + & { margin-left: 3px } &:hover { margin-left: 4px } }
    .d { width: inherit; display: flex } .e { display: contents } .a .d { display: none }
    p { .a &:first-child { margin-top: 1px } } * { --z: 0 } .c * { --z: var(--a) }
    @scope (.a) to (.b) { .c { min-width: 1px } :scope { min-width: 2px } & > .d { min-width: 3px } }
    @scope (.b) { p { min-width: 4px } @scope (:scope > .c + p) to (:scope .a) { .d { min-width: 5px } } }
    .c { @scope (& > .a:hover) to (:nth-child(3)) { p { min-width: 6px } min-height: 1px } }
    @scope (.d:has(.a)) { .c { min-height: 2px } } @scope (.d) { .c { min-height: 3px } }
    x-a::part(p) { color: teal } .a x-a::part(p):hover { color: navy }
";
const SHADOW: &str = "
    :host { color: purple } :host(.a) .b { width: 10px } :host-context(.c) p { width: 11px } .a { height: 12px }
    ::slotted(.b) { height: 13px } .c ::slotted(*) { height: 14px } p + p { height: 15px } :host(:hover) p { top: 1px }
    @scope (.a) to (.b) { p { min-width: 7px } } @scope (:host(.c)) { .a { min-width: 8px } }
    :host:has(.d) { top: 2px } ::slotted(p:first-child) { top: 3px }
";
const VIEWPORT: Viewport = Viewport::screen(800.0, 600.0);

fn run(seed: u64) -> Result<(), (usize, String)> {
    let mut random = Random::new(seed);
    let mut document = Document::new();
    let top = document.create_element("html", Vec::new());
    document.append(document.root(), top);
    for _ in 0..6 {
        let child = element(&mut document, &mut random);
        document.append(top, child);
    }
    let (sheet, shadow) = (parse_stylesheet(CSS), parse_stylesheet(SHADOW));
    let mut styles = Styles::default();
    let mut engine = Rc::new(StyleEngine::new([&sheet]));
    let (mut roots, mut loose, mut log) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..60 {
        for _ in 0..=random.below(3) {
            log.push(change(&mut document, &mut random, top, &mut loose));
        }
        let now: Vec<NodeId> = document.shadow_including_descendants(top);
        let now: Vec<NodeId> = now.into_iter().filter(|id| document.host(*id).is_some()).collect();
        // Trees that come and go bring their style sheets, sometimes.
        if now != roots && random.below(3) == 0 {
            engine = StyleEngine::with_shadows(
                [(&sheet, None)],
                now.iter().map(|root| (*root, vec![(&shadow, None)])),
            )
            .into();
            roots = now;
        }
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        styles.update(&input);
        if let Err(difference) = styles.check(&input) {
            let recent = &log[log.len().saturating_sub(4)..];
            return Err((
                log.len(),
                format!("seed {seed}, after {} changes, the last {recent:#?}:\n{difference}", log.len()),
            ));
        }
    }
    Ok(())
}

#[test]
fn incremental_styles_are_the_same() {
    changes::run_all(run);
}

/// `<meta name=color-scheme>` counts for the root element.
#[test]
fn pages_turn_dark() {
    let mut document = spook_html::parse("<title>x</title><meta name=color-scheme content=dark><p>x");
    let engine = Rc::new(StyleEngine::new([]));
    let mut styles = Styles::default();
    let mut is_dark = |document: &Document| {
        let input = StyleInput {
            engine: &engine,
            document,
            root: document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        styles.update(&input);
        styles.check(&input).unwrap();
        let top = document.children(document.root()).find(|id| document.element(*id).is_some()).unwrap();
        styles.map()[&top].dark
    };
    let is_meta = |id: &NodeId| document.element(*id).is_some_and(|element| element.name == "meta");
    let meta = document.descendants(document.root()).find(is_meta).unwrap();
    let head = document.parent(meta).unwrap();
    let set = |document: &mut Document, value: &str| {
        let attributes = &mut document.element_mut(meta).unwrap().attributes;
        attributes.iter_mut().find(|attribute| attribute.name == "content").unwrap().value = value.into();
    };
    assert!(is_dark(&document));
    set(&mut document, "light");
    assert!(!is_dark(&document));
    set(&mut document, "dark");
    assert!(is_dark(&document));
    document.detach(meta);
    assert!(!is_dark(&document));
    document.append(head, meta);
    assert!(is_dark(&document));
    let top = document.parent(head).unwrap();
    document.detach(head);
    assert!(!is_dark(&document));
    document.append(top, head);
    assert!(is_dark(&document));
}
