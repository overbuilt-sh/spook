//! Gradients and patterns: <https://svgwg.org/svg2-draft/pservers.html>

use crate::matrix::{IDENTITY, Matrix, invert, multiply, translation};
use crate::measure::Area;
use crate::paint::Painter;
use crate::scene::{Scene, View, by_box, fit, href, of_box, view_box};
use spook_css::svg::{SvgProperty as P, leading_number};
use spook_css::{Color, ComputedStyle};
use spook_dom::{Element, NodeId};
use spook_graphics::{Brush, GradientShape, ShapeGradient, ShapePattern, Spread};
use std::rc::Rc;

/// An element and those it takes what it does not say from.
struct Chain<'a>(Vec<(NodeId, &'a Element, &'a Rc<ComputedStyle>)>);

impl<'a> Chain<'a> {
    fn new(scene: &Scene<'a>, node: NodeId) -> Option<Self> {
        let mut chain = Self(Vec::new());
        let mut next = Some(node);
        let is_pattern = scene.svg(node)?.name == "pattern";
        while let Some(node) = next.take() {
            let Some(element) = scene.svg(node) else { break };
            let fits = match element.name.as_str() {
                "linearGradient" | "radialGradient" => !is_pattern,
                "pattern" => is_pattern,
                _ => false,
            };
            let Some(style) = scene.styles.get(&node).filter(|_| fits) else { break };
            if chain.0.iter().any(|link| link.0 == node) {
                break;
            }
            chain.0.push((node, element, style));
            next = href(element).and_then(|address| scene.target(node, address));
        }
        Some(chain)
    }

    /// The first element that has an attribute.
    fn with(&self, name: &str) -> Option<(&'a Element, &'a Rc<ComputedStyle>)> {
        self.0.iter().find(|link| link.1.shown_attr(name).is_some()).map(|link| (link.1, link.2))
    }

    /// The same for those that only one kind of gradient has.
    fn place(&self, name: &str) -> Option<(&'a Element, &'a Rc<ComputedStyle>)> {
        let kind = &self.0.first()?.1.name;
        let mut links = self.0.iter().filter(|link| link.1.name == *kind);
        links.find(|link| link.1.shown_attr(name).is_some()).map(|link| (link.1, link.2))
    }

    fn attr(&self, name: &str) -> Option<&'a str> {
        self.with(name)?.0.shown_attr(name)
    }

    fn length(&self, scene: &Scene, name: &str, basis: f32) -> Option<f32> {
        let (element, style) = self.place(name)?;
        scene.length(element, style, name, basis)
    }

    fn transform(&self, size: [f32; 2]) -> Matrix {
        // Attributes that are empty or wrong do not count.
        let own = self.0.iter().find_map(|link| link.2.transform.as_ref().filter(|own| !own.is_none()));
        own.map_or(IDENTITY, |own| own.shape_matrix([0.0, 0.0, size[0], size[1]], None))
    }
}

impl Painter<'_, '_> {
    /// What to paint with if a property refers to an element. `None` if there
    /// is no such element or if it cannot be used, and nothing inside of that
    /// if it shows nothing.
    pub fn server(
        &mut self,
        from: NodeId,
        address: &str,
        area: &dyn Fn() -> Option<Area>,
        viewport: [f32; 2],
    ) -> Option<Option<Brush>> {
        match self.scene.target(from, address) {
            Some(node) => self.serve(node, area, viewport),
            None => self.scene.with(from, address, None, |scene, node, _| {
                Painter::new(scene).serve(node, area, viewport)
            })?,
        }
    }

    fn serve(
        &mut self,
        node: NodeId,
        area: &dyn Fn() -> Option<Area>,
        viewport: [f32; 2],
    ) -> Option<Option<Brush>> {
        let name = self.scene.svg(node)?.name.as_str();
        if !matches!(name, "linearGradient" | "radialGradient" | "pattern") {
            return None;
        }
        let chain = Chain::new(self.scene, node)?;
        // <https://svgwg.org/svg2-draft/coords.html#ObjectBoundingBoxUnits>
        let of_box = |name: &str, usual: bool| {
            chain.with(name).map_or(usual, |(element, _)| by_box(element, name, usual))
        };
        let is_boxed = match name {
            "pattern" => of_box("patternUnits", true) || of_box("patternContentUnits", false),
            _ => of_box("gradientUnits", true),
        };
        if is_boxed && area().is_none_or(|area| area[2] <= 0.0 || area[3] <= 0.0) {
            return None;
        }
        if name == "pattern" {
            return self.pattern(node, &chain, area, viewport);
        }
        let stops = chain.0.iter().find_map(|link| Some(stops(self.scene, link.0)).filter(|s| !s.is_empty()));
        // Without any stops it is like `none`.
        let Some(stops) = stops else { return Some(None) };
        let is_linear = chain.0[0].2.svg.word(P::ColorInterpolation) == "linearrgb";
        let stops = if is_linear { in_linear_light(stops) } else { stops };
        Some(Some(gradient(self.scene, name, &chain, stops, area, viewport)?))
    }

