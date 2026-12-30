//! The old viewport stays above the live document until the animations end.

use super::*;
use spook_animation::PlayState;
use spook_css::filter::BlendMode;
use spook_css::{PseudoElement, ViewGroup};
use spook_graphics::{Rasterizer, Scene, Snapshot};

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

    fn transition_parts(&self, transition: &Transition) -> Option<Vec<(PseudoElement, Rc<ComputedStyle>)>> {
        let styles = self.styles.borrow();
        let generated = &styles.map().get(&transition.root)?.generated;
        let name = generated.view_name.as_deref()?;
        let classes = generated.view_classes.as_deref().unwrap_or_default();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let target = ViewGroup::new(0, name, classes);
        styles.view_group(&self.document.borrow(), &target, &units, true)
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
            .then(|| self.transition_parts(&transition))
            .flatten()
            .and_then(|parts| parts.into_iter().find(|(p, _)| *p == part).map(|(_, style)| style));
        self.transition.set(Some(transition));
        style
    }

    pub fn draw_transition(&self, scene: &mut Scene) {
        let Some(transition) = self.transition.take() else { return };
        if transition.parts.is_empty() {
            transition.old.draw(&mut scene.over, 1.0);
        } else if let Some(parts) = self.transition_parts(&transition) {
            self.draw_pair(scene, &transition, &parts);
        }
        scene.over.finish();
        self.transition.set(Some(transition));
    }

    fn draw_pair(
        &self,
        scene: &mut Scene,
        transition: &Transition,
        parts: &[(PseudoElement, Rc<ComputedStyle>)],
    ) {
        let [ancestors @ .., (PseudoElement::ViewOld(0), old), (PseudoElement::ViewNew(0), new)] = parts
        else {
            return;
        };
        // Complementary fades need only the old image over the live scene.
        if parts.iter().all(|(_, style)| !style.is_transformed()) {
            transition.old.draw(&mut scene.over, old.opacity);
            return;
        }
        // Capture before adding any overlay, so the incoming image stays live
        // and never includes the outgoing image or browser scrollbars.
        let Viewport { width, height, .. } = transition.viewport;
        let mut rasterizer = Rasterizer::new(self.fonts.glyphs());
        let Some(current) = Snapshot::capture(scene, &mut rasterizer, [width, height], self.scale.get())
        else {
            transition.old.draw(&mut scene.over, old.opacity);
            return;
        };
        // The new pixels are now in the pair. Keep the canvas background
        // behind it without painting another, stationary copy of the page.
        let mut empty = DisplayList::default();
        empty.finish();
        scene.list = empty.into();
        let over = &mut scene.over;
        let push = |over: &mut DisplayList, style: &ComputedStyle| {
            if let Some(transform) = &style.transform {
                over.items.push(DisplayItem::PushTransform(transform.matrix(width, height)));
            }
        };
        over.items.push(DisplayItem::PushBlend(BlendMode::Normal));
        for (_, style) in ancestors {
            push(over, style);
        }
        for (image, style) in [(&transition.old, old), (&current, new)] {
            over.items.push(DisplayItem::PushBlend(style.blend_mode));
            push(over, style);
            image.draw(over, style.opacity);
            if style.transform.is_some() {
                over.items.push(DisplayItem::Pop);
            }
            over.items.push(DisplayItem::Pop);
        }
        for (_, style) in ancestors {
            if style.transform.is_some() {
                over.items.push(DisplayItem::Pop);
            }
        }
        over.items.push(DisplayItem::Pop);
    }
}
