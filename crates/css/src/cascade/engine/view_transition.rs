//! Rules for one named group in the tree above the document.

use super::*;

thread_local! {
    static DEFAULTS: Stylesheet = parse_stylesheet(include_str!("view_transition.css"));
}

/// Dynamic UA declarations and keyframes for a single pair of pictures.
pub struct ViewGroup {
    pub index: u16,
    pub name: Rc<str>,
    pub classes: Rc<[Rc<str>]>,
    pub old: bool,
    pub new: bool,
    pub alone: bool,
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
            style: Vec::new(),
            movement: None,
        }
    }

    pub fn place(&mut self, old: Option<[f32; 4]>, new: Option<[f32; 4]>) {
        self.old = old.is_some();
        self.new = new.is_some();
        let geometry = |[x, y, w, h]: [f32; 4]| {
            parse_declarations(&format!("width:{w}px;height:{h}px;transform:translate({x}px,{y}px)"))
        };
        self.style = new.or(old).map_or_else(Vec::new, geometry);
        self.movement = old.zip(new).map(|(from, to)| {
            self.style.extend(parse_declarations("animation-name:-ua-view-transition-group"));
            let frame = |offset, rect| Keyframe {
                offset,
                easing: None,
                composite: None,
                declarations: geometry(rect).into(),
            };
            Rc::from([frame(0.0, from), frame(1.0, to)])
        });
    }

    pub fn keyframes(&self, name: &str) -> Option<Rc<[Keyframe]>> {
        if name == "-ua-view-transition-group" { self.movement.clone() } else { None }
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
            let mut matched = Vec::new();
            for (index, rule) in sheet.rules.iter().enumerate() {
                if rule.selectors.0.iter().any(applies) && rule.media.iter().all(|m| m.matches(viewport)) {
                    let rank =
                        key(Origin::UserAgent, false, 0, false, UNLAYERED, Specificity::default(), index);
                    matched.extend(rule.declarations.iter().map(|d| (rank, d)));
                }
            }
            if kind == "view-transition-group" {
                let rank = key(
                    Origin::UserAgent,
                    false,
                    0,
                    false,
                    UNLAYERED,
                    Specificity::default(),
                    sheet.rules.len(),
                );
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
