//! <https://html.spec.whatwg.org/multipage/canvas.html#canvaspath>

use super::context::Context;
use crate::cssom::geometry;
use crate::webidl::Member::{self, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Value};
use spook_text::OutlineCommand::{self, Close, Cubic, Line, Move, Quad};
use std::cell::RefCell;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Steps kept in one path. More are left out.
const MAX_COMMANDS: usize = 1 << 20;
/// How far away points can be. Those further out are put there, in the same direction for all that can be seen.
const FAR: f64 = 1e30;

pub type Point = [f64; 2];
/// `[a, b, c, d, e, f]` as in `matrix()`.
pub type Matrix = [f64; 6];
pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub fn multiply(outer: Matrix, inner: Matrix) -> Matrix {
    let [a, b, c, d, e, f] = outer;
    let turn = |[x, y]: Point| [a * x + c * y, b * x + d * y];
    let ([ia, ib], [ic, id]) = (turn([inner[0], inner[1]]), turn([inner[2], inner[3]]));
    let [ie, jf] = turn([inner[4], inner[5]]);
    [ia, ib, ic, id, ie + e, jf + f]
}

pub fn apply([a, b, c, d, e, f]: Matrix, [x, y]: Point) -> Point {
    [a * x + c * y + e, b * x + d * y + f]
}

pub fn invert([a, b, c, d, e, f]: Matrix) -> Option<Matrix> {
    let area = a * d - b * c;
    let inverse = [d, -b, -c, a, c * f - d * e, b * e - a * f].map(|n| n / area);
    inverse.iter().all(|n| n.is_finite()).then_some(inverse)
}

/// A path, with the points already transformed.
#[derive(Clone, Debug, Default)]
pub struct Outline {
    pub commands: Vec<OutlineCommand>,
    start: Point,
    current: Option<Point>,
}

impl Outline {
    fn add(&mut self, command: OutlineCommand) {
        if self.commands.len() < MAX_COMMANDS {
            self.commands.push(command);
        }
    }

    pub fn move_to(&mut self, to: Point, t: Matrix) {
        let to = apply(t, to);
        self.add(Move(single(to)));
        (self.start, self.current) = (to, Some(to));
    }

    pub fn line_to(&mut self, to: Point, t: Matrix) {
        if self.current.is_none() {
            return self.move_to(to, t);
        }
        let to = apply(t, to);
        self.add(Line(single(to)));
        self.current = Some(to);
    }

    fn quad_to(&mut self, by: Point, to: Point, t: Matrix) {
        if self.current.is_none() {
            self.move_to(by, t);
        }
        let to = apply(t, to);
        self.add(Quad(single(apply(t, by)), single(to)));
        self.current = Some(to);
    }

    fn cubic_to(&mut self, [first, second, to]: [Point; 3], t: Matrix) {
        if self.current.is_none() {
            self.move_to(first, t);
        }
        let to = apply(t, to);
        self.add(Cubic(single(apply(t, first)), single(apply(t, second)), single(to)));
        self.current = Some(to);
    }

    pub fn close(&mut self) {
        if self.current.is_some() {
            self.add(Close);
            self.current = Some(self.start);
        }
    }

    pub fn rect(&mut self, [x, y, width, height]: [f64; 4], t: Matrix) {
        self.move_to([x, y], t);
        for corner in [[x + width, y], [x + width, y + height], [x, y + height]] {
            self.line_to(corner, t);
        }
        self.close();
        self.move_to([x, y], t);
    }

    /// Part of an ellipse, from one angle over a signed distance to another.
    fn sweep(&mut self, center: Point, radii: Point, turn: f64, start: f64, sweep: f64, t: Matrix) {
        let (sin, cos) = turn.sin_cos();
        let place = [cos * radii[0], sin * radii[0], -sin * radii[1], cos * radii[1], center[0], center[1]];
        let t = multiply(t, place);
        let point = |angle: f64| [angle.cos(), angle.sin()];
        self.line_to(point(start), t);
        let pieces = (sweep.abs() / FRAC_PI_2).ceil().max(1.0);
        let step = sweep / pieces;
        let reach = 4.0 / 3.0 * (step / 4.0).tan();
        for piece in 0..pieces as u32 {
            let from = start + step * f64::from(piece);
            let ([x, y], [to_x, to_y]) = (point(from), point(from + step));
            let handles = [[x - reach * y, y + reach * x], [to_x + reach * to_y, to_y - reach * to_x]];
            self.cubic_to([handles[0], handles[1], [to_x, to_y]], t);
        }
    }

