//! Filter elements: <https://drafts.fxtf.org/filter-effects/#FilterElement>
//!
//! Known gaps: filters in other documents, those behind elements
//! (`backdrop-filter`), and `kernelUnitLength`.

use crate::matrix::{IDENTITY, invert, translation};
use crate::measure::{Area, union};
use crate::paint::Painter;
use crate::scene::{Scene, View, by_box, diagonal, fit, href, of_box, zoomed_at};
use spook_css::filter::{BlendMode, ColorMatrix, Filter, colored, hue_rotation, saturation};
use spook_css::svg::{SvgColor, SvgProperty as P, SvgValue, numbers};
use spook_css::{Color, ComputedStyle};
use spook_dom::{Element, NodeId};
use spook_graphics::DisplayItem;
use spook_graphics::effects::{
    Convolution, Edges, Effect, Effects, Input, Light, Operator, Step, Surface, Transfer, Turbulence,
};
use spook_graphics::surface::Filtering;
use std::rc::Rc;
use std::sync::Arc;

/// More steps than this do not run.
const MAX_STEPS: usize = 200;

/// Starts groups for filters of something in `area`, which is not from
/// SVG, and around whose box coordinates start. Returns how many there are: none if a filter is missing,
/// as that turns off all of them.
pub fn push_filters(
    scene: &Scene,
    from: NodeId,
    filters: &Arc<[Filter<f32>]>,
    color: Color,
    area: Area,
    out: &mut Vec<DisplayItem>,
) -> usize {
    let zoom = scene.zoom(from);
    let [x, y, width, height] = [area[0], area[1], area[2] / zoom, area[3] / zoom];
    let (own, viewport) = ([0.0, 0.0, width, height], [width, height]);
    let view = View { matrix: zoomed_at([x, y], zoom), viewport, styles: scene.styles };
    // These are in the units of what is filtered.
    let smaller: Arc<[_]>;
    let mut filters = filters;
    if zoom != 1.0 {
        smaller = filters.iter().map(|filter| filter.map(|length| length / zoom)).collect();
        filters = &smaller;
    }
    let mut painter = Painter::new(scene);
    let pushed = painter.filters(from, filters, color, Some(own), view).unwrap_or(0);
    out.append(&mut painter.out);
    pushed
}

/// The same for something in `area` of a canvas, whose units are its pixels. The
/// filters come in the order in which they apply. `None` if one is missing.
pub fn canvas_filters(
    scene: &Scene,
    canvas: NodeId,
    filters: &Arc<[Filter<f32>]>,
    area: Area,
) -> Option<Vec<Filtering>> {
    let view = View { matrix: IDENTITY, viewport: [area[2], area[3]], styles: scene.styles };
    let mut painter = Painter::new(scene);
    painter.filters(canvas, filters, Color::BLACK, Some(area), view)?;
    let groups = painter.out.into_iter().rev().filter_map(|item| match item {
        DisplayItem::PushEffects(effects) => Some(Filtering::Effects(effects)),
        DisplayItem::PushFilters(filters) => Some(Filtering::Functions(filters)),
        _ => None,
    });
    Some(groups.collect())
}

impl Painter<'_, '_> {
    pub fn filters(
        &mut self,
        from: NodeId,
        filters: &Arc<[Filter<f32>]>,
        color: Color,
        area: Option<Area>,
        view: View,
    ) -> Option<usize> {
        let mut groups = Vec::new();
        // Whether what a filter gets shows the color of a link.
        let mut from_link = false;
        let is_open = |filter: &Filter<f32>| matches!(filter, Filter::Shadow { color: None, .. });
        let tinted = colored(filters, color);
        let mut rest = filters.iter().map(is_open);
        for part in tinted.chunk_by(|a, b| ![a, b].iter().any(|f| matches!(f, Filter::Reference(_)))) {
            groups.push(match part {
                [Filter::Reference(address)] => {
                    let steps = match self.scene.refer(from, address, "filter") {
                        Some((node, element)) => self.steps(node, element, area, view, from_link),
                        None => self.scene.with(from, address, Some("filter"), |scene, node, element| {
                            let view =
                                View { matrix: view.matrix, viewport: view.viewport, styles: scene.styles };
                            Painter::new(scene).steps(node, element, area, view, from_link)
                        })?,
                    };
                    DisplayItem::PushEffects(steps.into())
                }
                _ => DisplayItem::PushFilters(part.into()),
            });
            from_link |= rest.by_ref().take(part.len()).fold(false, |any, is_open| any | is_open);
        }
        let back = invert(view.matrix)?;
        // What is inside keeps its own units.
        self.out.push(DisplayItem::PushTransform(view.matrix));
        let count = groups.len();
        self.out.extend(groups.into_iter().rev());
        self.out.push(DisplayItem::PushTransform(back));
        Some(count + 2)
    }

