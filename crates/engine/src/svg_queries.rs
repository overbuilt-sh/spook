//! What scripts ask about SVG elements.

use crate::laid::Laid;
use crate::view::View;
use spook_bindings::{Rect, Side, SvgLetter};
use spook_css::{ComputedStyle, LineHeight};
use spook_dom::{Document, Namespace, NodeId};
use spook_layout::{FragmentContent, svg_size};
use spook_svg::{
    Area, IDENTITY, Letter, Matrix, Placed, Scene, multiply, outermost, transform_area, view_box,
};
use spook_text::{FontUnit, TextShaper};
use std::rc::Rc;

pub fn rect(area: Area) -> Rect {
    let [x, y, width, height] = area.map(f64::from);
    Rect { x, y, width, height }
}

pub fn letter(letter: Letter) -> SvgLetter {
    SvgLetter {
        start: letter.start.map(f64::from),
        end: letter.end.map(f64::from),
        area: rect(letter.area),
        corners: letter.corners.map(|corner| corner.map(f64::from)),
        // The steps to radians and back are not exact.
        angle: (f64::from(letter.angle).to_degrees() * 1e4).round() / 1e4,
        advance: letter.advance.into(),
        origin: (letter.origin.0, letter.origin.1 as u32),
    }
}

/// The size of an `<svg>` that has no box, as far as it is known.
fn own_size(document: &Document, node: NodeId, style: Option<&ComputedStyle>) -> [f32; 2] {
    let natural = document.element(node).map(svg_size).unwrap_or_default();
    let own = style.map(|style| [style.width.resolve(0.0), style.height.resolve(0.0)]).unwrap_or_default();
    [own[0].or(natural.width).unwrap_or(0.0), own[1].or(natural.height).unwrap_or(0.0)]
}

impl View {
    /// Asks about an SVG element that is where `placed` says. The place of the
    /// outermost `<svg>` in the page does not count.
    pub fn ask<T>(&self, node: NodeId, run: impl FnOnce(&Scene, &Placed) -> T) -> Option<T> {
        self.ask_in(node, false, run).map(|(answer, _)| answer)
    }

    /// Also tells how to get from the outermost `<svg>` to the viewport.
    fn ask_in<T>(
        &self,
        node: NodeId,
        needs_size: bool,
        run: impl FnOnce(&Scene, &Placed) -> T,
    ) -> Option<(T, Matrix)> {
        self.update_styles();
        self.ask_laid(node, needs_size, None, true, run)
    }

    /// The same without bringing styles up to date, or boxes if there are some.
    fn ask_laid<T>(
        &self,
        node: NodeId,
        needs_size: bool,
        laid: Option<&Rc<Laid>>,
        may_load: bool,
        run: impl FnOnce(&Scene, &Placed) -> T,
    ) -> Option<(T, Matrix)> {
        let outer = outermost(&self.document.borrow(), node);
        let is_svg = |document: &Document| {
            document.element(outer).is_some_and(|e| e.name == "svg" && e.namespace == Namespace::Svg)
        };
        // The size does not matter to what is in a `viewBox`.
        let needs_box = {
            let document = self.document.borrow();
            let has_box = || document.element(outer).and_then(view_box).is_some_and(|b| b[2] * b[3] > 0.0);
            self.styles.borrow().map().get(&outer).is_some()
                && is_svg(&document)
                && (needs_size || !has_box())
        };
        let mut place = None;
        if needs_box {
            let laid = laid.map_or_else(|| self.laid(), Rc::clone);
            let found = laid.locate(&self.document.borrow(), outer);
            place = found.and_then(|(fragment, mut matrix, link)| {
                let FragmentContent::Replaced { area, .. } = &fragment.content else { return None };
                let [x, y] = laid.movers.on_window(link, self.scroll.get());
                (matrix[4], matrix[5]) = (matrix[4] + x, matrix[5] + y);
                Some(([area.x, area.y, area.width, area.height], matrix))
            });
        }
        let document = self.document.borrow();
        let page = self.styles.borrow();
        let style = page.map().get(&outer);
        let (area, matrix) = place.unwrap_or_else(|| {
            let [width, height] = own_size(&document, outer, style.map(|style| &**style));
            ([0.0, 0.0, width, height], IDENTITY)
        });
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let detached = style.is_none().then(|| page.detached(&document, outer, &units));
        let answer = self.with_pictures(&document, detached.as_ref(), may_load, |scene, _| {
            scene.placed(node, area).map(|placed| run(scene, &placed))
        });
        Some((answer?, matrix))
    }

