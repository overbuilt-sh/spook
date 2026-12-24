//! Changes a document at random and compares its layout, which reuses that from
//! before, to one made from nothing.

#[path = "../../css/tests/changes/mod.rs"]
mod changes;
mod fonts;

use changes::{Random, change, element};
use fonts::FixedFont;
use spook_css::{StyleEngine, StyleInput, Styles, Viewport, parse_stylesheet};
use spook_dom::{Document, NodeData, NodeId};
use spook_layout::pages::layout_pages;
use spook_layout::{Boxes, Fragment, Input, LayoutTree, Pending, Sources, layout, layout_again};
use spook_text::{FontMetrics, FontRequest, ShapedText, TextShaper};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// What elements can be, by class. Each run takes some of these.
const RULES: [&str; 54] = [
    ".a { display: grid; grid-template-columns: auto 1fr; gap: 3px } .a > * { display: grid; grid: subgrid / subgrid; grid-area: span 2 / span 2; padding: 2px }",
    ".b, .c { display: grid; grid-template-rows: subgrid [x]; grid-row: span 3; align-items: last baseline }",
    ".a { display: grid; grid: 30px / repeat(3, auto) } .d { display: grid; grid-template-columns: subgrid; grid-column: 1 / 4; gap: 5px }",
    ".a { float: left }",
    ".b { float: right; width: 30% }",
    ".c { clear: both }",
    ".a { display: flex } .c { flex: 1 }",
    ".d { display: grid; grid-template-columns: 1fr auto }",
    ".b { display: inline-block; padding: 3px }",
    ".c { display: table } .c > * { display: table-cell }",
    ".d { display: table; border-collapse: collapse; border: 2px solid } .d > * { display: table-row }",
    ".a { position: relative; top: 3px } .b { position: absolute; right: 0; bottom: 5% }",
    ".d { position: fixed; top: 0 } .c { transform: scale(2) }",
    ".a { columns: 2; column-gap: 4px } .c { break-inside: avoid }",
    ".c { height: 50px } .c > * { height: 50% }",
    ".a { margin: 10px 0 } .b { margin: -5px 2px }",
    ".b { overflow: hidden; max-height: 30px }",
    ".a { overflow: auto; height: 40px }",
    ".c { padding: 5%; border: 1px solid; box-sizing: border-box; width: 50% }",
    "p { counter-increment: n } p::before { content: counter(n) ' ' }",
    ".a { counter-reset: n } .d::after { content: counters(n, '.') }",
    ".b { counter-set: n 7 } .c { counter-reset: n 3 }",
    ".a { counter-reset: reversed(n) } .b { counter-increment: n -2 } .d::before { content: counter(n) }",
    ".a { counter-reset: list-item 4 } .c { contain: style } .d { quotes: '<' '>' '[' ']' }",
    ".c { counter-increment: m 2 } .b::before { content: counter(m); counter-reset: m 9 }",
    ".c::before { content: open-quote } .c::after { content: close-quote }",
    "span { display: list-item; list-style: decimal inside }",
    ".a { display: list-item; list-style: decimal }",
    ".d { writing-mode: vertical-rl } .a { writing-mode: horizontal-tb }",
    "html { writing-mode: vertical-lr }",
    ".a::first-letter { font-size: 2em; float: left }",
    ".b { display: contents }",
    ".c { visibility: hidden } .a { opacity: 0.5 }",
    ".d { background: red } .b { color: blue; outline: 1px solid }",
    ".a { display: none }",
    ".c { font-size: 1.5em; line-height: 2 }",
    ".d { text-align: right; text-indent: 1em } .b { vertical-align: super }",
    ".b { display: inline; padding: 2px; border: 1px solid }",
    ".a { aspect-ratio: 2; width: 40px }",
    ".c { min-width: min-content; width: 0 } .d { width: fit-content }",
    ".a { display: flow-root } .b { margin-top: 20px }",
    ".b { contain: size layout } .c { contain: paint }",
    ".d { display: inline-flex; align-items: center; gap: 2px }",
    ".a { display: grid; grid: auto-flow / repeat(auto-fill, 40px) } .b { grid-column: span 2 }",
    ".c { position: absolute; left: 10%; width: 50% } .a { position: relative }",
    ".b { shape-outside: circle(50%); float: left; width: 40px; height: 40px }",
    ".a { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden }",
    ".c { display: table-caption } .d { display: table-cell; vertical-align: middle }",
    ".b { display: table-row } .a { display: table; empty-cells: hide; border-spacing: 3px }",
    ".c { column-span: all } .d { columns: 3 10px }",
    ".b { white-space: pre } .d { text-transform: uppercase }",
    "body, html { overflow: hidden; background: blue }",
    ":hover { padding: 1px } :focus { color: red } .a:hover { background: red }",
    ".b { z-index: 1; position: relative } .c { position: sticky; top: 0 }",
];