    fn steps(
        &mut self,
        node: NodeId,
        filter: &Element,
        area: Option<Area>,
        view: View,
        is_tainted: bool,
    ) -> Effects {
        let mut effects = Effects { origin: [0.0; 2], region: [0.0; 4], steps: Vec::new() };
        let Some(style) = self.scene.styles.get(&node) else { return effects };
        let boxed = by_box(filter, "filterUnits", true);
        let Some(bounds) = area.or((!boxed).then_some([0.0; 4])) else { return effects };
        let usual = [Some(-0.1), Some(-0.1), Some(1.2), Some(1.2)];
        let units = Units { boxed, bounds, viewport: view.viewport };
        let region = units.region(self.scene, filter, style);
        effects.region = std::array::from_fn(|side| {
            region[side].or(usual[side].map(|part| units.part(side, part))).unwrap_or(0.0)
        });
        if effects.region[2] <= 0.0 || effects.region[3] <= 0.0 {
            return effects;
        }
        let units = Units { boxed: by_box(filter, "primitiveUnits", false), ..units };
        let mut names: Vec<Option<&str>> = Vec::new();
        let mut tainted = Vec::new();
        for child in self.scene.document.children(node) {
            let Some(element) = self.scene.svg(child) else { continue };
            let Some(style) = self.scene.styles.get(&child) else { continue };
            let previous = names.len().checked_sub(1).map_or(Input::Source, Input::Step);
            let input = |name: &str| match element.shown_attr(name).map(str::trim) {
                Some("SourceGraphic") => Input::Source,
                Some("SourceAlpha") => Input::SourceAlpha,
                Some(name) if !name.is_empty() => {
                    names.iter().rposition(|known| *known == Some(name)).map_or(previous, Input::Step)
                }
                _ => previous,
            };
            let inputs = match element.name.as_str() {
                "feFlood" | "feImage" | "feTurbulence" => Vec::new(),
                "feBlend" | "feComposite" | "feDisplacementMap" => vec![input("in"), input("in2")],
                "feMerge" => {
                    let nodes = self.scene.document.children(child).filter_map(|n| self.scene.svg(n));
                    let inputs = nodes.filter(|node| node.name == "feMergeNode").map(|node| {
                        let name = node.shown_attr("in").map(str::trim);
                        match name {
                            Some("SourceGraphic") => Input::Source,
                            Some("SourceAlpha") => Input::SourceAlpha,
                            _ => names
                                .iter()
                                .rposition(|known| known.is_some() && *known == name)
                                .map_or(previous, Input::Step),
                        }
                    });
                    inputs.collect()
                }
                _ => vec![input("in")],
            };
            // Without a place of its own, a step covers what it works with.
            let around = inputs.iter().try_fold(None, |all, input| match input {
                Input::Step(index) => Some(union(all, Some(effects.steps[*index].region))),
                _ => None,
            });
            let usual = around.flatten().filter(|_| element.name != "feTile").unwrap_or(effects.region);
            let own = units.region(self.scene, element, style);
            let mut region: Area = std::array::from_fn(|side| own[side].unwrap_or(usual[side]));
            region[2] = region[2].max(0.0);
            region[3] = region[3].max(0.0);
            let Some(mut effect) = self.effect(child, element, style, &units, region, view) else { continue };
            let linear = style.svg.word(P::ColorInterpolationFilters) != "srgb";
            // Colors of things that are copied do not change.
            let linear = linear && !matches!(effect, Effect::Offset(_) | Effect::Tile | Effect::Flood(_));
            // Moving pixels must not tell scripts the color of a link.
            let from_link = |input: &Input| match input {
                Input::Step(index) => tainted[*index],
                _ => is_tainted,
            };
            let is_tainted = inputs.iter().any(from_link) || uses_color(&effect, style);
            if let Effect::Displace { scale, .. } = &mut effect
                && inputs.get(1).is_some_and(from_link)
            {
                *scale = [0.0; 2];
            }
            tainted.push(is_tainted);
            effects.steps.push(Step { effect, inputs, region, linear });
            names.push(element.shown_attr("result").map(str::trim).filter(|name| !name.is_empty()));
            if names.len() >= MAX_STEPS {
                break;
            }
        }
        effects
    }

