//! Random documents that change at random, for tests of what is kept from one
//! state to the next.

use spook_dom::{Attribute, Document, Interaction, Namespace, NodeData, NodeId, ShadowOptions};

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % end
    }

    pub fn pick<T: Copy>(&mut self, all: &[T]) -> T {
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
        "reversed",
        "start",
        "exportparts",
        "value",
        "contenteditable",
        "viewBox",
        "hidden",
        "selected",
        "open",
        "stretchy",
        "displaystyle",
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
        "width" | "start" => "20".into(),
        "stretchy" | "displaystyle" => random.pick(&["true", "false"]).into(),
        "viewBox" => random.pick(&["0 0 10 8", "0 0 50 10"]).into(),
        _ => random.pick(&["v", "w", ""]).into(),
    };
    (name, value)
}

/// A part of a formula.
fn term(document: &mut Document, random: &mut Random, depth: usize) -> NodeId {
    let names = ["mo", "mo", "mi", "mtext", "mspace", "mrow", "msub", "mfrac", "msqrt", "munder"];
    let name = random.pick(&names[..if depth > 2 { 5 } else { 10 }]);
    let attributes = match random.below(4) {
        0 => vec![Attribute::new("stretchy", "true")],
        1 => vec![Attribute::new("width", "20")],
        _ => Vec::new(),
    };
    let id = document.create_element(name, attributes);
    document.element_mut(id).unwrap().namespace = Namespace::MathMl;
    let count = if names[..4].contains(&name) { 0 } else { 2 };
    for _ in 0..count {
        let inner = term(document, random, depth + 1);
        document.append(id, inner);
    }
    if count == 0 && name != "mspace" {
        let text = document.create_text(random.pick(&["+", "(", "x", "-"]));
        document.append(id, text);
    }
    id
}

pub fn element(document: &mut Document, random: &mut Random) -> NodeId {
    let name = random.pick(&[
        "p", "div", "span", "input", "fieldset", "slot", "x-a", "x-a", "textarea", "bdi", "select", "option",
        "option", "svg", "svg", "legend", "details", "summary", "br", "math", "math", "ol", "li", "li",
    ]);
    let attributes = (0..random.below(3)).map(|_| attribute(random));
    let mut attributes: Vec<Attribute> =
        attributes.map(|(name, value)| Attribute::new(name, value)).collect();
    attributes.dedup_by(|a, b| a.name == b.name);
    let id = document.create_element(name, attributes);
    if name == "svg" {
        document.element_mut(id).unwrap().namespace = Namespace::Svg;
        if random.below(2) == 0 {
            let foreign = document.create_element("foreignObject", Vec::new());
            document.element_mut(foreign).unwrap().namespace = Namespace::Svg;
            let inner = element(document, random);
            document.append(foreign, inner);
            document.append(id, foreign);
        }
    }
    if name == "math" {
        document.element_mut(id).unwrap().namespace = Namespace::MathMl;
        for _ in 0..random.below(4) {
            let term = term(document, random, 0);
            document.append(id, term);
        }
    }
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

/// Changes something below `top`, and says what.
pub fn change(document: &mut Document, random: &mut Random, top: NodeId, loose: &mut Vec<NodeId>) -> String {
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
                keyboard_active: one(),
                focused: one(),
                focus_visible: true,
                target_changes: document.interaction().target_changes,
            };
            let target = one();
            document.set_interaction(now);
            document.set_target(document.root(), target);
            format!("{now:?} and {target:?} as the target")
        }
    }
}

/// Runs a test for as many seeds as `SEEDS` says, from `FIRST` on, and fails
/// with the shortest list of changes that shows a mistake.
pub fn run_all(run: impl Fn(u64) -> Result<(), (usize, String)>) {
    let number = |name: &str| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
    let first = number("FIRST").unwrap_or(1);
    let failures = (first..first + number("SEEDS").unwrap_or(40)).filter_map(|seed| run(seed).err());
    if let Some((_, shortest)) = failures.min_by_key(|(count, _)| *count) {
        panic!("{shortest}");
    }
}