/// What cuts content, and what has a say in where.
const CUTTING: [&str; 19] = [
    "html { columns: 2; column-gap: 0 }",
    "body, html { columns: 3 20px; height: 60px }",
    ".a { columns: 2; height: 30px } .b { columns: 2; column-fill: auto }",
    ".a { columns: 2 } .a .a { columns: 2; height: 20px }",
    ".b { columns: 30px; column-rule: 1px solid } .c { column-span: all }",
    ".c { column-span: all; margin: 5px } .d { columns: 2 } .a { columns: 2 }",
    ".a { break-before: column } .c { break-after: always }",
    ".b { break-inside: avoid } .d { break-before: avoid }",
    "p { orphans: 3; widows: 3; width: 20px }",
    ".d { box-decoration-break: clone; padding: 4px; border: 2px solid }",
    ".c { columns: 2; display: flow-root } .c > * { float: left; height: 70px }",
    ".a { columns: 2; position: relative } .b { position: absolute; top: 80%; height: 50px }",
    ".a { columns: 2 } .d { display: flex; flex-wrap: wrap } .d > * { height: 40px; width: 60% }",
    ".b { columns: 2 } .d { display: grid; grid: 30px 50px / 1fr 1fr }",
    ".a { columns: 2 } .c { display: table } .c > * { display: table-row; height: 45px }",
    ".a { columns: 2; writing-mode: vertical-rl } .c { writing-mode: vertical-lr }",
    ".a { columns: 2; column-wrap: wrap; column-height: 25px }",
    ".a { columns: 2 } .b { overflow: hidden; height: 90px } .c { height: 120px }",
    ".a { columns: 2 } .b { position: relative; top: 5px } .d { transform: scale(2); height: 55px }",
];

/// What is different on paper, and parts of tables that repeat.
const PRINTING: [&str; 7] = [
    "",
    "\n.a { columns: 2; height: 60px } .c { display: table } .c > :first-child { display: table-header-group; break-inside: avoid; height: 9px; position: relative } .c > * { height: 80px }",
    "\nhtml { columns: 3; height: 90px } .d { display: table; border-spacing: 3px } .d > .b { display: table-footer-group; break-inside: avoid; height: 9px } .d > .a { display: table-header-group; break-inside: avoid; height: 5px }",
    "\n.a { page: x } .b { page: y; break-before: right } .c { break-before: page }",
    "\n@media print { .a { display: none } .b { columns: 2; font-size: 30px } p { color: red } }",
    "\n@media print { .c { display: contents } .d { position: fixed; bottom: 0 } html { columns: 2 } }",
    "\n@media print { .b { page: x; position: relative } .a { width: 50vw; height: 90vh } }",
];

/// Where the boxes of elements are on the page, whatever they look like and
/// whatever is around them for that.
fn rects(fragment: &Fragment, [x, y]: [f32; 2], out: &mut Vec<(NodeId, [f32; 4])>) {
    let rect = fragment.rect;
    let corner = [x + rect.x, y + rect.y];
    out.extend(fragment.node.map(|node| (node, [corner[0], corner[1], rect.width, rect.height])));
    fragment.children.iter().for_each(|child| rects(child, corner, out));
}

fn all_rects(tree: &LayoutTree) -> Vec<(NodeId, [f32; 4])> {
    let mut out = Vec::new();
    tree.root.iter().for_each(|root| rects(root, [0.0; 2], &mut out));
    out
}