    /// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-ellipse>
    fn ellipse(
        &mut self,
        center: Point,
        radii: Point,
        turn: f64,
        [start, end]: Point,
        back: bool,
        t: Matrix,
    ) {
        let distance = if back { start - end } else { end - start };
        // Whole turns against the direction end where they start as well, but
        // only an arc between equal angles is a point.
        let distance = match distance.rem_euclid(TAU) {
            _ if distance >= TAU => TAU,
            0.0 if distance < 0.0 => TAU,
            rest => rest,
        };
        self.sweep(center, radii, turn, start, if back { -distance } else { distance }, t);
    }

    /// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-arcto>
    fn arc_to(&mut self, corner: Point, to: Point, radius: f64, t: Matrix) {
        let from = match (self.current, invert(t)) {
            (Some(current), Some(back)) => apply(back, current),
            _ => return self.line_to(corner, t),
        };
        let toward = |[x, y]: Point| {
            let (x, y) = (x - corner[0], y - corner[1]);
            let length = x.hypot(y);
            ([x / length, y / length], length)
        };
        let ((a, near), (b, far)) = (toward(from), toward(to));
        let cross = a[0] * b[1] - a[1] * b[0];
        if near == 0.0 || far == 0.0 || radius == 0.0 || cross.abs() < 1e-9 {
            return self.line_to(corner, t);
        }
        let half = (a[0] * b[0] + a[1] * b[1]).clamp(-1.0, 1.0).acos() / 2.0;
        let along = radius / half.tan();
        let first = [corner[0] + a[0] * along, corner[1] + a[1] * along];
        let side = if cross > 0.0 { 1.0 } else { -1.0 };
        let center = [first[0] - a[1] * radius * side, first[1] + a[0] * radius * side];
        let start = (first[1] - center[1]).atan2(first[0] - center[0]);
        self.line_to(first, t);
        self.sweep(center, [radius; 2], 0.0, start, -side * (PI - 2.0 * half), t);
    }

    /// <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-roundrect>
    fn round_rect(&mut self, [x, y, width, height]: [f64; 4], radii: [Point; 4], t: Matrix) {
        // From the top left corner, with sides that may point the other way.
        let place = [width.signum(), 0.0, 0.0, height.signum(), x, y];
        let t = multiply(t, place);
        let (width, height) = (width.abs(), height.abs());
        let [a, b, c, d] = radii;
        let sides =
            [(a[0] + b[0], width), (b[1] + c[1], height), (c[0] + d[0], width), (d[1] + a[1], height)];
        let fits = |sum: f64, side: f64| if sum > side { side / sum } else { 1.0 };
        let scale = sides.iter().map(|(sum, side)| fits(*sum, *side)).fold(1.0, f64::min);
        let [a, b, c, d] = radii.map(|[x, y]| [x * scale, y * scale]);
        self.move_to([a[0], 0.0], t);
        self.sweep([width - b[0], b[1]], b, 0.0, -FRAC_PI_2, FRAC_PI_2, t);
        self.sweep([width - c[0], height - c[1]], c, 0.0, 0.0, FRAC_PI_2, t);
        self.sweep([d[0], height - d[1]], d, 0.0, FRAC_PI_2, FRAC_PI_2, t);
        self.sweep(a, a, 0.0, PI, FRAC_PI_2, t);
        self.close();
        self.move_to([0.0, 0.0], t);
    }

    fn add_path(&mut self, other: &Self, t: Matrix) {
        let moved = |[x, y]: [f32; 2]| single(apply(t, [x.into(), y.into()]));
        for command in &other.commands {
            self.add(match *command {
                Move(to) => Move(moved(to)),
                Line(to) => Line(moved(to)),
                Quad(by, to) => Quad(moved(by), moved(to)),
                Cubic(first, second, to) => Cubic(moved(first), moved(second), moved(to)),
                Close => Close,
            });
        }
        if let Some(current) = other.current {
            (self.start, self.current) = (apply(t, other.start), Some(apply(t, current)));
        }
    }

    pub fn transformed(&self, t: Matrix) -> Self {
        let mut out = Self::default();
        out.add_path(self, t);
        out
    }
}

fn single([x, y]: Point) -> [f32; 2] {
    [x, y].map(|n| n.clamp(-FAR, FAR) as f32)
}

