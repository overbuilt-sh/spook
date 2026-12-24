//! Rules for one named group in the tree above the document.

use super::*;

thread_local! {
    static DEFAULTS: Stylesheet = parse_stylesheet(include_str!("view_transition.css"));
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
        group: &str,
        tags: &[Rc<str>],
    ) -> Vec<Declaration> {
        let tree = Tree::new(document);
        let applies = |selector: &Selector| {
            let Some(Reach::ViewTransition { kind: part, name, classes, only_child }) =
                selector.subject.reach.as_deref()
            else {
                return false;
            };
            part == kind
                && (!only_child || !matches!(kind, "view-transition-old" | "view-transition-new"))
                && name.as_ref().is_none_or(|name| name == group)
                && classes.iter().all(|class| tags.iter().any(|tag| &**tag == class))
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