    /// `None` if this is not a step of a filter.
    fn effect(
        &mut self,
        node: NodeId,
        element: &Element,
        style: &Rc<ComputedStyle>,
        units: &Units,
        region: Area,
        view: View,
    ) -> Option<Effect> {
        const NOTHING: Effect = Effect::Flood(Color::TRANSPARENT);
        /// Shows what comes in.
        const SAME: Effect = Effect::Offset([0.0; 2]);
        let list = |name: &str| element.shown_attr(name).and_then(numbers);
        let number = |name: &str, default: f32| match list(name).as_deref() {
            Some([number]) => *number,
            _ => default,
        };
        let pair = |name: &str, default: f32| match list(name).as_deref() {
            Some([both]) => [*both; 2],
            Some([x, y]) => [*x, *y],
            _ => [default; 2],
        };
        let word = |name: &str| element.shown_attr(name).map_or("", str::trim);
        let flood = || {
            let color = style.svg.color(P::FloodColor, style.color);
            faded(color, style.svg.number(P::FloodOpacity).unwrap_or(1.0))
        };
        let deviation = |default: f32| units.scale(pair("stdDeviation", default).map(|n| n.max(0.0)));
        Some(match element.name.as_str() {
            "feBlend" => Effect::Blend(blend_mode(word("mode"))),
            "feColorMatrix" => {
                color_matrix(word("type"), element.shown_attr("values")).map_or(SAME, Effect::Color)
            }
            "feComponentTransfer" => {
                let mut functions = [const { Transfer::Identity }; 4];
                for child in self.scene.document.children(node).filter_map(|child| self.scene.svg(child)) {
                    let channel = ["feFuncR", "feFuncG", "feFuncB", "feFuncA"]
                        .iter()
                        .position(|name| *name == child.name);
                    if let Some(channel) = channel {
                        functions[channel] = transfer(child);
                    }
                }
                Effect::Transfer(functions.into())
            }
            "feComposite" => Effect::Composite(match word("operator") {
                "in" => Operator::In,
                "out" => Operator::Out,
                "atop" => Operator::Atop,
                "xor" => Operator::Xor,
                "lighter" => Operator::Lighter,
                "arithmetic" => Operator::Arithmetic(["k1", "k2", "k3", "k4"].map(|name| number(name, 0.0))),
                _ => Operator::Over,
            }),
            "feConvolveMatrix" => convolution(element).map_or(NOTHING, Effect::Convolve),
            "feDiffuseLighting" | "feSpecularLighting" => {
                let is_dull = element.name == "feDiffuseLighting";
                Effect::Light(Surface {
                    light: self.light(node, units),
                    color: style.svg.color(P::LightingColor, style.color),
                    scale: number("surfaceScale", 1.0),
                    constant: number(if is_dull { "diffuseConstant" } else { "specularConstant" }, 1.0)
                        .max(0.0),
                    shine: (!is_dull).then(|| number("specularExponent", 1.0).clamp(1.0, 128.0)),
                })
            }
            "feDisplacementMap" => {
                let channel = |name: &str| match word(name) {
                    "R" => 0,
                    "G" => 1,
                    "B" => 2,
                    _ => 3,
                };
                let channels = [channel("xChannelSelector"), channel("yChannelSelector")];
                Effect::Displace { scale: units.scale([number("scale", 0.0); 2]), channels }
            }
            "feFlood" => Effect::Flood(flood()),
            "feGaussianBlur" => {
                let edges = match word("edgeMode") {
                    "duplicate" => Edges::Duplicate,
                    "wrap" => Edges::Wrap,
                    _ => Edges::Nothing,
                };
                Effect::Blur(deviation(0.0), edges)
            }
            "feDropShadow" => {
                let offset = units.scale([number("dx", 2.0), number("dy", 2.0)]);
                Effect::Shadow { offset, deviation: deviation(2.0), color: flood() }
            }
            "feImage" => {
                self.picture(node, element, style, units, region, view).map_or(NOTHING, Effect::Image)
            }
            "feMerge" => Effect::Merge,
            "feMorphology" => {
                let radii = pair("radius", 0.0);
                if radii.iter().any(|n| *n < 0.0) || radii == [0.0; 2] {
                    return Some(SAME);
                }
                Effect::Morph { grows: word("operator") == "dilate", radii: units.scale(radii) }
            }
            "feOffset" => Effect::Offset(units.scale([number("dx", 0.0), number("dy", 0.0)])),
            "feTile" => Effect::Tile,
            "feTurbulence" => {
                let frequency = pair("baseFrequency", 0.0);
                Effect::Turbulence(Turbulence {
                    frequency: if frequency.iter().any(|n| *n < 0.0) { [0.0; 2] } else { frequency },
                    octaves: list("numOctaves").map_or(1, |n| n.first().map_or(1, |n| n.max(0.0) as u32)),
                    seed: number("seed", 0.0),
                    stitches: word("stitchTiles") == "stitch",
                    fractal: word("type") == "fractalNoise",
                })
            }
            _ => return None,
        })
    }