    fn pattern(
        &mut self,
        node: NodeId,
        chain: &Chain,
        area: &dyn Fn() -> Option<Area>,
        viewport: [f32; 2],
    ) -> Option<Option<Brush>> {
        let boxed = |name: &str, default: bool| {
            chain.with(name).map_or(default, |(element, _)| by_box(element, name, default))
        };
        let (units, inner) = (boxed("patternUnits", true), boxed("patternContentUnits", false));
        let bounds = if units || inner { area()? } else { [0.0; 4] };
        let basis = if units { [1.0; 2] } else { viewport };
        let at = |name: &str, basis: f32| chain.length(self.scene, name, basis).unwrap_or(0.0);
        let mut tile = [at("x", basis[0]), at("y", basis[1]), at("width", basis[0]), at("height", basis[1])];
        if units {
            let [x, y, width, height] = bounds;
            tile = [x + tile[0] * width, y + tile[1] * height, tile[2] * width, tile[3] * height];
        }
        if !(tile[2] > 0.0 && tile[3] > 0.0) {
            return None;
        }
        let framed = chain.with("viewBox").and_then(|(element, _)| view_box(element));
        let (matrix, inside) = match framed {
            Some(own) => {
                if own[2] <= 0.0 || own[3] <= 0.0 {
                    return None;
                }
                (fit(chain.attr("preserveAspectRatio").unwrap_or(""), own, tile), [own[2], own[3]])
            }
            // Content starts at the corner of the tile.
            None if inner => {
                let moved = translation(tile[0], tile[1]);
                (multiply(moved, of_box([0.0, 0.0, bounds[2], bounds[3]])), viewport)
            }
            None => (translation(tile[0], tile[1]), viewport),
        };
        let content = chain.0.iter().find(|link| {
            self.scene.document.children(link.0).any(|child| self.scene.document.element(child).is_some())
        });
        let content = content?.0;
        let view = View { matrix, viewport: inside, styles: self.scene.styles };
        let transform = chain.transform(viewport);
        invert(transform)?;
        // Nothing shows of what is in itself.
        let items =
            self.within(node, |painter| painter.apart(|painter| painter.children(content, view, None)));
        Some(items.map(|items| {
            Brush::Pattern(ShapePattern { items: items.into(), tile, transform, opacity: 1.0 }.into())
        }))
    }
}

fn stops(scene: &Scene, gradient: NodeId) -> Vec<(f32, Color)> {
    let mut stops: Vec<(f32, Color)> = Vec::new();
    for child in scene.document.children(gradient) {
        let Some(element) = scene.svg(child).filter(|element| element.name == "stop") else { continue };
        let Some(style) = scene.styles.get(&child) else { continue };
        let offset = element.shown_attr("offset").filter(|offset| {
            leading_number(offset.trim_ascii()).is_some_and(|(_, unit)| matches!(unit, "" | "%"))
        });
        let offset = offset.and_then(|offset| scene.parse_length(offset, style, 1.0));
        // They never go back.
        let last = stops.last().map_or(0.0, |stop| stop.0);
        let offset = offset.unwrap_or(0.0).clamp(0.0, 1.0).max(last);
        let color = style.svg.color(P::StopColor, style.color);
        let opacity = style.svg.number(P::StopOpacity).unwrap_or(1.0);
        stops.push((offset, Color { a: (f32::from(color.a) * opacity).round() as u8, ..color }));
    }
    stops
}