/// With content that is cut, and printed now and then, or without.
fn run(seed: u64, cuts: bool) -> Result<(), (usize, String)> {
    let mut random = Random::new(seed);
    // Of its own, so that the other changes are the same without printing.
    let mut prints = Random::new(!seed);
    let rule = |index| if cuts && index < 5 { random.pick(&CUTTING) } else { random.pick(&RULES) };
    let mut css: String = (0..10).map(rule).collect::<Vec<_>>().join("\n");
    if cuts {
        css += prints.pick(&PRINTING);
    }
    let engine = Rc::new(StyleEngine::new([parse_stylesheet(&css).into()]));
    let mut document = Document::new();
    let top = document.create_element("html", Vec::new());
    document.append(document.root(), top);
    for _ in 0..5 {
        let child = element(&mut document, &mut random);
        document.append(top, child);
    }
    let (mut styles, mut boxes, mut pending) = (Styles::default(), Boxes::default(), Pending::default());
    let (mut loose, mut log): (Vec<NodeId>, Vec<String>) = Default::default();
    let mut last: Option<LayoutTree> = None;
    let mut is_resized = false;
    let mut viewport = Viewport::screen(200.0, 100.0);
    for _ in 0..30 {
        for _ in 0..=random.below(3) {
            log.push(change(&mut document, &mut random, top, &mut loose));
        }
        if random.below(12) == 0 {
            viewport.width = random.pick(&[120.0, 200.0]);
            viewport.height = random.pick(&[100.0, 150.0]);
            log.push(format!("{viewport:?}"));
            is_resized = true;
        }
        let foreign = |_, [width, height]: [f32; 2]| {
            Some(([width / 2.0, height / 2.0], [1.0, 0.0, 0.0, 1.0, 5.0, 5.0]))
        };
        let sources = Sources { shaper: &FixedFont, pictures: &|_| None, foreign: &foreign, draw: &|_| None };
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: document.root(),
            container: None,
            viewport,
            units: &|font, unit| FixedFont.unit(font, unit),
            fonts: 0,
        };
        if cuts && prints.below(4) == 0 {
            // The same styles are used for paper, and then for the screen again.
            log.push("printed".to_owned());
            let viewport = Viewport { paper: Some([150.0, 80.0]), ..Viewport::screen(150.0, 80.0) };
            let changes = styles.update(&StyleInput { viewport, ..input });
            pending.add(&document, &changes, styles.map());
            let print = |styles: &Styles| {
                let input = Input {
                    document: &document,
                    root: document.root(),
                    styles: styles.map(),
                    counter_styles: &engine.counter_styles(viewport),
                    viewport,
                    sources,
                    scrolls: None,
                };
                layout_pages(&input, &|page| [150.0, if page.is_left() { 60.0 } else { 80.0 }])
            };
            let mut fresh = Styles::default();
            fresh.update(&StyleInput { viewport, ..input });
            let (pages, fresh) = (print(&styles), print(&fresh));
            let mut both = pages.iter().zip(&fresh);
            let wrong = both.find_map(|(page, fresh)| page.tree.difference(&fresh.tree));
            if wrong.is_some() || pages.len() != fresh.len() {
                let counts = [pages.len(), fresh.len()];
                let all = format!("seed {seed}, pages {counts:?}, {log:#?}:\n{css}\n{wrong:?}");
                return Err((log.len(), all));
            }
        }
        let changes = styles.update(&input);
        pending.add(&document, &changes, styles.map());
        if random.below(4) == 0 {
            // Scripts often ask for styles alone.
            log.push("only styles".to_owned());
            continue;
        }
        let is_resized = std::mem::take(&mut is_resized);
        let moves = std::mem::take(&mut pending.moves);
        let input = Input {
            document: &document,
            root: document.root(),
            styles: styles.map(),
            counter_styles: &engine.counter_styles(viewport),
            viewport,
            sources,
            scrolls: None,
        };
        let fresh = layout(&input);
        let tree = layout_again(&input, &mut boxes, &std::mem::take(&mut pending));
        let mut wrong = tree.difference(&fresh);
        if let Some(last) = last.replace(tree)
            && !moves
            && !is_resized
            && all_rects(&last) != all_rects(&fresh)
        {
            let moved = all_rects(&last).into_iter().zip(all_rects(&fresh)).find(|(old, new)| old != new);
            wrong = wrong.or(Some(format!("boxes moved, but nobody said so: {moved:?}")));
        }
        if let Some(difference) = wrong {
            let recent = &log[log.len().saturating_sub(4)..];
            let all = format!(
                "seed {seed}, after {} changes, the last {recent:#?}:\n{css}\n{difference}",
                log.len()
            );
            return Err((log.len(), all));
        }
    }
    Ok(())
}

