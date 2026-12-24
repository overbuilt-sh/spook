//! The old viewport stays above the live document until the animations end.

use super::*;
use spook_animation::PlayState;
use spook_css::PseudoElement;
use spook_graphics::{Rasterizer, Snapshot};

pub(super) struct Transition {
    root: NodeId,
    viewport: Viewport,
    old: Snapshot,
    parts: Vec<(PseudoElement, Rc<ComputedStyle>)>,
}

impl View {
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
        let document = self.document.borrow();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let styles = self.styles.borrow();
        let Some(style) = styles.map().get(&root) else { return false };
        let classes = style.generated.view_classes.as_deref().unwrap_or_default();
        let Some(group) = styles.view_group(&document, "root", classes, &units, false) else {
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

    pub fn draw_transition(&self, over: &mut DisplayList) {
        let Some(transition) = self.transition.take() else { return };
        let opacity = if transition.parts.is_empty() {
            1.0
        } else {
            let styles = self.styles.borrow();
            let classes =
                styles.map().get(&transition.root).and_then(|s| s.generated.view_classes.as_deref());
            let units = |font: &_, unit| self.fonts.unit(font, unit);
            let group =
                styles.view_group(&self.document.borrow(), "root", classes.unwrap_or_default(), &units, true);
            group
                .and_then(|parts| parts.into_iter().find(|(p, _)| *p == PseudoElement::ViewOld))
                .map_or(0.0, |(_, style)| style.opacity)
        };
        transition.old.draw(over, opacity);
        over.finish();
        self.transition.set(Some(transition));
    }
}
