//! Changes a document at random and compares the styles that are kept in
//! between to those worked out from nothing.

mod changes;

use changes::{Random, change, element};
use spook_css::{Owned, StyleEngine, StyleInput, Styles, Stylesheet, Viewport, parse_stylesheet};
use spook_dom::{Attribute, Document, Interaction, NodeId};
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
    [data-k] { flex-grow: 1 } [data-k=v] .a { flex-grow: 2 } [class*=c] { flex-grow: 3 } [class$=b] ~ p .d { flex-grow: 5 } [style] { flex-grow: 4 }
    input:disabled { width: 1px } input:checked + * { width: 2px } input:placeholder-shown { width: 3px }
    fieldset:disabled p { width: 4px } input:read-write { height: 1px } :enabled ~ .d { height: 2px }
    :hover { cursor: pointer } .a:hover .b { cursor: help } :focus-within > .c { cursor: move } :focus { top: 9px }
    .b:active + p { cursor: wait } :target { top: 8px } :has(:hover) > .d { top: 7px } :has(:focus) { left: 7px }
    :active { outline-style: dashed } :has(:active) > span { padding-top: 5px }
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
    .a::first-line { font-size: 2em } p.c::first-line { color: var(--b); letter-spacing: 1em }
";
const SHADOW: &str = "
    :host { color: purple } :host(.a) .b { width: 10px } :host-context(.c) p { width: 11px } .a { height: 12px }
    ::slotted(.b) { height: 13px } .c ::slotted(*) { height: 14px } p + p { height: 15px } :host(:hover) p { top: 1px }
    @scope (.a) to (.b) { p { min-width: 7px } } @scope (:host(.c)) { .a { min-width: 8px } }
    :host:has(.d) { top: 2px } ::slotted(p:first-child) { top: 3px }
    :has-slotted { height: 16px } slot:not(:has-slotted) + * { bottom: 2px } :host:has(:has-slotted) { bottom: 3px }