    fn light(&self, node: NodeId, units: &Units) -> Option<Light> {
        let mut children = self.scene.document.children(node).filter_map(|child| self.scene.svg(child));
        children.find_map(|element| {
            let own = |name: &str| match element.shown_attr(name).and_then(numbers).as_deref() {
                Some([number]) => Some(*number),
                _ => None,
            };
            let number = |name: &str| own(name).unwrap_or(0.0);
            let at = |names: [&str; 3]| units.place(names.map(number));
            Some(match element.name.as_str() {
                "feDistantLight" => {
                    let (azimuth, elevation) =
                        (number("azimuth").to_radians(), number("elevation").to_radians());
                    let flat = elevation.cos();
                    Light::Distant([azimuth.cos() * flat, azimuth.sin() * flat, elevation.sin()])
                }
                "fePointLight" => Light::Point(at(["x", "y", "z"])),
                "feSpotLight" => Light::Spot {
                    at: at(["x", "y", "z"]),
                    to: at(["pointsAtX", "pointsAtY", "pointsAtZ"]),
                    exponent: own("specularExponent").unwrap_or(1.0),
                    cone: own("limitingConeAngle").map(|angle| angle.abs().min(90.0).to_radians().cos()),
                },
                _ => return None,
            })
        })
    }

    /// What an `<feImage>` shows.
    fn picture(
        &mut self,
        node: NodeId,
        element: &Element,
        style: &Rc<ComputedStyle>,
        units: &Units,
        region: Area,
        view: View,
    ) -> Option<Arc<[DisplayItem]>> {
        let address = href(element)?;
        if address.trim().starts_with('#') {
            let target = self.scene.target(node, address)?;
            self.scene.svg(target)?;
            let styles = self.scene.host.instance(node, target, style);
            let matrix = match units.boxed {
                true => of_box(units.bounds),
                false => translation(region[0], region[1]),
            };
            let view = View { matrix, viewport: view.viewport, styles: &styles };
            let items = self.within(target, |painter| {
                painter.apart(|painter| painter.element(target, view, None, Some([None; 2])))
            });
            return Some(items?.into());
        }
        let mut size = self.scene.host.picture_size(node)?;
        for (axis, fills) in self.scene.host.picture_fills(node).into_iter().enumerate() {
            if fills {
                size[axis] = region[axis + 2];
            }
        }
        let [width, height] = size;
        if width <= 0.0 || height <= 0.0 || region[2] <= 0.0 || region[3] <= 0.0 {
            return None;
        }
        let ratio = element.shown_attr("preserveAspectRatio").unwrap_or("");
        // Pictures keep their own proportions, so they are not asked to stretch.
        let mut items = vec![DisplayItem::PushTransform(fit(ratio, [0.0, 0.0, width, height], region))];
        self.scene.host.draw_picture(node, [0.0, 0.0, width, height], &mut items);
        items.push(DisplayItem::Pop);
        Some(items.into())
    }
}

/// What numbers in a filter are.
struct Units {
    /// Whether they are parts of a box.
    boxed: bool,
    bounds: Area,
    viewport: [f32; 2],
}

impl Units {
    /// A part of the box as a side of a region.
    fn part(&self, side: usize, part: f32) -> f32 {
        if self.boxed {
            let [x, y, width, height] = self.bounds;
            [x, y, 0.0, 0.0][side] + part * [width, height][side % 2]
        } else {
            part * self.viewport[side % 2]
        }
    }

    fn region(&self, scene: &Scene, element: &Element, style: &ComputedStyle) -> [Option<f32>; 4] {
        let names = ["x", "y", "width", "height"];
        std::array::from_fn(|side| {
            let basis = if self.boxed { 1.0 } else { self.viewport[side % 2] };
            let value = scene.length(element, style, names[side], basis)?;
            Some(if self.boxed { self.part(side, value) } else { value })
        })
    }