    /// The box around an element in an `<svg>`, relative to the viewport.
    pub fn svg_box(&self, node: NodeId) -> Option<Rect> {
        self.update_styles();
        self.box_of(node, None, true)
    }

    /// The same in a layout, even if there should be another one by now.
    pub fn svg_box_in(&self, laid: &Rc<Laid>, node: NodeId, may_load: bool) -> Option<Rect> {
        self.box_of(node, Some(laid), may_load)
    }

    fn box_of(&self, node: NodeId, laid: Option<&Rc<Laid>>, may_load: bool) -> Option<Rect> {
        let area = |scene: &Scene, placed: &Placed| {
            let is_inside = placed.outermost != node && scene.is_rendered(node);
            is_inside.then(|| (scene.script_bounds(node, placed.view, false), placed.inner))
        };
        let (found, page) = self.ask_laid(node, true, laid, may_load, area)?;
        let (area, matrix) = found?;
        Some(rect(transform_area(multiply(page, matrix), area)))
    }

    pub fn svg_matrix_of(&self, node: NodeId, to_page: bool) -> Matrix {
        let pick = |_: &Scene, placed: &Placed| if to_page { placed.inner } else { placed.nearest };
        match self.ask_in(node, true, pick) {
            Some((matrix, page)) if to_page => multiply(page, matrix),
            Some((matrix, _)) => matrix,
            None => IDENTITY,
        }
    }

    /// How many pixels a unit is for the attributes of an element.
    pub fn unit(&self, node: Option<NodeId>, unit: &str, side: Side) -> f32 {
        let viewport = self.current_viewport();
        let [width, height] = [viewport.width, viewport.height];
        match unit.trim_start_matches(['s', 'l', 'd']) {
            "vw" | "vi" => return width / 100.0,
            "vh" | "vb" => return height / 100.0,
            "vmin" => return width.min(height) / 100.0,
            "vmax" => return width.max(height) / 100.0,
            _ => {}
        }
        if unit == "%" {
            let size = node.and_then(|node| self.percentage_basis(node)).unwrap_or([100.0; 2]);
            return match side {
                Side::Width => size[0],
                Side::Height => size[1],
                Side::Both => size[0].hypot(size[1]) / std::f32::consts::SQRT_2,
            } / 100.0;
        }
        let usual = ComputedStyle::default();
        let measure = |style: &ComputedStyle, unit: &str| {
            let font = style.font();
            match unit {
                "em" => style.font_size,
                "ex" => self.fonts.unit(&font, FontUnit::X),
                "ch" => self.fonts.unit(&font, FontUnit::Zero),
                "ic" => self.fonts.unit(&font, FontUnit::Ideograph),
                "cap" => self.fonts.unit(&font, FontUnit::Capital),
                _ => match style.line_height {
                    LineHeight::Normal => self.fonts.unit(&font, FontUnit::Line),
                    LineHeight::Number(number) => number * style.font_size,
                    LineHeight::Px(height) => height,
                },
            }
        };
        if let Some(own) = unit.strip_prefix('r') {
            let document = self.document.borrow();
            let root = document.children(self.root).find(|node| document.element(*node).is_some());
            let root = root.and_then(|root| self.style_of(root));
            let root = root.as_deref().unwrap_or(&usual);
            return measure(root, own) / root.scale;
        }
        if let Some(style) = node.and_then(|node| self.style_of(node)) {
            return measure(&style, unit);
        }
        let measured = node.and_then(|node| {
            self.ask(node, |scene, _| scene.styles.get(&node).map(|style| measure(style, unit))).flatten()
        });
        measured.unwrap_or_else(|| measure(&usual, unit))
    }

    /// What percentages in the attributes of an element refer to.
    fn percentage_basis(&self, node: NodeId) -> Option<[f32; 2]> {
        let (size, outermost) =
            self.ask(node, |_, placed| (placed.view.viewport, placed.outermost == node))?;
        if !outermost {
            return Some(size);
        }
        // The outermost one is part of the page.
        let place = self.laid().place(&self.document.borrow(), node);
        let viewport = self.current_viewport();
        Some([place.map_or(viewport.width, |place| place.around), viewport.height])
    }
}