#[test]
fn incremental_layouts_are_the_same() {
    changes::run_all(|seed| run(seed, false));
}

#[test]
fn incremental_layouts_in_columns_and_after_printing_are_the_same() {
    changes::run_all(|seed| run(seed, true));
}

/// Pieces of flex containers and grids that are cut again once had the rows of
/// the whole box.
#[test]
fn pieces_have_rows_of_their_own() {
    run(1436, true).unwrap();
}

/// Counts how many pieces of text it is asked about.
#[derive(Default)]
struct Counting(Cell<usize>);

impl TextShaper for Counting {
    fn metrics(&self, font: &FontRequest) -> FontMetrics {
        FixedFont.metrics(font)
    }
    fn shape_in(&self, font: &FontRequest, text: &str, rtl: Option<bool>) -> Arc<ShapedText> {
        self.0.set(self.0.get() + 1);
        FixedFont.shape_in(font, text, rtl)
    }
}

/// Counters, quotes and floats go on from one box to the next, which must not
/// cost more than what they change.
#[test]
fn what_goes_on_after_a_box_is_not_laid_out_again() {
    let css = "body { counter-reset: note } li { counter-increment: note }
        li::before { content: counter(note) open-quote } li::after { content: close-quote }
        img, b { float: right; width: 60px; height: 30px } ol { columns: 2 }";
    let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
    let mut document = Document::new();
    let mut add = |parent, name, text: &str| {
        let id = document.create_element(name, Vec::new());
        document.append(parent, id);
        let text = document.create_text(text);
        document.append(id, text);
        (id, text)
    };
    let root = NodeId::from_bits(0);
    let (html, _) = add(root, "html", "");
    let (body, _) = add(html, "body", "");
    let mut texts = Vec::new();
    for _ in 0..30 {
        let (section, _) = add(body, "section", "");
        add(section, "b", "float");
        texts.push(add(section, "p", "some words of a paragraph").1);
        add(section, "p", "more words");
    }
    for _ in 0..3 {
        let (list, _) = add(body, "ol", "");
        (0..50).for_each(|_| _ = add(list, "li", "an item"));
    }
    let shaper = Counting::default();
    let viewport = Viewport::screen(400.0, 300.0);
    let (mut styles, mut boxes) = (Styles::default(), Boxes::default());
    let mut lay_out = |document: &Document| {
        let units = |font: &FontRequest, unit| FixedFont.unit(font, unit);
        let changes = styles.update(&StyleInput {
            engine: &engine,
            document,
            root,
            container: None,
            viewport,
            units: &units,
            fonts: 0,
        });
        let mut pending = Pending::default();
        pending.add(document, &changes, styles.map());
        let input = Input {
            document,
            root,
            styles: styles.map(),
            counter_styles: &engine.counter_styles(viewport),
            viewport,
            sources: Sources { shaper: &shaper, pictures: &|_| None, foreign: &|_, _| None, draw: &|_| None },
            scrolls: None,
        };
        shaper.0.set(0);
        layout_again(&input, &mut boxes, &pending);
        shaper.0.get()
    };
    let all = lay_out(&document);
    assert!(all > 600, "only {all}");
    // Everything after this one moves down.
    if let Some(NodeData::Text(text)) = document.data_mut(texts[7]) {
        *text = "many words ".repeat(20);
    }
    let some = lay_out(&document);
    assert!(some < 120, "{some} instead of {all}");
}
