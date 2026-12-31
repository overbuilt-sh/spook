//! Transforms: <https://drafts.csswg.org/css-transforms/>
//!
//! Known gap: everything is drawn as a parallelogram, even if one side of it is
//! further away.

mod decomposed;
mod space;

pub use decomposed::is_flat;
pub use space::{depth, flattened, is_from_behind, moved, multiply, viewed};

use super::calc::share;
use super::image::{angle, position};
use super::mix::How;
use super::property::{Longhand, keyword, length, number};
use super::route::{Facing, Route};
use super::{Length, LengthPercentage};
use crate::syntax::{Cursor, Token};

/// In columns, as `matrix3d()` has it.
pub type Matrix = [[f32; 4]; 4];

pub const IDENTITY: Matrix =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// One transform function.
#[derive(Clone, Debug, PartialEq)]
pub enum Transform<L> {
    Translate([L; 3]),
    Scale([f32; 3]),
    /// Around an axis, by an angle in radians.
    Rotate([f32; 3], f32),
    /// The angles that vertical and horizontal lines are tilted by.
    Skew([f32; 2]),
    /// How far away the viewer is, if at all.
    Perspective(Option<L>),
    Matrix(Box<Matrix>),
    /// Two lists that only become something in between as matrices, for which
    /// the size of the box has to be known.
    Mixed(Box<Mixed<L>>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mixed<L> {
    from: Vec<Transform<L>>,
    to: Vec<Transform<L>>,
    how: How,
}

impl Transform<LengthPercentage> {
    /// The same for something this many times as large.
    pub fn zoomed(&self, by: f32) -> Self {
        let mut transform = self.map(&|length| length.zoomed(by));
        transform.zoom_matrices(by);
        transform
    }

    /// Does this only for matrices, whose lengths are not told apart.
    pub fn zoom_matrices(&mut self, by: f32) {
        match self {
            Self::Matrix(matrix) => {
                for (index, column) in matrix.iter_mut().enumerate() {
                    if index == 3 {
                        column[..3].iter_mut().for_each(|cell| *cell *= by);
                    } else {
                        column[3] /= by;
                    }
                }
            }
            Self::Mixed(mixed) => {
                mixed.from.iter_mut().chain(&mut mixed.to).for_each(|one| one.zoom_matrices(by));
            }
            _ => {}
        }
    }
}

impl<L> Transform<L> {
    pub fn map<M>(&self, length: &impl Fn(&L) -> M) -> Transform<M> {
        match self {
            Self::Translate(by) => Transform::Translate(by.each_ref().map(length)),
            Self::Scale(by) => Transform::Scale(*by),
            Self::Rotate(axis, angle) => Transform::Rotate(*axis, *angle),
            Self::Skew(angles) => Transform::Skew(*angles),
            Self::Perspective(distance) => Transform::Perspective(distance.as_ref().map(length)),
            Self::Matrix(matrix) => Transform::Matrix(matrix.clone()),
            Self::Mixed(mixed) => {
                let all = |list: &[Self]| list.iter().map(|one| one.map(length)).collect();
                Transform::Mixed(Box::new(Mixed {
                    from: all(&mixed.from),
                    to: all(&mixed.to),
                    how: mixed.how,
                }))
            }
        }
    }
}

const Z: [f32; 3] = [0.0, 0.0, 1.0];

impl Transform<LengthPercentage> {
    fn matrix(&self, [width, height]: [f32; 2]) -> Matrix {
        match self {
            Self::Translate([x, y, z]) => translation([x.resolve(width), y.resolve(height), z.resolve(0.0)]),
            Self::Scale(by) => scaling(*by),
            Self::Rotate(axis, angle) => rotation(*axis, *angle),
            Self::Skew([x, y]) => skewing(*x, *y),
            Self::Perspective(distance) => {
                let mut matrix = IDENTITY;
                if let Some(distance) = distance {
                    matrix[2][3] = -1.0 / distance.resolve(0.0).max(1.0);
                }
                matrix
            }
            Self::Matrix(matrix) => **matrix,
            Self::Mixed(mixed) => {
                let [from, to] = [&mixed.from, &mixed.to].map(|list| product(list, [width, height]));
                decomposed::mix(&from, &to, mixed.how)
            }
        }
    }

    /// Whether the size of the box makes a difference.
    fn has_percentage(&self) -> bool {
        match self {
            Self::Translate(by) => by.iter().any(LengthPercentage::has_percentage),
            Self::Mixed(mixed) => mixed.from.iter().chain(&mixed.to).any(Self::has_percentage),
            _ => false,
        }
    }

    /// How many mixed ones are inside of each other.
    fn depth(&self) -> usize {
        match self {
            Self::Mixed(mixed) => 1 + mixed.from.iter().chain(&mixed.to).map(Self::depth).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// One of the same kind that does nothing.
    fn nothing(&self) -> Self {
        match self {
            Self::Translate(_) => Self::Translate([const { LengthPercentage::ZERO }; 3]),
            Self::Scale(_) => Self::Scale([1.0; 3]),
            Self::Rotate(axis, _) => Self::Rotate(*axis, 0.0),
            Self::Skew(_) => Self::Skew([0.0; 2]),
            Self::Perspective(_) => Self::Perspective(None),
            Self::Matrix(_) | Self::Mixed(_) => Self::Matrix(IDENTITY.into()),
        }
    }

    /// `None` if the two are not of the same kind.
    fn mix(&self, other: &Self, how: How) -> Option<Self> {
        Some(match (self, other) {
            (Self::Translate(a), Self::Translate(b)) => Self::Translate(how.lengths(a, b)),
            (Self::Scale(a), Self::Scale(b)) => {
                Self::Scale(std::array::from_fn(|at| how.numbers(a[at], b[at], 1.0)))
            }
            (Self::Rotate(axis, a), Self::Rotate(other, b)) => {
                let axis = if *a == 0.0 {
                    other
                } else if *b == 0.0 || is_same_way(*axis, *other) {
                    axis
                } else {
                    let (axis, angle) = decomposed::turn_around([(*axis, *a), (*other, *b)], how);
                    return Some(Self::Rotate(axis, angle));
                };
                Self::Rotate(*axis, how.number(*a, *b))
            }
            (Self::Skew(a), Self::Skew(b)) => Self::Skew(how.pair(*a, *b)),
            (Self::Perspective(a), Self::Perspective(b)) => {
                let near = |distance: &Option<LengthPercentage>| {
                    distance.as_ref().map_or(0.0, |distance| 1.0 / distance.resolve(0.0).max(1.0))
                };
                let near = how.number(near(a), near(b));
                Self::Perspective((near > 0.0).then_some(LengthPercentage::Px(1.0 / near)))
            }
            (Self::Matrix(a), Self::Matrix(b)) => {
                if !(decomposed::can_mix(a) && decomposed::can_mix(b)) {
                    return None;
                }
                Self::Matrix(decomposed::mix(a, b, how).into())
            }
            _ => return None,
        })
    }
}

fn is_same_way(a: [f32; 3], b: [f32; 3]) -> bool {
    let length = |[x, y, z]: [f32; 3]| (x * x + y * y + z * z).sqrt();
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    dot >= length(a) * length(b) * 0.999_999
}

fn product(list: &[Transform<LengthPercentage>], size: [f32; 2]) -> Matrix {
    list.iter().fold(IDENTITY, |all, one| multiply(&all, &one.matrix(size)))
}

/// Mixes lists of transforms: <https://drafts.csswg.org/css-transforms/#interpolation-of-transforms>
pub fn mix(
    a: &[Transform<LengthPercentage>],
    b: &[Transform<LengthPercentage>],
    how: How,
) -> Option<Vec<Transform<LengthPercentage>>> {
    // Those that keep being interrupted must not grow forever.
    const DEEPEST: usize = 8;
    match how {
        How::Add => return Some(a.iter().chain(b).cloned().collect()),
        // Without any, the way starts or ends at functions that do nothing.
        How::Between(0.0) if !a.is_empty() => return Some(a.to_vec()),
        How::Between(1.0) if !b.is_empty() => return Some(b.to_vec()),
        _ => {}
    }
    let mut mixed = Vec::new();
    for at in 0..a.len().max(b.len()) {
        let nothing = a.get(at).or(b.get(at))?.nothing();
        if let Some(one) = a.get(at).unwrap_or(&nothing).mix(b.get(at).unwrap_or(&nothing), how) {
            mixed.push(one);
            continue;
        }
        let rest = |list: &[Transform<LengthPercentage>]| list.get(at..).unwrap_or_default().to_vec();
        let rest = Transform::Mixed(Box::new(Mixed { from: rest(a), to: rest(b), how }));
        if rest.depth() > DEEPEST {
            return None;
        }
        if rest.has_percentage() {
            mixed.push(rest);
        } else {
            let ends = [&a[at.min(a.len())..], &b[at.min(b.len())..]].map(|list| product(list, [0.0; 2]));
            if !ends.iter().all(decomposed::can_mix) {
                return None;
            }
            mixed.push(Transform::Matrix(rest.matrix([0.0; 2]).into()));
        }
        break;
    }
    Some(mixed)
}

/// Mixes `translate`, `rotate` or `scale`.
pub fn mix_single(
    a: Option<&Transform<LengthPercentage>>,
    b: Option<&Transform<LengthPercentage>>,
    how: How,
) -> Option<Option<Transform<LengthPercentage>>> {
    let Some(any) = a.or(b) else { return Some(None) };
    let nothing = any.nothing();
    let (a, b) = (a.unwrap_or(&nothing), b.unwrap_or(&nothing));
    if let (How::Add, Transform::Scale(a), Transform::Scale(b)) = (how, a, b) {
        return Some(Some(Transform::Scale(std::array::from_fn(|at| a[at] * b[at]))));
    }
    // For the others, adding is the same either way.
    let how = if how == How::Add { How::Accumulate } else { how };
    a.mix(b, how).map(Some)
}

/// The starting point and anchor of a motion path. Neither keyword is a
/// coordinate until the path and reference box are known.
#[derive(Clone, Debug, PartialEq)]
pub enum OffsetPosition {
    Normal,
    Auto,
    At([LengthPercentage; 2]),
}

/// These alone do not cause a transform or establish a containing block, unless
/// there is a path. Keep them separate from the transforms used during layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Origins {
    /// The path that the box is placed along.
    pub route: Option<Route<LengthPercentage>>,
    pub facing: Facing,
    pub anchor: OffsetPosition,
    pub offset: OffsetPosition,
    pub distance: LengthPercentage,
    pub perspective: [LengthPercentage; 2],
    /// How far away the viewer of the children is, if they are seen like that.
    pub viewer: Option<f32>,
    /// Whether children share a 3D space with this.
    pub keeps_depth: bool,
}

impl Default for Origins {
    fn default() -> Self {
        Self {
            route: None,
            facing: Facing::default(),
            anchor: OffsetPosition::Auto,
            offset: OffsetPosition::Normal,
            distance: LengthPercentage::ZERO,
            perspective: [const { LengthPercentage::Percent(50.0) }; 2],
            viewer: None,
            keeps_depth: false,
        }
    }
}

/// Where a path puts a box: <https://drafts.fxtf.org/motion-1/#calculating-path-transform>
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    /// The point of the path, from the corner that transforms are around.
    pub at: [f32; 2],
    /// How far the box is turned there, in radians.
    pub angle: f32,
    /// The point of the box that is put there, if that is not its origin.
    pub anchor: Option<[LengthPercentage; 2]>,
}

/// Everything that transforms an element, except for a path.
#[derive(Clone, Debug, PartialEq)]
pub struct TransformStyle {
    pub translate: Option<Transform<LengthPercentage>>,
    pub rotate: Option<Transform<LengthPercentage>>,
    pub scale: Option<Transform<LengthPercentage>>,
    pub list: Vec<Transform<LengthPercentage>>,
    /// `None` is the middle of a box, or the origin of a shape in SVG.
    pub origin: Option<[LengthPercentage; 3]>,
    /// Whether this shows when seen from behind.
    pub backface: bool,
}

impl Default for TransformStyle {
    fn default() -> Self {
        Self { translate: None, rotate: None, scale: None, list: Vec::new(), origin: None, backface: true }
    }
}

fn translation([x, y, z]: [f32; 3]) -> Matrix {
    let mut matrix = IDENTITY;
    matrix[3] = [x, y, z, 1.0];
    matrix
}

/// How many times as large something gets by this, if it stays around its place.
pub fn largest<L>(list: &[Transform<L>]) -> Option<f32> {
    list.iter().try_fold(1.0, |most, one| match one {
        Transform::Rotate(..) => Some(most),
        Transform::Scale(by) => Some(most * by.iter().fold(1.0f32, |most, by| most.max(by.abs()))),
        _ => None,
    })
}

/// The same for a property that only changes how a box looks.
pub fn is_only_a_look(property: Longhand) -> bool {
    matches!(property, Longhand::Opacity | Longhand::Color | Longhand::BackgroundColor)
}

impl TransformStyle {
    /// Makes something this many times as wide, from its left or right side.
    pub fn squeezed(by: f32, from_right: bool) -> Self {
        let side = LengthPercentage::Percent(if from_right { 100.0 } else { 0.0 });
        let origin = Some([side, LengthPercentage::ZERO, LengthPercentage::ZERO]);
        Self { scale: Some(Transform::Scale([by, 1.0, 1.0])), origin, ..Self::default() }
    }

    pub fn is_none(&self) -> bool {
        self.translate.is_none() && self.rotate.is_none() && self.scale.is_none() && self.list.is_empty()
    }

    /// The transform of a box of this size around its top left corner, as
    /// `[a, b, c, d, e, f]`, mapping (x, y) to (ax + cy + e, bx + dy + f).
    /// Nothing is left of a box that only shows from the front, if it is seen
    /// from behind.
    pub fn matrix(&self, width: f32, height: f32) -> [f32; 6] {
        self.matrix_in([0.0, 0.0, width, height])
    }

    /// The same with an area of the box, `[x, y, width, height]`, that
    /// percentages and the origin go by.
    pub fn matrix_in(&self, area: [f32; 4]) -> [f32; 6] {
        self.around([area[2] / 2.0, area[3] / 2.0], area, None)
    }

    /// The same for a box that a path puts somewhere.
    pub fn matrix_along(&self, area: [f32; 4], placed: Option<&Placed>) -> [f32; 6] {
        self.around([area[2] / 2.0, area[3] / 2.0], area, placed)
    }

    /// The transform of a shape in SVG. Its reference box, `[x, y, width,
    /// height]`, is what percentages and the origin go by.
    pub fn shape_matrix(&self, area: [f32; 4], placed: Option<&Placed>) -> [f32; 6] {
        self.around([0.0; 2], area, placed)
    }

    /// What the list comes to in a box of this size, for scripts.
    pub fn list_matrix(&self, size: [f32; 2]) -> Matrix {
        product(&self.list, size)
    }

    /// `usual` is the origin if none is set, from the corner of the area.
    fn around(&self, usual: [f32; 2], area: [f32; 4], placed: Option<&Placed>) -> [f32; 6] {
        let m = self.deep(usual, area, placed);
        let turned = m[0][0] * m[1][1] - m[0][1] * m[1][0] < 0.0 && m[2][2] < 0.0;
        if turned && !self.backface || space::is_lost(&m) {
            return [0.0; 6];
        }
        let w = if m[3][3] == 0.0 { 1.0 } else { m[3][3] };
        let flat = [m[0][0], m[0][1], m[1][0], m[1][1], m[3][0], m[3][1]].map(|n| n / w);
        if flat.iter().all(|n| n.is_finite()) { flat } else { [0.0; 6] }
    }

    /// The same as [`Self::matrix_along`] with the depth.
    pub fn deep_along(&self, area: [f32; 4], placed: Option<&Placed>) -> Matrix {
        self.deep([area[2] / 2.0, area[3] / 2.0], area, placed)
    }

    fn deep(&self, usual: [f32; 2], [x, y, width, height]: [f32; 4], placed: Option<&Placed>) -> Matrix {
        let vector =
            |[x, y, z]: &[LengthPercentage; 3]| [x.resolve(width), y.resolve(height), z.resolve(0.0)];
        let mut origin = self.origin.as_ref().map_or([usual[0], usual[1], 0.0], vector);
        origin[0] += x;
        origin[1] += y;
        let mut matrix = translation(origin);
        let single = [&self.translate, &self.rotate, &self.scale];
        for transform in single.into_iter().flatten() {
            matrix = multiply(&matrix, &transform.matrix([width, height]));
        }
        if let Some(Placed { at, angle, anchor }) = placed {
            let anchor = match anchor {
                Some([across, down]) => [x + across.resolve(width), y + down.resolve(height)],
                None => [origin[0], origin[1]],
            };
            let steps = [
                translation([at[0] - origin[0], at[1] - origin[1], 0.0]),
                rotation(Z, *angle),
                translation([origin[0] - anchor[0], origin[1] - anchor[1], 0.0]),
            ];
            matrix = steps.iter().fold(matrix, |all, step| multiply(&all, step));
        }
        for transform in &self.list {
            matrix = multiply(&matrix, &transform.matrix([width, height]));
        }
        multiply(&matrix, &translation(origin.map(|n| -n)))
    }
}

/// Both of an angle. Quarter turns are exact, so that edges stay sharp.
fn sin_cos(angle: f32) -> (f32, f32) {
    let quarters = angle / std::f32::consts::FRAC_PI_2;
    if (quarters - quarters.round()).abs() < 1e-5 {
        return match (quarters.round() as i64).rem_euclid(4) {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
    }
    angle.sin_cos()
}

fn rotation([x, y, z]: [f32; 3], angle: f32) -> Matrix {
    let length = (x * x + y * y + z * z).sqrt();
    if !(length > 0.0 && length.is_finite()) {
        return IDENTITY;
    }
    let (x, y, z) = (x / length, y / length, z / length);
    let (sin, cos) = sin_cos(angle);
    let rest = 1.0 - cos;
    [
        [cos + x * x * rest, y * x * rest + z * sin, z * x * rest - y * sin, 0.0],
        [x * y * rest - z * sin, cos + y * y * rest, z * y * rest + x * sin, 0.0],
        [x * z * rest + y * sin, y * z * rest - x * sin, cos + z * z * rest, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn scaling([x, y, z]: [f32; 3]) -> Matrix {
    [[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, z, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

fn is_length(length: &Length) -> bool {
    match length {
        Length::Percent(_) => false,
        Length::Calc(calc) => !calc.has_percentage(),
        _ => true,
    }
}

/// The value of `transform`. Empty for `none`.
pub fn transforms(mut cursor: Cursor) -> Option<Vec<Transform<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then(Vec::new);
    }
    let mut list = Vec::new();
    while !cursor.is_empty() {
        let Token::Function(name) = cursor.next()? else { return None };
        list.push(function(&name.to_ascii_lowercase(), cursor.block(&Token::CloseParen))?);
        cursor.skip_whitespace();
    }
    (!list.is_empty()).then_some(list)
}

fn function(name: &str, body: Cursor) -> Option<Transform<Length>> {
    fn all<T>(parts: &[Cursor], parse: impl Fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
        let one = |mut part: Cursor| parse(&mut part).filter(|_| part.is_empty());
        parts.iter().map(|part| one(*part)).collect()
    }
    let mut parts = body.split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let count = parts.len();
    let zero = || Length::Px(0.0);
    if name.starts_with("translate") {
        let lengths = all(&parts, length)?;
        let depth = |length: &Length| is_length(length).then(|| length.clone());
        let by = match (name, lengths.as_slice()) {
            ("translate" | "translatex", [x]) => [x.clone(), zero(), zero()],
            ("translate", [x, y]) => [x.clone(), y.clone(), zero()],
            ("translatey", [y]) => [zero(), y.clone(), zero()],
            ("translatez", [z]) => [zero(), zero(), depth(z)?],
            ("translate3d", [x, y, z]) => [x.clone(), y.clone(), depth(z)?],
            _ => return None,
        };
        return Some(Transform::Translate(by));
    }
    let matrix = match name {
        "matrix" => {
            let [a, b, c, d, e, f] = <[f32; 6]>::try_from(all(&parts, number)?).ok()?;
            [[a, b, 0.0, 0.0], [c, d, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [e, f, 0.0, 1.0]]
        }
        "matrix3d" => {
            let numbers = all(&parts, number)?;
            <Matrix>::try_from(numbers.as_chunks::<4>().0).ok().filter(|_| count == 16)?
        }
        "scale" | "scalex" | "scaley" | "scalez" | "scale3d" => {
            let factors = all(&parts, share)?;
            return Some(Transform::Scale(match (name, factors.as_slice()) {
                ("scale", [both]) => [*both, *both, 1.0],
                ("scale", [x, y]) => [*x, *y, 1.0],
                ("scalex", [x]) => [*x, 1.0, 1.0],
                ("scaley", [y]) => [1.0, *y, 1.0],
                ("scalez", [z]) => [1.0, 1.0, *z],
                ("scale3d", [x, y, z]) => [*x, *y, *z],
                _ => return None,
            }));
        }
        "rotate3d" => {
            let axis = <[f32; 3]>::try_from(all(parts.get(..3)?, number)?).ok()?;
            let angle = *all(parts.get(3..).filter(|_| count == 4)?, angle)?.first()?;
            return Some(Transform::Rotate(axis, angle));
        }
        "perspective" => {
            if count == 1 && keyword(&mut parts[0], &[("none", ())]).is_some() {
                return parts[0].is_empty().then_some(Transform::Perspective(None));
            }
            let [distance] = <[Length; 1]>::try_from(all(&parts, length)?).ok()?;
            return is_length(&distance).then_some(Transform::Perspective(Some(distance)));
        }
        _ => {
            let angles = all(&parts, angle)?;
            return Some(match (name, angles.as_slice()) {
                ("rotate" | "rotatez", [angle]) => Transform::Rotate(Z, *angle),
                ("rotatex", [angle]) => Transform::Rotate([1.0, 0.0, 0.0], *angle),
                ("rotatey", [angle]) => Transform::Rotate([0.0, 1.0, 0.0], *angle),
                ("skewx" | "skew", [x]) => Transform::Skew([*x, 0.0]),
                ("skewy", [y]) => Transform::Skew([0.0, *y]),
                ("skew", [x, y]) => Transform::Skew([*x, *y]),
                _ => return None,
            });
        }
    };
    Some(Transform::Matrix(matrix.into()))
}

fn skewing(x: f32, y: f32) -> Matrix {
    let mut matrix = IDENTITY;
    (matrix[1][0], matrix[0][1]) = (x.tan(), y.tan());
    matrix
}

/// `translate`, where `None` inside is `none`.
pub fn translate(mut cursor: Cursor) -> Option<Option<Transform<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then_some(None);
    }
    let mut by = [Length::Px(0.0), Length::Px(0.0), Length::Px(0.0)];
    let mut count = 0;
    while !cursor.is_empty() {
        *by.get_mut(count)? = length(&mut cursor)?;
        count += 1;
        cursor.skip_whitespace();
    }
    (count > 0 && is_length(&by[2])).then_some(Some(Transform::Translate(by)))
}

/// `scale`, likewise.
pub fn scale(mut cursor: Cursor) -> Option<Option<Transform<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then_some(None);
    }
    let mut factors = Vec::new();
    while !cursor.is_empty() {
        factors.push(share(&mut cursor)?);
        cursor.skip_whitespace();
    }
    let factors = match factors.as_slice() {
        [both] => [*both, *both, 1.0],
        [x, y] => [*x, *y, 1.0],
        [x, y, z] => [*x, *y, *z],
        _ => return None,
    };
    Some(Some(Transform::Scale(factors)))
}

/// `rotate`, likewise: an angle, and an axis before or after it.
pub fn rotate(mut cursor: Cursor) -> Option<Option<Transform<Length>>> {
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        return cursor.is_empty().then_some(None);
    }
    let (mut turn, mut axis) = (None, None);
    while !cursor.is_empty() {
        let axes = [("x", [1.0, 0.0, 0.0]), ("y", [0.0, 1.0, 0.0]), ("z", [0.0, 0.0, 1.0])];
        if axis.is_none()
            && let Some(named) = keyword(&mut cursor, &axes)
        {
            axis = Some(named);
        } else if axis.is_none() && matches!(cursor.peek(), Some(Token::Number(_))) {
            let mut numbers = [0.0; 3];
            for value in &mut numbers {
                *value = number(&mut cursor)?;
                cursor.skip_whitespace();
            }
            axis = Some(numbers);
        } else if turn.is_none() {
            turn = Some(angle(&mut cursor)?);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    Some(Some(Transform::Rotate(axis.unwrap_or(Z), turn?)))
}

pub fn origin(mut cursor: Cursor) -> Option<[Length; 3]> {
    // A third value is the depth, which `position` would misread.
    let mut words = 0;
    let mut depth = cursor;
    while words < 2 && !depth.is_empty() {
        let mut one = depth;
        if length(&mut one).is_none() {
            one.next();
        }
        depth = one;
        depth.skip_whitespace();
        words += 1;
    }
    let used = cursor.tokens().len() - depth.tokens().len();
    let mut place = Cursor::new(&cursor.tokens()[..used]);
    place.trim();
    let [x, y] = position(&mut place).filter(|_| place.is_empty())?;
    cursor = depth;
    if cursor.is_empty() {
        return Some([x, y, Length::Px(0.0)]);
    }
    let z = length(&mut cursor).filter(is_length)?;
    cursor.skip_whitespace();
    cursor.is_empty().then_some([x, y, z])
}