    fn scale(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        if self.boxed { [x * self.bounds[2], y * self.bounds[3]] } else { [x, y] }
    }

    fn place(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        if !self.boxed {
            return [x, y, z];
        }
        let [left, top, width, height] = self.bounds;
        [left + x * width, top + y * height, z * diagonal([width, height])]
    }
}

/// Whether the color of the text is in the result.
fn uses_color(effect: &Effect, style: &ComputedStyle) -> bool {
    let property = match effect {
        Effect::Flood(_) | Effect::Shadow { .. } => P::FloodColor,
        Effect::Light(_) => P::LightingColor,
        _ => return false,
    };
    matches!(style.svg.get(property), Some(SvgValue::Color(SvgColor::Current | SvgColor::Derived(_))))
}

fn faded(color: Color, opacity: f32) -> Color {
    Color { a: (f32::from(color.a) * opacity.clamp(0.0, 1.0)).round() as u8, ..color }
}

fn blend_mode(name: &str) -> BlendMode {
    match name {
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => BlendMode::Normal,
    }
}

fn color_matrix(kind: &str, values: Option<&str>) -> Option<ColorMatrix> {
    let values = values.map(|values| numbers(values).unwrap_or_default());
    let one = |default: f32| match values.as_deref() {
        None => Some(default),
        Some([value]) => Some(*value),
        _ => None,
    };
    match kind {
        "saturate" => one(1.0).map(saturation),
        "hueRotate" => one(0.0).map(|angle| hue_rotation(angle.to_radians())),
        "luminanceToAlpha" => {
            let mut matrix = [[0.0; 5]; 4];
            matrix[3] = [0.2125, 0.7154, 0.0721, 0.0, 0.0];
            Some(matrix)
        }
        _ => {
            let values = values.filter(|values| values.len() == 20)?;
            Some(std::array::from_fn(|row| std::array::from_fn(|column| values[row * 5 + column])))
        }
    }
}

fn transfer(element: &Element) -> Transfer {
    let list = |name: &str| element.shown_attr(name).and_then(numbers).unwrap_or_default();
    let number = |name: &str, default: f32| list(name).first().copied().unwrap_or(default);
    match element.shown_attr("type").map_or("", str::trim) {
        "table" => Transfer::Table(list("tableValues")),
        "discrete" => Transfer::Discrete(list("tableValues")),
        "linear" => Transfer::Linear(number("slope", 1.0), number("intercept", 0.0)),
        "gamma" => Transfer::Gamma(number("amplitude", 1.0), number("exponent", 1.0), number("offset", 0.0)),
        _ => Transfer::Identity,
    }
}

/// `None` if something about it is wrong.
fn convolution(element: &Element) -> Option<Convolution> {
    let list = |name: &str| element.shown_attr(name).map(|text| numbers(text).unwrap_or_default());
    let whole = |n: f32| (n >= 0.0 && n.fract() == 0.0).then_some(n as usize);
    let size = match list("order").as_deref() {
        None => [3, 3],
        Some([both]) => [whole(*both)?; 2],
        Some([x, y]) => [whole(*x)?, whole(*y)?],
        _ => return None,
    };
    let kernel = list("kernelMatrix")?;
    if size.contains(&0) || size[0].checked_mul(size[1]) != Some(kernel.len()) {
        return None;
    }
    let one = |name: &str| list(name).and_then(|list| list.first().copied());
    let sum: f32 = kernel.iter().sum();
    // Numbers like 0.1 do not quite add up.
    let usual = if sum.abs() < 1e-6 { 1.0 } else { sum };
    let target = |name: &str, size: usize| match one(name) {
        None => Some(size / 2),
        Some(at) => whole(at).filter(|at| *at < size),
    };
    Some(Convolution {
        size,
        divisor: one("divisor").filter(|n| *n != 0.0).unwrap_or(usual),
        bias: one("bias").unwrap_or(0.0),
        target: [target("targetX", size[0])?, target("targetY", size[1])?],
        edges: match element.shown_attr("edgeMode").map_or("", str::trim) {
            "none" => Edges::Nothing,
            "wrap" => Edges::Wrap,
            _ => Edges::Duplicate,
        },
        keeps_alpha: element.shown_attr("preserveAlpha").is_some_and(|value| value.trim() == "true"),
        kernel,
    })
}
