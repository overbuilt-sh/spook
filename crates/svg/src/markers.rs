//! Markers: <https://svgwg.org/svg2-draft/painting.html#Markers>

use crate::matrix::{Matrix, invert, multiply, rotation, scale_of, translation};
use crate::measure::raise;
use crate::paint::{Painter, Paints, unit, without_transforms};
use crate::scene::{View, Viewport, diagonal, view_box};
use spook_css::path::segments;
use spook_css::svg::{SvgProperty as P, SvgValue, leading_number};
use spook_dom::{Element, NodeId};
use spook_layout::outlines::outline;
use spook_text::OutlineCommand;

type Point = [f32; 2];

/// A corner of a path, with the directions in which it is reached and left.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Vertex {
    at: Point,
    before: Option<Point>,
    after: Option<Point>,
}

impl Vertex {
    /// The direction halfway between the two, in radians.
    fn angle(&self) -> f32 {
        let of = |[x, y]: Point| y.atan2(x);
        match (self.before.map(of), self.after.map(of)) {
            (Some(a), Some(b)) => {
                let (x, y) = (a.cos() + b.cos(), a.sin() + b.sin());
                // Straight back is a quarter turn from both.
                if x.hypot(y) < 1e-4 { a - std::f32::consts::FRAC_PI_2 } else { y.atan2(x) }
            }
            (a, b) => a.or(b).unwrap_or(0.0),
        }
    }
}

/// Adds the end of a line or curve through some points.
fn go(vertices: &mut Vec<Vertex>, points: &[Point]) {
    let mut directions =
        points.windows(2).map(|p| [p[1][0] - p[0][0], p[1][1] - p[0][1]]).filter(|d| *d != [0.0; 2]);
    let first = directions.next();
    let before = directions.next_back().or(first);
    if let Some(last) = vertices.last_mut() {
        last.after = first;
    }
    vertices.extend(points.last().map(|at| Vertex { at: *at, before, after: None }));
}

fn vertices(path: &[OutlineCommand]) -> Vec<Vertex> {
    let mut vertices: Vec<Vertex> = Vec::new();
    // Where the current part of the path starts.
    let mut start = 0;
    for command in path {
        let at = vertices.last().map_or([0.0; 2], |vertex| vertex.at);
        match *command {
            OutlineCommand::Move(to) => {
                start = vertices.len();
                vertices.push(Vertex { at: to, before: None, after: None });
            }
            OutlineCommand::Line(to) => go(&mut vertices, &[at, to]),
            OutlineCommand::Quad(control, to) => go(&mut vertices, &raise(at, control, to)),
            OutlineCommand::Cubic(a, b, to) => go(&mut vertices, &[at, a, b, to]),
            OutlineCommand::Close => {
                let Some(first) = vertices.get(start).copied() else { continue };
                if at == first.at && vertices.len() - start > 1 {
                    // The line that closes this has no length.
                    let last = vertices.len() - 1;
                    vertices[last].after = first.after;
                    vertices[start].before = vertices[last].before;
                    let copy = vertices[last];
                    vertices.push(copy);
                    continue;
                }
                go(&mut vertices, &[at, first.at]);
                let last = vertices.len() - 1;
                vertices[last].after = first.after;
                vertices[start].before = vertices[last].before;
            }
        }
    }
    vertices
}

impl Painter<'_, '_> {
    /// `paints` are those of the element that they are on.
    pub fn markers(&mut self, element: &Element, path: &[OutlineCommand], paints: &Paints) {
        let Paints { style, view, .. } = paints;
        if matches!(element.name.as_str(), "rect" | "circle" | "ellipse") {
            return;
        }
        let mut vertices = vertices(path);
        if let Some(SvgValue::Path { data, .. }) = style.svg.get(P::D).filter(|_| element.name == "path")
            && data.contains(['a', 'A'])
        {
            // An arc is one segment, but takes several curves.
            let mut ends = Vec::new();
            outline(segments(data), &mut Vec::new(), |length| ends.push(length));
            let mut index = 0;
            vertices.retain(|_| {
                index += 1;
                ends.binary_search(&index).is_ok()
            });
        }
        let width = style.svg.length(P::StrokeWidth, diagonal(view.viewport)).unwrap_or(1.0);
        let width = match style.svg.word(P::VectorEffect) {
            "non-scaling-stroke" => width / scale_of(without_transforms(style, view.matrix)[1]).max(1e-6),
            _ => width,
        };
        let last = vertices.len().saturating_sub(1);
        let mut show = |property: P, vertex: &Vertex, is_start: bool| {
            if let Some(address) = style.svg.url(property) {
                self.marker(address, vertex, is_start, width, paints);
            }
        };
        if let Some(first) = vertices.first() {
            show(P::MarkerStart, first, true);
        }
        for vertex in vertices.iter().take(last).skip(1) {
            show(P::MarkerMid, vertex, false);
        }
        if let Some(vertex) = vertices.last() {
            show(P::MarkerEnd, vertex, false);
        }
    }