/// Arguments that are numbers, or `None` if one of them is not finite, as
/// nothing happens then.
pub fn numbers<const N: usize>(cx: &mut Cx) -> JsResult<Option<[f64; N]>> {
    let mut numbers = [0.0; N];
    for (index, number) in numbers.iter_mut().enumerate() {
        *number = cx.vm.to_number(cx.arg(index))?;
    }
    Ok(numbers.iter().all(|n| n.is_finite()).then_some(numbers))
}

#[derive(Default)]
pub struct Path2D(pub RefCell<Outline>);

impl State for Path2D {}

/// Adds to the path of this context or `Path2D`.
fn extend<const N: usize>(cx: &mut Cx, f: impl FnOnce(&mut Outline, [f64; N], Matrix)) -> JsResult {
    extend_round(cx, &[], f)
}

/// The same with radii at some places among the arguments, which must not be negative.
fn extend_round<const N: usize>(
    cx: &mut Cx,
    radii: &[usize],
    f: impl FnOnce(&mut Outline, [f64; N], Matrix),
) -> JsResult {
    let Some(numbers) = numbers::<N>(cx)? else { return Ok(Value::Undefined) };
    if radii.iter().any(|index| numbers[*index] < 0.0) {
        return cx.throw("IndexSizeError", "The radius is negative");
    }
    if let Some(path) = cx.state_of::<Path2D>(cx.this) {
        f(&mut path.0.borrow_mut(), numbers, IDENTITY);
    } else {
        let context = cx.state::<Context>()?;
        let transform = context.settings.borrow().transform;
        f(&mut context.path.borrow_mut(), numbers, transform);
    }
    Ok(Value::Undefined)
}

/// `(unrestricted double or DOMPointInit)`
fn radius(cx: &mut Cx, value: Value) -> JsResult<Point> {
    let Value::Object(point) = value else { return Ok([cx.vm.to_number(value)?; 2]) };
    let mut radius = [0.0; 2];
    for (name, length) in ["x", "y"].into_iter().zip(&mut radius) {
        if let Some(value) = cx.member(Some(point), name)? {
            *length = cx.vm.to_number(value)?;
        }
    }
    Ok(radius)
}