/// Stops between which colors change as light does and not as their numbers.
fn in_linear_light(stops: Vec<(f32, Color)>) -> Vec<(f32, Color)> {
    const STEPS: usize = 24;
    let light = |n: u8| {
        let n = f32::from(n) / 255.0;
        if n <= 0.04045 { n / 12.92 } else { ((n + 0.055) / 1.055).powf(2.4) }
    };
    let number = |n: f32| {
        let n = if n <= 0.003_130_8 { n * 12.92 } else { 1.055 * n.powf(1.0 / 2.4) - 0.055 };
        (n * 255.0).round() as u8
    };
    let mut out: Vec<_> = stops.first().copied().into_iter().collect();
    for pair in stops.windows(2) {
        let [(from, a), (to, b)] = [pair[0], pair[1]];
        for step in 1..if from == to || a == b { 1 } else { STEPS } {
            let share = step as f32 / STEPS as f32;
            let mix = |a: f32, b: f32| a + (b - a) * share;
            let [r, g, b_] =
                [(a.r, b.r), (a.g, b.g), (a.b, b.b)].map(|(a, b)| number(mix(light(a), light(b))));
            let alpha = mix(f32::from(a.a), f32::from(b.a)).round() as u8;
            out.push((mix(from, to), Color { r, g, b: b_, a: alpha }));
        }
        out.push(pair[1]);
    }
    out
}

fn is_repeated(chain: &Chain) -> bool {
    chain.attr("spreadMethod").is_some_and(|spread| matches!(spread.trim(), "reflect" | "repeat"))
}

fn gradient(
    scene: &Scene,
    name: &str,
    chain: &Chain,
    stops: Vec<(f32, Color)>,
    area: &dyn Fn() -> Option<Area>,
    viewport: [f32; 2],
) -> Option<Brush> {
    let units = "gradientUnits";
    let boxed = chain.with(units).is_none_or(|(element, _)| by_box(element, units, true));
    let [width, height] = if boxed { [1.0; 2] } else { viewport };
    let bounds = if boxed { area()? } else { [0.0; 4] };
    if boxed && (bounds[2] <= 0.0 || bounds[3] <= 0.0) {
        return None;
    }
    let length =
        |name: &str, default: f32, basis: f32| chain.length(scene, name, basis).unwrap_or(default * basis);
    let shape = if name == "linearGradient" {
        let from = [length("x1", 0.0, width), length("y1", 0.0, height)];
        GradientShape::Linear(from, [length("x2", 1.0, width), length("y2", 0.0, height)])
    } else {
        let basis = crate::scene::diagonal([width, height]);
        let center = [length("cx", 0.5, width), length("cy", 0.5, height)];
        let focus = [
            chain.length(scene, "fx", width).unwrap_or(center[0]),
            chain.length(scene, "fy", height).unwrap_or(center[1]),
        ];
        // Negative ones are as good as none.
        let radius = |name: &str, usual: f32| {
            chain.length(scene, name, basis).filter(|radius| *radius >= 0.0).unwrap_or(usual * basis)
        };
        let [start, end] = [radius("fr", 0.0), radius("r", 0.5)];
        GradientShape::Radial(focus, start, center, end)
    };
    let own = chain.transform([width, height]);
    // Around its middle, it is the same as one that starts there with stops further out.
    let (shape, stops) = match shape {
        GradientShape::Radial(focus, start, center, end)
            if focus == center && start > 0.0 && start < end && !is_repeated(chain) =>
        {
            let moved = |(at, color)| ((start + at * (end - start)) / end, color);
            (GradientShape::Radial(focus, 0.0, center, end), stops.into_iter().map(moved).collect())
        }
        shape => (shape, stops),
    };
    let transform = if boxed { multiply(of_box(bounds), own) } else { own };
    invert(transform)?;
    let spread = match chain.attr("spreadMethod").map(str::trim) {
        Some("reflect") => Spread::Reflect,
        Some("repeat") => Spread::Repeat,
        _ => Spread::Pad,
    };
    Some(Brush::Gradient(ShapeGradient { shape, stops, spread, transform, opacity: 1.0 }.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_change_like_light() {
        let stops = in_linear_light(vec![(0.0, Color::BLACK), (1.0, Color::rgb(255, 255, 255))]);
        let middle = stops.iter().find(|(at, _)| *at == 0.5).unwrap().1;
        assert_eq!(middle, Color::rgb(188, 188, 188));
        assert_eq!((stops[0], stops[stops.len() - 1].0), ((0.0, Color::BLACK), 1.0));
    }
}