    fn marker(&mut self, address: &str, vertex: &Vertex, is_start: bool, width: f32, paints: &Paints) {
        let (scene, view, from) = (self.scene, paints.view, paints.node);
        if scene.target(from, address).is_none() {
            // Paints of what it is on are from this document.
            paints.found.iter().zip([P::Fill, P::Stroke]).for_each(|(found, property)| {
                let Paints { node, style, area, outer, .. } = paints;
                _ = found.set(self.paint(*node, style, property, *area, view, *outer));
            });
            scene.with(from, address, Some("marker"), |scene, node, _| {
                let mut painter = Painter::new(scene);
                painter.marker_element(node, vertex, is_start, width, paints);
                self.out.append(&mut painter.out);
            });
            return;
        }
        if let Some((node, _)) = scene.refer(from, address, "marker") {
            self.marker_element(node, vertex, is_start, width, paints);
        }
    }

    fn marker_element(&mut self, node: NodeId, vertex: &Vertex, is_start: bool, width: f32, paints: &Paints) {
        let (scene, view) = (self.scene, paints.view);
        let (Some(element), Some(style)) = (scene.svg(node), scene.styles.get(&node)) else { return };
        let size = |name, basis| scene.length(element, style, name, basis).unwrap_or(3.0);
        let area = [size("markerWidth", view.viewport[0]), size("markerHeight", view.viewport[1])];
        let Some(viewport) = scene.fitted(element, [0.0, 0.0, area[0], area[1]]) else { return };
        let turn = match element.shown_attr("orient").map(str::trim) {
            Some("auto-start-reverse") if is_start => vertex.angle() + std::f32::consts::PI,
            Some("auto" | "auto-start-reverse") => vertex.angle(),
            Some(angle) => angle_of(angle).unwrap_or(0.0),
            None => 0.0,
        };
        let framed = view_box(element);
        // Words are for parts of the view box.
        let place = |name: &str, words: [&str; 3], axis: usize| {
            let (start, length) = framed.map_or((0.0, area[axis]), |own| (own[axis], own[axis + 2]));
            match element.shown_attr(name).map(str::trim) {
                Some(word) if word == words[0] => start,
                Some(word) if word == words[1] => start + length / 2.0,
                Some(word) if word == words[2] => start + length,
                _ => scene.length(element, style, name, viewport.size[axis]).unwrap_or(0.0),
            }
        };
        let reference =
            [place("refX", ["left", "center", "right"], 0), place("refY", ["top", "center", "bottom"], 1)];
        let scale = if element.shown_attr("markerUnits") == Some("userSpaceOnUse") { 1.0 } else { width };
        let own = multiply(multiply(translation(vertex.at[0], vertex.at[1]), rotation(turn)), unit(scale));
        // The reference point goes onto the corner.
        let [a, _, _, d, ..] = viewport.matrix;
        let content: Matrix = [a, 0.0, 0.0, d, -reference[0] * a, -reference[1] * d];
        if invert(multiply(own, content)).is_none() {
            return;
        }
        let view = View { styles: scene.styles, ..view.then(own) };
        let viewport = Viewport { matrix: content, ..viewport };
        self.within(node, |painter| {
            painter.within_viewport(style, view, &viewport, |painter, view| {
                painter.children(node, view, Some(paints));
            });
        });
    }
}

/// An angle in radians. Plain numbers are degrees.
fn angle_of(text: &str) -> Option<f32> {
    let (number, unit) = leading_number(text)?;
    Some(match unit {
        "" | "deg" => number.to_radians(),
        "rad" => number,
        "grad" => (number * 0.9).to_radians(),
        "turn" => (number * 360.0).to_radians(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_path;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

    #[test]
    fn markers_turn_with_the_path() {
        let angles = |data: &str| vertices(&parse_path(data)).iter().map(Vertex::angle).collect::<Vec<_>>();
        // The last digit depends on the system's `atan2`.
        let are = |data: &str, expected: &[f32]| {
            let found = angles(data);
            assert_eq!(found.len(), expected.len());
            assert!(found.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-6), "{found:?}");
        };
        are("M0 0H10V10", &[0.0, FRAC_PI_4, FRAC_PI_2]);
        are("M0 0C0 0 10 0 10 10", &[0.0, FRAC_PI_2]);
        let closed = angles("M0 0H10V10Z");
        assert_eq!(closed.len(), 4);
        assert_eq!(closed[0], closed[3]);
    }
}
