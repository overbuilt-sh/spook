//! The old viewport stays above the live document until the animations end.

use super::*;
use spook_animation::PlayState;
use spook_css::{PseudoElement, ViewGroup};
use spook_graphics::{Rasterizer, Snapshot};

pub(super) struct Transition {
    root: NodeId,
    viewport: Viewport,
    old: Snapshot,
    parts: Vec<(PseudoElement, Rc<ComputedStyle>)>,
}

impl View {
    fn unique_view_names(&self, root: NodeId) -> bool {
        let laid = self.laid();
        let document = self.document.borrow();
        let styles = self.styles.borrow();
        let mut names = std::collections::HashSet::new();
        for (node, style) in styles.map().iter() {
            let Some(name) = style.generated.view_name.as_deref() else { continue };
            if name.eq_ignore_ascii_case("match-element")
                || name.eq_ignore_ascii_case("auto")
                || style.display == Display::None
                || (node != root && laid.places(&document, node).len() != 1)
            {
                continue;
            }
            if !names.insert(name) {
                return false;
            }
        }
        true
    }

    pub fn capture_transition(&self) -> bool {
        if self.around.is_some() {
            return false;
        }
        let root = {
            let document = self.document.borrow();
            document.children(self.root).find(|id| document.element(*id).is_some())
        };
        let Some(root) = root else { return false };
        let viewport = self.current_viewport();
        let frame = self.frame();
        if !self.unique_view_names(root) {
            return false;
        }
        let list = if self.has_embedded() { self.drawing() } else { frame.painting.list.clone() };
        let scene = spook_graphics::Scene::new(list, frame.painting.background, self.page_scroll());
        let size = [viewport.width, viewport.height];
        let mut rasterizer = Rasterizer::new(self.fonts.glyphs());
        let Some(old) = Snapshot::capture(&scene, &mut rasterizer, size, self.scale.get()) else {
            return false;
        };
        self.transition.set(Some(Box::new(Transition { root, viewport, old, parts: Vec::new() })));
        self.surface_changed();
        true
    }

    pub fn activate_transition(&self) -> bool {
        let Some(mut transition) = self.transition.take() else { return false };
        self.surface_changed();
        if self.current_viewport() != transition.viewport {
            return false;
        }
        self.update_styles();
        let root = transition.root;
        if !self.unique_view_names(root) {
            return false;
        }
        let document = self.document.borrow();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let styles = self.styles.borrow();
        let Some(style) = styles.map().get(&root) else { return false };
        let Some(name) = style.generated.view_name.as_deref() else { return true };
        let classes = style.generated.view_classes.as_deref().unwrap_or_default();
        let target = ViewGroup::new(0, name, classes);
        let Some(group) = styles.view_group(&document, &target, &units, false) else {
            return false;
        };
        let engine = self.sheets.borrow_mut().engine(self.root);
        let find = |name: &str| engine.view_keyframes(&document, root, name, transition.viewport);
        for (part, style) in &group {
            let mut animations = self.motion.animations.borrow_mut();
            animations.restyle_one((root, Some(*part)), None, Some(style), false, &find);
        }
        transition.parts = group;
        self.transition.set(Some(transition));
        self.wake_for_frame();
        true
    }

    pub fn transition_running(&self) -> bool {
        let Some(transition) = self.transition.take() else { return false };
        let animations = self.motion.animations.borrow();
        let running = animations.of(transition.root).iter().any(|handle| {
            let animation = handle.borrow();
            let part = animation.target.and_then(|(_, part)| part);
            transition.parts.iter().any(|(known, _)| Some(*known) == part)
                && matches!(animation.play_state(animations.now()), PlayState::Running | PlayState::Paused)
        });
        self.transition.set(Some(transition));
        running
    }

    pub fn end_transition(&self) {
        let Some(transition) = self.transition.take() else { return };
        let mut animations = self.motion.animations.borrow_mut();
        for (part, _) in transition.parts {
            animations.restyle_one((transition.root, Some(part)), None, None, true, &|_| None);
        }
        self.surface_changed();
    }

    fn transition_part(&self, transition: &Transition, part: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let styles = self.styles.borrow();
        let generated = &styles.map().get(&transition.root)?.generated;
        let name = generated.view_name.as_deref()?;
        let classes = generated.view_classes.as_deref().unwrap_or_default();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let target = ViewGroup::new(0, name, classes);
        let group = styles.view_group(&self.document.borrow(), &target, &units, true)?;
        group.into_iter().find(|(p, _)| *p == part).map(|(_, style)| style)
    }

    pub(super) fn transition_style(&self, node: NodeId, pseudo: &str) -> Option<Rc<ComputedStyle>> {
        let part = match pseudo {
            "view-transition" => PseudoElement::ViewTransition,
            "view-transition-group(root)" => PseudoElement::ViewGroup(0),
            "view-transition-image-pair(root)" => PseudoElement::ViewPair(0),
            "view-transition-old(root)" => PseudoElement::ViewOld(0),
            "view-transition-new(root)" => PseudoElement::ViewNew(0),
            _ => return None,
        };
        let transition = self.transition.take()?;
        let style = (node == transition.root && !transition.parts.is_empty())
            .then(|| self.transition_part(&transition, part))
            .flatten();
        self.transition.set(Some(transition));
        style
    }

    pub fn draw_transition(&self, over: &mut DisplayList) {
        let Some(transition) = self.transition.take() else { return };
        let opacity = if transition.parts.is_empty() {
            1.0
        } else {
            self.transition_part(&transition, PseudoElement::ViewOld(0)).map_or(0.0, |style| style.opacity)
        };
        transition.old.draw(over, opacity);
        over.finish();
        self.transition.set(Some(transition));
    }
}
