//! Rules for one named group in the tree above the document.

use super::*;
use crate::cssom::quoted;

/// What the animation of a group is called, before its own name.
const MOVEMENT: &str = "-ua-view-transition-group-anim-";

thread_local! {
    static DEFAULTS: Stylesheet = parse_stylesheet(include_str!("view_transition.css"));
    /// What a pair with both pictures gets, so that the same pixels in both add
    /// up to themselves: on the pair, the old picture and the new one.
    static PAIR: [Rc<[Declaration]>; 4] = [
        "isolation:isolate",
        "animation-name:-ua-view-transition-fade-out,-ua-mix-blend-mode-plus-lighter",
        "animation-name:-ua-view-transition-fade-in,-ua-mix-blend-mode-plus-lighter",
        // A picture that is not there.
        "animation-name:none",
    ]
    .map(|css| parse_declarations(css).into());
}

/// The box of a captured element: its size, the way from its corner to the
/// window, and the properties that its group gets from it.
#[derive(Clone)]
pub struct ViewBox {
    size: [f32; 2],
    matrix: [f32; 6],
    backdrop: Option<String>,
    others: String,
}

impl ViewBox {
    pub fn new(size: [f32; 2], matrix: [f32; 6], style: &ComputedStyle) -> Self {
        let mut others = String::new();
        for name in ["writing-mode", "direction", "text-orientation", "mix-blend-mode", "color-scheme"] {
            if let Some(value) = style.value_text(name) {
                others.extend([name, ":", &value, ";"]);
            }
        }
        let backdrop = style.value_text("backdrop-filter").filter(|value| value != "none");
        Self { size, matrix, backdrop, others }
    }

    /// Without anything but the place.
    fn plain([x, y, width, height]: [f32; 4]) -> Self {
        let matrix = [1.0, 0.0, 0.0, 1.0, x, y];
        Self { size: [width, height], matrix, backdrop: None, others: String::new() }
    }

    fn geometry(&self) -> String {
        let ([w, h], [a, b, c, d, e, f]) = (self.size, self.matrix);
        // The group turns around its middle, and this goes by the corner.
        let [x, y] = [w / 2.0, h / 2.0];
        let (e, f) = (e + a * x + c * y - x, f + b * x + d * y - y);
        let backdrop = self.backdrop.as_deref().unwrap_or("none");
        format!(
            "width:{w}px;height:{h}px;transform:matrix({a},{b},{c},{d},{e},{f});backdrop-filter:{backdrop};"
        )
    }
}

/// Dynamic UA declarations and keyframes for a single pair of pictures.
pub struct ViewGroup {
    pub index: u16,
    pub name: Rc<str>,
    pub classes: Rc<[Rc<str>]>,
    pub old: bool,
    pub new: bool,
    pub alone: bool,
    /// Whether this is about a picture that the group does not have.
    pub lacks: bool,
    style: Vec<Declaration>,
    movement: Option<Rc<[Keyframe]>>,
}

impl ViewGroup {
    pub fn new(index: u16, name: &str, classes: &[Rc<str>]) -> Self {
        Self {
            index,
            name: name.into(),
            classes: classes.into(),
            old: true,
            new: true,
            alone: true,
            lacks: false,
            style: Vec::new(),
            movement: None,
        }
    }

    pub fn place(&mut self, old: Option<[f32; 4]>, new: Option<[f32; 4]>) {
        let [old, new] = [old, new].map(|area| area.map(ViewBox::plain));
        self.place_boxes(old.as_ref(), new.as_ref());
    }

    /// Goes from where the old box was to where the new one is by now.
    pub fn place_boxes(&mut self, old: Option<&ViewBox>, new: Option<&ViewBox>) {
        self.old = old.is_some();
        self.new = new.is_some();
        let style = |one: &ViewBox| parse_declarations(&(one.geometry() + &one.others));
        self.style = new.or(old).map_or_else(Vec::new, style);
        self.movement = old.zip(new).map(|(from, _)| {
            let name = quoted(&format!("{MOVEMENT}{}", self.name));
            self.style.extend(parse_declarations(&format!("animation-name:{name}")));
            let frame = |offset, declarations| Keyframe {
                offset,
                range: None,
                easing: None,
                composite: None,
                declarations,
            };
            // It ends wherever the new box is then.
            Rc::from([frame(0.0, parse_declarations(&from.geometry()).into()), frame(1.0, Rc::from([]))])
        });
    }

    pub fn keyframes(&self, name: &str) -> Option<Rc<[Keyframe]>> {
        let own = name.strip_prefix(MOVEMENT)?;
        if own == &*self.name { self.movement.clone() } else { None }
    }
}

impl StyleEngine {
    pub fn view_keyframes(
        &self,
        document: &Document,
        node: NodeId,
        name: &str,
        viewport: Viewport,
    ) -> Option<Rc<[Keyframe]>> {
        self.keyframes(document, node, name, viewport).or_else(|| {
            DEFAULTS.with(|sheet| {
                sheet.keyframes.iter().find(|rule| &*rule.name == name).map(|rule| rule.frames.clone())
            })
        })
    }

    pub(in crate::cascade) fn view_rules(
        &self,
        document: &Document,
        root: NodeId,
        (active, viewport): (&[bool], Viewport),
        kind: &str,
        group: &ViewGroup,
    ) -> Vec<Declaration> {
        let tree = Tree::new(document);
        let applies = |selector: &Selector| {
            let Some(Reach::ViewTransition { kind: part, name, classes, only_child }) =
                selector.subject.reach.as_deref()
            else {
                return false;
            };
            let alone = match kind {
                "view-transition-group" => group.alone,
                "view-transition-old" => !group.new,
                "view-transition-new" => !group.old,
                _ => true,
            };
            part == kind
                && (!only_child || alone)
                && name.as_ref().is_none_or(|name| name == &*group.name)
                && classes.iter().all(|class| group.classes.iter().any(|tag| &**tag == class))
        };
        DEFAULTS.with(|sheet| {
            let both = PAIR.with(|[isolated, out, into, still]| match kind {
                "view-transition-old" | "view-transition-new" if group.lacks => still.clone(),
                _ if group.movement.is_none() => Rc::default(),
                "view-transition-image-pair" => isolated.clone(),
                "view-transition-old" => out.clone(),
                "view-transition-new" => into.clone(),
                _ => Rc::default(),
            });
            let mut matched = Vec::new();
            for (index, rule) in sheet.rules.iter().enumerate() {
                if rule.selectors.0.iter().any(applies) && rule.media.iter().all(|m| m.matches(viewport)) {
                    let rank =
                        key(Origin::UserAgent, false, 0, false, UNLAYERED, Specificity::default(), index);
                    matched.extend(rule.declarations.iter().map(|d| (rank, d)));
                }
            }
            let after = sheet.rules.len();
            let rank = key(Origin::UserAgent, false, 0, false, UNLAYERED, Specificity::default(), after);
            matched.extend(both.iter().map(|d| (rank, d)));
            if kind == "view-transition-group" {
                matched.extend(group.style.iter().map(|d| (rank, d)));
            }
            for index in self.blocks.iter().flat_map(|block| block.rules.clone()) {
                let rule = &self.rules[index];
                if active[index]
                    && applies(&rule.selector)
                    && let Some(near) =
                        rule.proximity(&tree, root, || matches_around(&rule.selector, &tree, root))
                {
                    self.declarations((index as u32, 0, near), &mut matched);
                }
            }
            cascade(&mut matched).into_iter().cloned().collect()
        })
    }
}