";
/// Style sheets that come and go.
const SHEETS: [&str; 14] = [
    ".a { color: orange } .new { top: 1px } .b > p { left: 9px } .a::selection { color: red }",
    "* { word-spacing: 1px } .c:hover { left: 8px } p:nth-child(2) { left: 7px } ::slotted(p) { left: 5px }",
    "@layer one, two; @layer two { .a { left: 3px } } @layer one { .a { left: 4px } .b { left: 1px !important } }",
    "@layer two { .b { left: 5px } p { bottom: 5px } } @layer { .b { left: 6px } }",
    "@layer three.inner, one { p { left: 1px } } @layer three { .c { bottom: 6px } } @layer one { .c { bottom: 7px } }",
    "div:has(.e) { right: 9px } .e:not(:has(p)) { right: 8px } [lang] .e { right: 7px } #y ~ * { right: 6px }",
    "@scope (.a) to (.c) { p { right: 5px } :scope { right: 4px } } p:empty { bottom: 9px }",
    "@media (width > 500px) { .d { right: 3px } } @media (width < 500px) { .d { right: 2px } p { width: 9vw } }
    html { font-size: 20px } @media (width > 500px) { .a { width: 5vw } .b::before { content: 'wide' } }",
    ".d { --a: 9px } :root { --b: green } .d::after { content: 'new' } [slot] { bottom: 8px }",
    "x-a::part(p) { bottom: 4px } input:checked { bottom: 3px } .e + .d ~ .a { bottom: 2px } :lang(ar) { bottom: 1px }",
    ".a { .b & { min-height: 5px } &:has(+ .c) { min-height: 6px } } .b:first-child { min-height: 7px }",
    "@property --a { syntax: '<length>'; inherits: false; initial-value: 4px }
    .c { --a: 1em; font-size: 9px } .d { --a: inherit; top: var(--a) } @container style(--a: 9px) { p { left: 2px } }",
    "@property --a { syntax: '<length>' } @property --b { syntax: '<color>'; inherits: false; initial-value: teal }
    .a { background: var(--b); --b: currentcolor } .b { font-size: var(--a); --a: 2em }",
    "",
];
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
    let mut styles = Styles::default();
    let shadow: Rc<Stylesheet> = parse_stylesheet(SHADOW).into();
    let mut loose_sheets: Vec<Rc<Stylesheet>> = SHEETS.map(|css| parse_stylesheet(css).into()).into();
    loose_sheets.push(parse_stylesheet(CSS).into());
    // Some start with next to no names that selectors ask for.
    let first = loose_sheets[if seed.is_multiple_of(2) { SHEETS.len() - 1 } else { SHEETS.len() }].clone();
    let mut sheets: Vec<Owned> = vec![(first, None)];
    let mut engine = Rc::new(StyleEngine::new([sheets[0].0.clone()]));
    let (mut roots, mut loose, mut log) = (Vec::new(), Vec::new(), Vec::new());
    let mut viewport = VIEWPORT;
    for _ in 0..60 {
        for _ in 0..random.below(4) {
            log.push(change(&mut document, &mut random, top, &mut loose));
        }
        let now: Vec<NodeId> = document.shadow_including_descendants(top);
        let now: Vec<NodeId> = now.into_iter().filter(|id| document.host(*id).is_some()).collect();
        // Trees that come and go bring their style sheets, sometimes.
        let is_other = now != roots && random.below(3) == 0;
        let step = random.below(12);
        if step < 6 && sheets.len() < 9 {
            let own = (random.below(loose_sheets.len()), random.below(3));
            let owner = document.descendants(top).nth(random.below(5)).filter(|_| own.1 == 0);
            sheets.insert(random.below(sheets.len() + 1), (loose_sheets[own.0].clone(), owner));
            log.push(format!("sheet {} comes", own.0));
        } else if step < 8 && sheets.len() > 1 {
            sheets.remove(random.below(sheets.len()));
            log.push("a sheet goes".into());
        } else if step == 8 {
            let (from, to) = (random.below(sheets.len()), random.below(sheets.len()));
            sheets.swap(from, to);
            log.push(format!("sheets {from} and {to} change places"));
        }
        // The window can change along with everything else.
        if log.len() % 5 == 4 {
            viewport.width = [300.0, 400.0, 800.0, 900.0][log.len() / 5 % 4];
            log.push(format!("the window is {} wide", viewport.width));
        }
        if is_other || step < 9 {
            roots = now;
            let own = |index: usize| match index % 3 {
                0 => vec![(shadow.clone(), None)],
                1 => vec![(loose_sheets[0].clone(), None), (shadow.clone(), None)],
                _ => vec![(shadow.clone(), None), (loose_sheets[step % 3].clone(), None)],
            };
            let trees = roots.iter().map(|root| (*root, own(root.index()))).collect();
            styles.release();
            Rc::get_mut(&mut engine).unwrap().update(sheets.clone(), trees);
        }
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: document.root(),
            container: None,
            viewport,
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

/// Blocks keep the rules for their first line. Others in front of those have no
/// part in that.
#[test]
fn first_lines_stay_when_other_sheets_come() {
    let document = spook_html::parse("<div><p>a <span>b</span></p></div>");
    let own = "@layer a { p::first-line { color: red !important; top: 1px } }
        @layer b { p::first-line { color: blue !important; font-size: 2em } }
        p::first-line { font-size: 3em } p::first-line { letter-spacing: 1px } div::first-line { color: lime }";
    let other = "@layer c { b { top: 1px } } b { top: 2px } i { top: 3px }";
    let [own, other]: [Rc<Stylesheet>; 2] = [own, other].map(|css| parse_stylesheet(css).into());
    let mut engine = Rc::new(StyleEngine::new([own.clone()]));
    let mut styles = Styles::default();
    for sheets in [vec![own.clone()], vec![other.clone(), own.clone()], vec![own]] {
        styles.release();
        let sheets = sheets.into_iter().map(|sheet| (sheet, None)).collect();
        Rc::get_mut(&mut engine).unwrap().update(sheets, Vec::new());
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
        styles.check(&input).unwrap();
    }
}

#[test]
fn moving_subtrees_before_and_after_adding_has_rules() {
    let mut document = spook_html::parse(
        "<div id=a><section id=x><span class=hit></span></section></div>\
         <div id=b><section id=y><span class=other></span></section></div>",
    );
    let [a, b, x, y] = ["a", "b", "x", "y"].map(|id| document.element_by_id(document.root(), id).unwrap());
    let first: Rc<Stylesheet> = parse_stylesheet("#a .hit { color: red } #b .other { color: blue }").into();
    let mut engine = Rc::new(StyleEngine::new([first.clone()]));
    let mut styles = Styles::default();
    let mut check = |document: &Document, engine: &Rc<StyleEngine>| {
        let input = StyleInput {
            engine,
            document,
            root: document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        styles.update(&input);
        styles.check(&input).unwrap();
        styles.release();
        [a, b].map(|id| styles.map()[&id].z_index)
    };
    check(&document, &engine);
    document.detach(x);
    check(&document, &engine);
    document.append(a, y);
    document.append(b, x);
    check(&document, &engine);

    let later = parse_stylesheet("div:has(.hit) { z-index: 1 } div:has(.other) { z-index: 2 }");
    Rc::get_mut(&mut engine).unwrap().update(vec![(first, None), (later.into(), None)], vec![]);
    assert_eq!(check(&document, &engine), [Some(2), Some(1)]);
    document.detach(x);
    document.detach(y);
    assert_eq!(check(&document, &engine), [None, None]);
    document.append(a, x);
    document.append(b, y);
    assert_eq!(check(&document, &engine), [Some(1), Some(2)]);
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

/// Our rules for lists that pages can style only count from the first one on,
/// wherever that comes from.
#[test]
fn selects_can_opt_in_at_any_time() {
    let mut document = spook_html::parse(
        "<select><option>a</select><p><select><option>b<option>c</select></p><select size=2><option>d</select>",
    );
    let all = |document: &Document, name: &str| -> Vec<NodeId> {
        let is_one = |id: &NodeId| document.element(*id).is_some_and(|element| element.name == name);
        document.descendants(document.root()).filter(is_one).collect()
    };
    let (selects, options) = (all(&document, "select"), all(&document, "option"));
    let engine = Rc::new(StyleEngine::new([]));
    let mut styles = Styles::default();
    let update = |styles: &mut Styles, document: &Document| {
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
    };
    update(&mut styles, &document);
    assert!(!styles.uses_base_select());
    let hover = |document: &mut Document, id: NodeId| {
        document.set_interaction(Interaction { hovered: Some(id), ..Interaction::default() });
    };
    // The second one is first, so others before and after it have to learn of
    // the rules as well.
    for index in [1, 0, 2] {
        let select = selects[index];
        let style = Attribute::new("style", "appearance: base-select");
        document.element_mut(select).unwrap().attributes.push(style);
        update(&mut styles, &document);
        assert!(styles.uses_base_select() && styles.map()[&select].is_base_select(), "{index}");
        for id in selects.iter().chain(&options) {
            let before = styles.map()[id].background_color;
            hover(&mut document, *id);
            update(&mut styles, &document);
            let is_other = styles.map()[id].background_color != before;
            // Lists do not show it, but their options do.
            let shows = *id == select && index != 2 || index == 2 && *id == options[3];
            assert!(is_other || !shows, "{index} {id:?}");
        }
    }
    document.element_mut(selects[1]).unwrap().attributes.clear();
    update(&mut styles, &document);
    assert!(!styles.map()[&selects[1]].is_base_select());
}

/// Pages that replaced most of their style sheets get a new engine, which may
/// have far fewer rules than what is known about the elements speaks of.
#[test]
fn a_smaller_engine_can_take_over() {
    let mut document = Document::new();
    let top = document.create_element("html", Vec::new());
    document.append(document.root(), top);
    let mut styles = Styles::default();
    let many: String =
        (0..3000).map(|n| format!("html {{ top: {n}px }} html::selection {{ top: 1px }}")).collect();
    for css in [many.as_str(), "html { top: 7px }"] {
        let input = StyleInput {
            engine: &Rc::new(StyleEngine::new([parse_stylesheet(css).into()])),
            document: &document,
            root: document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        assert!(styles.update(&input).all);
        styles.check(&input).unwrap();
    }
}

/// Rules that define functions match no elements, but those change with them.
#[test]
fn styles_follow_functions() {
    let document = spook_html::parse("<p>x");
    let sheet = |css: &str| (Rc::new(parse_stylesheet(css)), None);
    let user = sheet("p { left: --f(); top: 1px }");
    let [one, two] = ["1px", "2px"].map(|value| sheet(&format!("@function --f() {{ result: {value} }}")));
    let mut engine = Rc::new(StyleEngine::with_shadows([user.clone(), one.clone()], []));
    let mut styles = Styles::default();
    let is_p = |id: &NodeId| document.element(*id).is_some_and(|element| element.name == "p");
    let p = document.descendants(document.root()).find(is_p).unwrap();
    for (sheets, left) in [
        (vec![user.clone(), one.clone()], "1px"),
        (vec![user.clone(), one.clone(), two.clone()], "2px"),
        (vec![user.clone(), two, one], "1px"),
        (vec![user], "auto"),
    ] {
        styles.release();
        Rc::get_mut(&mut engine).unwrap().update(sheets, Vec::new());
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
        styles.check(&input).unwrap();
        assert_eq!(styles.map()[&p].value_text("left").as_deref(), Some(left));
    }
}