fn round_rect(cx: &mut Cx) -> JsResult {
    let list = cx.arg(4);
    let mut radii = Vec::new();
    if list.is_undefined() {
        radii.push([0.0; 2]);
    } else if list.is_object() && !cx.vm.iterator_method(list)?.is_nullish() {
        for value in cx.vm.values_of(list)? {
            radii.push(radius(cx, value)?);
        }
    } else {
        radii.push(radius(cx, list)?);
    }
    if radii.iter().flatten().any(|r| !r.is_finite()) {
        return Ok(Value::Undefined);
    }
    let corners = match *radii {
        [all] => [all; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return cx.vm.throw_range("One to four radii are needed"),
    };
    if radii.iter().flatten().any(|r| *r < 0.0) {
        return cx.vm.throw_range("A radius is negative");
    }
    extend::<4>(cx, |path, rect, t| path.round_rect(rect, corners, t))
}

pub const PATH: &[Member] = &[
    Method("closePath", 0, |cx| extend::<0>(cx, |path, _, _| path.close())),
    Method("moveTo", 2, |cx| extend::<2>(cx, |path, to, t| path.move_to(to, t))),
    Method("lineTo", 2, |cx| extend::<2>(cx, |path, to, t| path.line_to(to, t))),
    Method("quadraticCurveTo", 4, |cx| {
        extend::<4>(cx, |path, [a, b, x, y], t| path.quad_to([a, b], [x, y], t))
    }),
    Method("bezierCurveTo", 6, |cx| {
        extend::<6>(cx, |path, [a, b, c, d, x, y], t| path.cubic_to([[a, b], [c, d], [x, y]], t))
    }),
    Method("arcTo", 5, |cx| {
        extend_round::<5>(cx, &[4], |path, [a, b, x, y, radius], t| path.arc_to([a, b], [x, y], radius, t))
    }),
    Method("rect", 4, |cx| extend::<4>(cx, |path, rect, t| path.rect(rect, t))),
    Method("roundRect", 4, round_rect),
    Method("arc", 5, |cx| {
        let back = cx.bool(5);
        extend_round::<5>(cx, &[2], |path, [x, y, radius, start, end], t| {
            path.ellipse([x, y], [radius; 2], 0.0, [start, end], back, t);
        })
    }),
    Method("ellipse", 7, |cx| {
        let back = cx.bool(7);
        extend_round::<7>(cx, &[2, 3], |path, [x, y, across, down, turn, start, end], t| {
            path.ellipse([x, y], [across, down], turn, [start, end], back, t);
        })
    }),
];

pub const PATH_2D: Interface = interface("Path2D")
    .everywhere()
    .constructor(0, |cx| {
        let mut outline = Outline::default();
        if let Some(other) = cx.state_of::<Path2D>(cx.arg(0)) {
            outline = other.0.borrow().clone();
        } else if cx.has(0) {
            for command in spook_svg::parse_path(&cx.string(0)?) {
                let point = |[x, y]: [f32; 2]| [f64::from(x), f64::from(y)];
                match command {
                    Move(to) => outline.move_to(point(to), IDENTITY),
                    Line(to) => outline.line_to(point(to), IDENTITY),
                    Quad(by, to) => outline.quad_to(point(by), point(to), IDENTITY),
                    Cubic(a, b, to) => outline.cubic_to([point(a), point(b), point(to)], IDENTITY),
                    Close => outline.close(),
                }
            }
        }
        cx.construct(Path2D(RefCell::new(outline)))
    })
    .members(&[Method("addPath", 1, |cx| {
        let Some(other) = cx.state_of::<Path2D>(cx.arg(0)) else {
            return cx.type_error("The argument is not a Path2D");
        };
        let matrix = cx.dict(1)?;
        let t = geometry::flat(cx, matrix)?;
        if t.iter().all(|n| n.is_finite()) {
            let other = other.0.borrow().clone();
            cx.state::<Path2D>()?.0.borrow_mut().add_path(&other, t);
        }
        Ok(Value::Undefined)
    })])
    .mixins(&[PATH]);

#[cfg(test)]
mod tests {
    use super::*;

    fn end(outline: &Outline) -> Point {
        outline.current.unwrap().map(|n| (n * 1e6).round() / 1e6)
    }

    #[test]
    fn arcs_end_where_they_should() {
        let mut path = Outline::default();
        path.ellipse([10.0, 10.0], [5.0; 2], 0.0, [0.0, PI], false, IDENTITY);
        assert_eq!(end(&path), [5.0, 10.0]);
        let mut path = Outline::default();
        path.ellipse([0.0, 0.0], [5.0; 2], 0.0, [0.0, FRAC_PI_2], true, IDENTITY);
        assert_eq!((end(&path), path.commands.len()), ([0.0, 5.0], 4));
        let mut path = Outline::default();
        path.move_to([0.0, 0.0], IDENTITY);
        path.arc_to([10.0, 0.0], [10.0, 10.0], 4.0, IDENTITY);
        assert_eq!(end(&path), [10.0, 4.0]);
        assert_eq!(path.commands[1], Line([6.0, 0.0]));
    }

    #[test]
    fn whole_turns_are_circles_in_both_directions() {
        let commands = |angles: Point, back: bool| {
            let mut path = Outline::default();
            path.ellipse([0.0, 0.0], [5.0; 2], 0.0, angles, back, IDENTITY);
            path.commands.len()
        };
        // The start, and one curve for each quarter.
        for (angles, back) in
            [([0.0, TAU], false), ([0.0, TAU], true), ([TAU, 0.0], false), ([TAU, 0.0], true)]
        {
            assert_eq!(commands(angles, back), 5, "{angles:?} {back}");
        }
        assert_eq!(commands([0.0, 2.0 * TAU], true), 5);
        assert_eq!((commands([0.0; 2], true), commands([1.0; 2], false)), (2, 2));
        // It goes the other way, to be cut out of a larger one.
        let mut path = Outline::default();
        path.ellipse([0.0, 0.0], [5.0; 2], 0.0, [0.0, TAU], true, IDENTITY);
        let Cubic(_, _, to) = path.commands[1] else { panic!() };
        assert_eq!(to.map(f32::round), [0.0, -5.0]);
    }

    #[test]
    fn transforms_undo() {
        let t = [2.0, 1.0, -1.0, 3.0, 5.0, 6.0];
        let back = multiply(invert(t).unwrap(), t);
        assert!(back.iter().zip(IDENTITY).all(|(a, b)| (a - b).abs() < 1e-9));
        assert_eq!(invert([0.0; 6]), None);
    }
}
