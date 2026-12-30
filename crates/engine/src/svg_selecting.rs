//! Selecting the text of SVG elements, which has a place of its own for each
//! letter.

use crate::view::View;
use spook_bindings::{Point, TextPlace};
use spook_css::UserSelect;
use spook_dom::{Document, Element, Namespace, NodeId};
use spook_svg::{Letter, Matrix, multiply, outermost};

fn is_text(element: &Element) -> bool {
    element.namespace == Namespace::Svg && element.name == "text"
}

/// The `<text>` element that a node is in.
pub fn text_around(document: &Document, node: NodeId) -> Option<NodeId> {
    let is_svg = |node: &NodeId| document.element(*node).is_none_or(|e| e.namespace == Namespace::Svg);
    let mut around = std::iter::once(node).chain(document.ancestors(node)).take_while(is_svg);
    around.find(|node| document.element(*node).is_some_and(is_text))
}

/// Where a point is in the box of a letter, in parts of it along its line, and
/// how many pixels it is away from that.
fn find(letter: &Letter, matrix: Matrix, point: [f32; 2]) -> Option<(f32, f32)> {
    let [corner, across, _, down] = letter.corners;
    let own = [across[0] - corner[0], across[1] - corner[1], down[0] - corner[0], down[1] - corner[1]];
    let own = multiply(matrix, [own[0], own[1], own[2], own[3], corner[0], corner[1]]);
    let [x, y] = spook_svg::place(spook_svg::invert(own)?, point);
    let nearest = spook_svg::place(own, [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
    // From the right if the letter is read from there.
    let forward = [letter.end[0] - letter.start[0], letter.end[1] - letter.start[1]];
    let is_reversed = forward[0] * (across[0] - corner[0]) + forward[1] * (across[1] - corner[1]) < 0.0;
    let along = if is_reversed { 1.0 - x } else { x };
    Some((along, (nearest[0] - point[0]).hypot(nearest[1] - point[1])))
}

impl View {
    /// The place in the text of an `<svg>` that is nearest to a point, which is
    /// over this element.
    pub fn svg_text_place(&self, hit: NodeId, point: [f32; 2]) -> Option<TextPlace> {
        let roots: Vec<NodeId> = {
            let document = self.document.borrow();
            document.element(hit).filter(|element| element.namespace == Namespace::Svg)?;
            match text_around(&document, hit) {
                Some(text) => vec![text],
                None => {
                    let all = document.descendants(outermost(&document, hit));
                    all.filter(|node| document.element(*node).is_some_and(is_text)).collect()
                }
            }
        };
        let mut best: Option<(f32, Point, bool)> = None;
        for root in roots {
            let letters = self.ask(root, |scene, placed| scene.letters(root, placed.view));
            let matrix = self.svg_matrix_of(root, true);
            for letter in letters.unwrap_or_default().into_iter().flatten() {
                let Some((along, far)) = find(&letter, matrix, point) else { continue };
                if best.is_none_or(|(least, ..)| far < least) && self.is_selectable(letter.origin.0) {
                    best = Some((far, (letter.origin.0, letter.origin.1 as u32), along > 0.5));
                }
            }
        }
        let (_, under, is_after) = best?;
        let length = {
            let document = self.document.borrow();
            let mut units = document.text(under.0)?.encode_utf16().skip(under.1 as usize);
            let is_pair = units.next().is_some_and(|unit| (0xd800..0xdc00).contains(&unit));
            1 + u32::from(is_pair)
        };
        let nearest = (under.0, under.1 + if is_after { length } else { 0 });
        Some(TextPlace { nearest, under })
    }

    fn is_selectable(&self, text: NodeId) -> bool {
        let parent = self.document.borrow().parent(text);
        parent
            .and_then(|parent| self.style_of(parent))
            .is_some_and(|s| s.used_user_select != UserSelect::None)
    }
}
