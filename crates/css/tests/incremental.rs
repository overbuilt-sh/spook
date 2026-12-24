//! Changes a document at random and compares the styles that are kept in
//! between to those worked out from nothing.

use spook_css::{StyleEngine, StyleInput, Styles, Viewport, parse_stylesheet};
use spook_dom::{Attribute, Document, Interaction, NodeData, NodeId, ShadowOptions};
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
const VIEWPORT: Viewport = Viewport { width: 800.0, height: 600.0, dark: false };

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % end
    }

    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

fn attribute(random: &mut Random) -> (&'static str, String) {
    let name = random.pick(&[
        "class",
        "class",
        "class",
        "class",
        "id",
        "data-k",
        "style",
        "dir",
        "lang",
        "disabled",
        "checked",
        "placeholder",
        "slot",
        "name",
        "part",
        "type",
        "width",
        "exportparts",
        "value",
        "contenteditable",
    ]);
    let value = match name {
        "class" => {
            let count = random.below(4);
            (0..count).map(|_| random.pick(&["a", "b", "c", "d", "e"])).collect::<Vec<_>>().join(" ")
        }
        "id" => random.pick(&["x", "y"]).into(),
        "style" => random.pick(&["color: red", "--a: 5px", "width: 3em", "font-size: 3em", ""]).into(),
        "dir" => random.pick(&["rtl", "ltr", "auto"]).into(),
        "lang" => random.pick(&["ar", "en"]).into(),
        "type" => random.pick(&["checkbox", "text", "tel"]).into(),
        "part" | "exportparts" => "p".into(),
        "width" => "20".into(),
        _ => random.pick(&["v", "w", ""]).into(),
    };
    (name, value)
}

fn element(document: &mut Document, random: &mut Random) -> NodeId {
    let name =
        random.pick(&["p", "div", "span", "input", "fieldset", "slot", "x-a", "x-a", "textarea", "bdi"]);
    let attributes = (0..random.below(3)).map(|_| attribute(random));
    let mut attributes: Vec<Attribute> =
        attributes.map(|(name, value)| Attribute::new(name, value)).collect();
    attributes.dedup_by(|a, b| a.name == b.name);
    let id = document.create_element(name, attributes);
    if name == "x-a" {
        let root = document.create(NodeData::ShadowRoot { host: id, options: ShadowOptions::default() });
        document.element_mut(id).unwrap().extra_mut().shadow_root = Some(root);
        for name in ["p", "slot", "div"] {
            let child =
                document.create_element(name, vec![Attribute::new("class", random.pick(&["a", "b", "c"]))]);
            document.append(root, child);
        }
    }
    for _ in 0..random.below(3) {
        let child = if random.below(3) == 0 {
            document.create_text(random.pick(&["", "a", "\u{5d0}"]))
        } else if random.below(2) == 0 {
            element(document, random)
        } else {
            document.create_element("p", vec![Attribute::new("class", random.pick(&["a", "b", "c", "d"]))])
        };
        document.append(id, child);
    }
    id
}

fn change(document: &mut Document, random: &mut Random, top: NodeId, loose: &mut Vec<NodeId>) -> String {
    let all: Vec<NodeId> = document.shadow_including_descendants(top);
    let elements: Vec<NodeId> = all.iter().copied().filter(|id| document.element(*id).is_some()).collect();
    let id = random.pick(&elements);
    match random.below(12) {
        0..=3 => {
            let (name, value) = attribute(random);
            let what = format!("{name}={value} on {id:?}");
            let element = document.element_mut(id).unwrap();
            element.attributes.retain(|a| a.name != name);
            if random.below(4) != 0 {
                element.attributes.push(Attribute::new(name, value));
            }
            what
        }
        4 | 5 if elements.len() < 120 => {
            let new = if random.below(3) == 0 { loose.pop() } else { None };
            let new = new.filter(|id| document.contains(*id)).unwrap_or_else(|| element(document, random));
            let parent = document.element(id).unwrap().extra.as_ref().and_then(|e| e.shadow_root);
            let parent = parent.filter(|_| random.below(2) == 0).unwrap_or(id);
            let children: Vec<NodeId> = document.children(parent).collect();
            let next = (!children.is_empty() && random.below(3) != 0).then(|| random.pick(&children));
            if !document.is_host_including_ancestor(new, parent) {
                document.insert_before(parent, new, next);
            }
            format!("{new:?} in {parent:?} before {next:?}")
        }
        6 | 7 if id != top => {
            document.detach(id);
            if random.below(2) == 0 {
                loose.push(id)
            } else {
                document.remove(id)
            }
            format!("without {id:?}")
        }
        8 => {
            let parent = random.pick(&elements);
            if !document.is_host_including_ancestor(id, parent) {
                document.insert_before(parent, id, None);
            }
            format!("{id:?} moved to {parent:?}")
        }
        9 => {
            let texts: Vec<NodeId> = all.iter().copied().filter(|id| document.text(*id).is_some()).collect();
            if !texts.is_empty() {
                let text = random.pick(&["", "b", "\u{5d1}"]);
                *document.data_mut(random.pick(&texts)).unwrap() = NodeData::Text(text.into());
            }
            "text".into()
        }
        10 => {
            let extra = document.element_mut(id).unwrap().extra_mut();
            match random.below(3) {
                0 => extra.checked = Some(!extra.checked.unwrap_or(false)),
                1 => extra.value = Some(random.pick(&["", "v"]).into()),
                _ => extra.indeterminate = !extra.indeterminate,
            }
            format!("state of {id:?}")
        }
        _ => {
            let mut one = || (random.below(3) != 0).then(|| random.pick(&elements));
            let now = Interaction {
                hovered: one(),
                active: one(),
                focused: one(),
                focus_visible: true,
                target: one(),
            };
            document.set_interaction(now);
            format!("{now:?}")
        }
    }
}

fn run(seed: u64) -> Result<(), (usize, String)> {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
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
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(40);
    let first = std::env::var("FIRST").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let failures = (first..first + seeds).filter_map(|seed| run(seed).err());
    if let Some((_, shortest)) = failures.min_by_key(|(count, _)| *count) {
        panic!("{shortest}");
    }
}
