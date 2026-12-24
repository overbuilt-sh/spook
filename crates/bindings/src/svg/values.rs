//! Numbers, lengths, angles and transforms:
//! <https://svgwg.org/svg2-draft/types.html>,
//! <https://svgwg.org/svg2-draft/coords.html#InterfaceSVGTransform>

use super::animated::Animated;
use super::list::List;
use super::{Data, Home, Side, float, make, read, write};
use crate::cssom::geometry;
use crate::webidl::Member::{Attr, Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::svg::{leading_number, multiply, numbers, transform_functions};
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};

/// An object with a value, maybe a part of something.
pub struct Item {
    pub data: RefCell<Data>,
    pub home: Cell<Home>,
}

impl State for Item {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.home.get().owner);
    }
}

impl Data {
    /// How an attribute says it.
    pub fn text(&self) -> String {
        match self {
            Self::Number(number) => plain(*number),
            Self::Length(number, unit) => plain(*number) + LENGTH_UNITS[*unit].0,
            Self::Angle(number, unit) => plain(*number) + ANGLE_UNITS[*unit].0,
            Self::Point([x, y]) => format!("{} {}", plain(*x as f32), plain(*y as f32)),
            Self::Rect(r) => [r.x, r.y, r.width, r.height].map(|n| plain(n as f32)).join(" "),
            Self::Ratio(align, meet) => {
                let align = ALIGNMENTS[usize::from(*align) - 1];
                if *meet == 2 { format!("{align} slice") } else { align.to_owned() }
            }
            Self::Transform(transform) => transform.text(),
            Self::Matrix(matrix) => Transform::from_matrix(*matrix).text(),
            Self::Word(word) | Self::Unknown(word) => word.to_string(),
        }
    }
}

/// A number without an exponent.
pub fn plain(number: f32) -> String {
    // Zero has no sign here.
    if number == 0.0 { "0".to_owned() } else { number.to_string() }
}

fn clamped(number: f64) -> f32 {
    number.clamp(f32::MIN.into(), f32::MAX.into()) as f32
}

pub const NUMBER: Interface = interface("SVGNumber").members(&[Attr(
    "value",
    |cx| match read(cx, cx.this)? {
        Data::Number(number) => Ok(f64::from(number).into()),
        _ => Ok(Value::Undefined),
    },
    |cx| {
        let number = float(cx, 0)?;
        read(cx, cx.this)?;
        write(cx, cx.this, Some(Data::Number(number)))?;
        Ok(Value::Undefined)
    },
)]);

// Lengths.

/// Units and how many pixels they are, which for some depends on the element.
/// The first ten have a number in the interface.
const LENGTH_UNITS: [(&str, Option<f64>); 35] = [
    ("", Some(1.0)),
    ("%", None),
    ("em", None),
    ("ex", None),
    ("px", Some(1.0)),
    ("cm", Some(96.0 / 2.54)),
    ("mm", Some(96.0 / 25.4)),
    ("in", Some(96.0)),
    ("pt", Some(96.0 / 72.0)),
    ("pc", Some(16.0)),
    ("q", Some(96.0 / 101.6)),
    ("rem", None),
    ("ch", None),
    ("ic", None),
    ("cap", None),
    ("lh", None),
    ("rlh", None),
    ("rex", None),
    ("rch", None),
    ("ric", None),
    ("rcap", None),
    ("vw", None),
    ("vh", None),
    ("vmin", None),
    ("vmax", None),
    ("vi", None),
    ("vb", None),
    ("svw", None),
    ("svh", None),
    ("lvw", None),
    ("lvh", None),
    ("dvw", None),
    ("dvh", None),
    ("dvmin", None),
    ("dvmax", None),
];

/// Takes the place of a unit in what only styles can tell.
const UNKNOWN: usize = usize::MAX;

pub fn length(text: &str) -> Option<Data> {
    let (number, unit) = leading_number(text.trim_ascii())?;
    let unit = LENGTH_UNITS.iter().position(|(name, _)| name.eq_ignore_ascii_case(unit))?;
    number.is_finite().then_some(Data::Length(number, unit))
}

/// The element that a value is for, and what its percentages refer to.
fn context(cx: &Cx, object: Value) -> (Option<NodeId>, Side) {
    let owner = super::home(cx, object).unwrap_or_default().owner;
    if let Some(list) = cx.state_of::<List>(owner) {
        (cx.node_of(list.element), list.kind.side())
    } else if let Some(animated) = cx.state_of::<Animated>(owner) {
        (cx.node_of(animated.element), animated.kind.side())
    } else {
        (None, Side::Both)
    }
}

/// How many pixels a unit is for this length.
fn unit_size(cx: &Cx, unit: usize) -> f64 {
    let Some(&(name, size)) = LENGTH_UNITS.get(unit) else { return 1.0 };
    size.unwrap_or_else(|| {
        let (node, side) = context(cx, cx.this);
        let view = node.map_or_else(|| cx.window().view.clone(), |node| cx.view_of(node));
        view.svg_unit(node, name, side)
    })
}

fn this_length(cx: &mut Cx) -> JsResult<(f32, usize)> {
    match read(cx, cx.this)? {
        Data::Length(number, unit) => Ok((number, unit)),
        Data::Unknown(_) => Ok((0.0, UNKNOWN)),
        _ => cx.type_error("Illegal invocation"),
    }
}

/// The type of a unit in `newValueSpecifiedUnits` and the like.
fn unit(cx: &mut Cx, count: usize) -> JsResult<usize> {
    let kind = cx.vm.to_uint32(cx.arg(0))? as u16;
    Ok(usize::from(kind).checked_sub(1).filter(|unit| *unit < count).unwrap_or(usize::MAX))
}

fn known_unit(cx: &mut Cx, unit: usize) -> JsResult<()> {
    if unit == usize::MAX {
        return cx.throw("NotSupportedError", "There is no such unit");
    }
    Ok(())
}

fn check(cx: &mut Cx) -> JsResult<()> {
    super::home(cx, cx.this).unwrap_or_default().check(cx)
}

fn change(cx: &mut Cx, data: Data) -> JsResult {
    write(cx, cx.this, Some(data))?;
    Ok(Value::Undefined)
}

/// A number of pixels in another unit.
fn in_unit(cx: &Cx, pixels: f64, unit: usize) -> Data {
    let size = unit_size(cx, unit);
    Data::Length(if size == 0.0 { 0.0 } else { clamped(pixels / size) }, unit)
}

fn type_of(unit: usize, count: usize) -> Value {
    (if unit < count { unit as f64 + 1.0 } else { 0.0 }).into()
}

pub const LENGTH: Interface = interface("SVGLength").members(&[
    Const("SVG_LENGTHTYPE_UNKNOWN", 0.0),
    Const("SVG_LENGTHTYPE_NUMBER", 1.0),
    Const("SVG_LENGTHTYPE_PERCENTAGE", 2.0),
    Const("SVG_LENGTHTYPE_EMS", 3.0),
    Const("SVG_LENGTHTYPE_EXS", 4.0),
    Const("SVG_LENGTHTYPE_PX", 5.0),
    Const("SVG_LENGTHTYPE_CM", 6.0),
    Const("SVG_LENGTHTYPE_MM", 7.0),
    Const("SVG_LENGTHTYPE_IN", 8.0),
    Const("SVG_LENGTHTYPE_PT", 9.0),
    Const("SVG_LENGTHTYPE_PC", 10.0),
    Get("unitType", |cx| Ok(type_of(this_length(cx)?.1, 10))),
    Attr(
        "value",
        |cx| {
            let (number, unit) = this_length(cx)?;
            Ok(f64::from(clamped(f64::from(number) * unit_size(cx, unit))).into())
        },
        |cx| {
            let pixels = float(cx, 0)?;
            check(cx)?;
            let unit = Some(this_length(cx)?.1).filter(|unit| *unit != UNKNOWN).unwrap_or(0);
            let data = in_unit(cx, pixels.into(), unit);
            change(cx, data)
        },
    ),
    Attr(
        "valueInSpecifiedUnits",
        |cx| Ok(f64::from(this_length(cx)?.0).into()),
        |cx| {
            let number = float(cx, 0)?;
            check(cx)?;
            let unit = Some(this_length(cx)?.1).filter(|unit| *unit != UNKNOWN).unwrap_or(0);
            change(cx, Data::Length(number, unit))
        },
    ),
    Attr(
        "valueAsString",
        |cx| {
            this_length(cx)?;
            let text = read(cx, cx.this)?.text();
            cx.new_string(&text)
        },
        |cx| {
            let text = cx.string(0)?;
            check(cx)?;
            match length(&text) {
                Some(data) => change(cx, data),
                None => cx.throw("SyntaxError", "That is not a length"),
            }
        },
    ),
    Method("newValueSpecifiedUnits", 2, |cx| {
        let (unit, number) = (unit(cx, 10)?, float(cx, 1)?);
        check(cx)?;
        known_unit(cx, unit)?;
        change(cx, Data::Length(number, unit))
    }),
    Method("convertToSpecifiedUnits", 1, |cx| {
        let new = unit(cx, 10)?;
        check(cx)?;
        known_unit(cx, new)?;
        let (number, unit) = this_length(cx)?;
        let pixels = f64::from(number) * unit_size(cx, unit);
        let data = in_unit(cx, pixels, new);
        change(cx, data)
    }),
]);

// Angles.

/// Units and how many degrees they are. The last has no number in the
/// interface.
const ANGLE_UNITS: [(&str, f64); 5] =
    [("", 1.0), ("deg", 1.0), ("rad", 180.0 / std::f64::consts::PI), ("grad", 0.9), ("turn", 360.0)];

pub fn angle(text: &str) -> Option<Data> {
    let (number, unit) = leading_number(text.trim_ascii())?;
    let unit = ANGLE_UNITS.iter().position(|(name, _)| name.eq_ignore_ascii_case(unit))?;
    number.is_finite().then_some(Data::Angle(number, unit))
}

fn this_angle(cx: &mut Cx) -> JsResult<(f32, usize)> {
    match read(cx, cx.this)? {
        Data::Angle(number, unit) => Ok((number, unit)),
        _ => cx.type_error("Illegal invocation"),
    }
}

fn degrees((number, unit): (f32, usize)) -> f32 {
    clamped(f64::from(number) * ANGLE_UNITS[unit].1)
}

pub const ANGLE: Interface = interface("SVGAngle").members(&[
    Const("SVG_ANGLETYPE_UNKNOWN", 0.0),
    Const("SVG_ANGLETYPE_UNSPECIFIED", 1.0),
    Const("SVG_ANGLETYPE_DEG", 2.0),
    Const("SVG_ANGLETYPE_RAD", 3.0),
    Const("SVG_ANGLETYPE_GRAD", 4.0),
    Get("unitType", |cx| Ok(type_of(this_angle(cx)?.1, 4))),
    Attr(
        "value",
        |cx| Ok(f64::from(degrees(this_angle(cx)?)).into()),
        |cx| {
            let number = float(cx, 0)?;
            check(cx)?;
            let (_, unit) = this_angle(cx)?;
            change(cx, Data::Angle(clamped(f64::from(number) / ANGLE_UNITS[unit].1), unit))
        },
    ),
    Attr(
        "valueInSpecifiedUnits",
        |cx| Ok(f64::from(this_angle(cx)?.0).into()),
        |cx| {
            let number = float(cx, 0)?;
            check(cx)?;
            let (_, unit) = this_angle(cx)?;
            change(cx, Data::Angle(number, unit))
        },
    ),
    Attr(
        "valueAsString",
        |cx| {
            let (number, unit) = this_angle(cx)?;
            cx.new_string(&Data::Angle(number, unit).text())
        },
        |cx| {
            let text = cx.string(0)?;
            check(cx)?;
            match angle(&text) {
                Some(data) => change(cx, data),
                None => cx.throw("SyntaxError", "That is not an angle"),
            }
        },
    ),
    Method("newValueSpecifiedUnits", 2, |cx| {
        let (unit, number) = (unit(cx, 4)?, float(cx, 1)?);
        check(cx)?;
        known_unit(cx, unit)?;
        change(cx, Data::Angle(number, unit))
    }),
    Method("convertToSpecifiedUnits", 1, |cx| {
        let new = unit(cx, 4)?;
        check(cx)?;
        known_unit(cx, new)?;
        let (number, unit) = this_angle(cx)?;
        let degrees = f64::from(number) * ANGLE_UNITS[unit].1;
        change(cx, Data::Angle(clamped(degrees / ANGLE_UNITS[new].1), new))
    }),
]);

// How to fit something into an area.

const ALIGNMENTS: [&str; 10] = [
    "none", "xMinYMin", "xMidYMin", "xMaxYMin", "xMinYMid", "xMidYMid", "xMaxYMid", "xMinYMax", "xMidYMax",
    "xMaxYMax",
];

/// A `preserveAspectRatio` attribute, or what it is at first if this is wrong.
pub fn ratio(text: Option<&str>) -> Data {
    let parsed = text.and_then(|text| {
        let mut words = text.split_ascii_whitespace();
        let align = words.next()?;
        let align = ALIGNMENTS.iter().position(|name| *name == align)?;
        let meet = match words.next() {
            None | Some("meet") => 1,
            Some("slice") => 2,
            Some(_) => return None,
        };
        words.next().is_none().then_some(Data::Ratio(align as u16 + 1, meet))
    });
    parsed.unwrap_or(Data::Ratio(6, 1))
}

fn this_ratio(cx: &mut Cx) -> JsResult<[u16; 2]> {
    match read(cx, cx.this)? {
        Data::Ratio(align, meet) => Ok([align, meet]),
        _ => cx.type_error("Illegal invocation"),
    }
}

fn set_ratio(cx: &mut Cx, index: usize, count: u16) -> JsResult {
    let value = cx.vm.to_uint32(cx.arg(0))? as u16;
    check(cx)?;
    if value == 0 || value > count {
        return cx.type_error("There is no such value");
    }
    let mut ratio = this_ratio(cx)?;
    ratio[index] = value;
    change(cx, Data::Ratio(ratio[0], ratio[1]))
}

pub const RATIO: Interface = interface("SVGPreserveAspectRatio").members(&[
    Const("SVG_PRESERVEASPECTRATIO_UNKNOWN", 0.0),
    Const("SVG_PRESERVEASPECTRATIO_NONE", 1.0),
    Const("SVG_PRESERVEASPECTRATIO_XMINYMIN", 2.0),
    Const("SVG_PRESERVEASPECTRATIO_XMIDYMIN", 3.0),
    Const("SVG_PRESERVEASPECTRATIO_XMAXYMIN", 4.0),
    Const("SVG_PRESERVEASPECTRATIO_XMINYMID", 5.0),
    Const("SVG_PRESERVEASPECTRATIO_XMIDYMID", 6.0),
    Const("SVG_PRESERVEASPECTRATIO_XMAXYMID", 7.0),
    Const("SVG_PRESERVEASPECTRATIO_XMINYMAX", 8.0),
    Const("SVG_PRESERVEASPECTRATIO_XMIDYMAX", 9.0),
    Const("SVG_PRESERVEASPECTRATIO_XMAXYMAX", 10.0),
    Const("SVG_MEETORSLICE_UNKNOWN", 0.0),
    Const("SVG_MEETORSLICE_MEET", 1.0),
    Const("SVG_MEETORSLICE_SLICE", 2.0),
    Attr("align", |cx| Ok(f64::from(this_ratio(cx)?[0]).into()), |cx| set_ratio(cx, 0, 10)),
    Attr("meetOrSlice", |cx| Ok(f64::from(this_ratio(cx)?[1]).into()), |cx| set_ratio(cx, 1, 2)),
]);

// Transforms.

const FUNCTIONS: [&str; 6] = ["matrix", "translate", "scale", "rotate", "skewX", "skewY"];

#[derive(Clone, Debug, PartialEq)]
pub struct Transform {
    /// Which of the functions this is, from 1.
    pub kind: u8,
    pub matrix: [f64; 6],
    /// Of a rotation or skew.
    pub angle: f32,
    /// What a rotation goes around.
    pub center: [f32; 2],
}

impl Transform {
    pub fn from_matrix(matrix: [f64; 6]) -> Self {
        Self { kind: 1, matrix, angle: 0.0, center: [0.0; 2] }
    }

    pub fn new(name: &str, arguments: &[f32]) -> Option<Self> {
        let arguments: Vec<String> = arguments.iter().map(|n| plain(*n)).collect();
        Self::parse(&format!("{name}({})", arguments.join(" "))).pop()
    }

    /// The transforms of an attribute, or none at all if one is wrong.
    pub fn parse(text: &str) -> Vec<Self> {
        let functions = transform_functions(text).unwrap_or_default();
        let transform = |(name, arguments, matrix): (&str, Vec<f32>, [f32; 6])| {
            let kind = FUNCTIONS.iter().position(|known| *known == name).unwrap_or(0) as u8 + 1;
            Self {
                kind,
                matrix: matrix.map(f64::from),
                angle: if kind > 3 { arguments[0] } else { 0.0 },
                center: if let [_, x, y] = arguments[..] { [x, y] } else { [0.0; 2] },
            }
        };
        functions.into_iter().map(transform).collect()
    }

    fn text(&self) -> String {
        let [a, .., d, e, f] = self.matrix.map(|n| n as f32);
        let numbers = match self.kind {
            2 if f == 0.0 => vec![e],
            2 => vec![e, f],
            3 => vec![a, d],
            4 if self.center != [0.0; 2] => vec![self.angle, self.center[0], self.center[1]],
            4..=6 => vec![self.angle],
            _ => self.matrix.map(|n| n as f32).to_vec(),
        };
        let numbers: Vec<String> = numbers.into_iter().map(plain).collect();
        format!("{}({})", FUNCTIONS[usize::from(self.kind) - 1], numbers.join(" "))
    }
}

/// All transforms of a list as one.
pub fn product(transforms: &[Transform]) -> [f64; 6] {
    let all = transforms.iter().map(|transform| transform.matrix.map(|n| n as f32));
    all.fold([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], multiply).map(f64::from)
}

fn this_transform(cx: &mut Cx) -> JsResult<Transform> {
    match read(cx, cx.this)? {
        Data::Transform(transform) => Ok(transform),
        _ => cx.type_error("Illegal invocation"),
    }
}

fn set_function<const N: usize>(cx: &mut Cx, name: &str) -> JsResult {
    let mut arguments = [0.0; N];
    for (index, argument) in arguments.iter_mut().enumerate() {
        *argument = float(cx, index)?;
    }
    check(cx)?;
    this_transform(cx)?;
    match Transform::new(name, &arguments) {
        Some(transform) => change(cx, Data::Transform(transform)),
        None => Ok(Value::Undefined),
    }
}

/// A transform from the matrix that is the first argument.
pub fn from_argument(cx: &mut Cx) -> JsResult<Data> {
    let dict = cx.dict(0)?;
    let matrix = geometry::flat(cx, dict)?;
    if matrix.iter().any(|n| !n.is_finite()) {
        return cx.type_error("The matrix has numbers that are not finite");
    }
    Ok(Data::Transform(Transform::from_matrix(matrix)))
}

pub const TRANSFORM: Interface = interface("SVGTransform").members(&[
    Const("SVG_TRANSFORM_UNKNOWN", 0.0),
    Const("SVG_TRANSFORM_MATRIX", 1.0),
    Const("SVG_TRANSFORM_TRANSLATE", 2.0),
    Const("SVG_TRANSFORM_SCALE", 3.0),
    Const("SVG_TRANSFORM_ROTATE", 4.0),
    Const("SVG_TRANSFORM_SKEWX", 5.0),
    Const("SVG_TRANSFORM_SKEWY", 6.0),
    Get("type", |cx| Ok(f64::from(this_transform(cx)?.kind).into())),
    Get("matrix", |cx| {
        cx.cached("matrix", |cx| {
            let fixed = super::home(cx, cx.this).unwrap_or_default().fixed;
            let transform = this_transform(cx)?;
            make(cx, Data::Matrix(transform.matrix), Home { owner: cx.this, fixed })
        })
    }),
    Get("angle", |cx| Ok(f64::from(this_transform(cx)?.angle).into())),
    Method("setMatrix", 0, |cx| {
        let data = from_argument(cx)?;
        check(cx)?;
        this_transform(cx)?;
        change(cx, data)
    }),
    Method("setTranslate", 2, |cx| set_function::<2>(cx, "translate")),
    Method("setScale", 2, |cx| set_function::<2>(cx, "scale")),
    Method("setRotate", 3, |cx| set_function::<3>(cx, "rotate")),
    Method("setSkewX", 1, |cx| set_function::<1>(cx, "skewX")),
    Method("setSkewY", 1, |cx| set_function::<1>(cx, "skewY")),
]);

/// One or two numbers.
pub fn pair(text: &str) -> Option<[f32; 2]> {
    match numbers(text)?[..] {
        [both] => Some([both; 2]),
        [x, y] => Some([x, y]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_as_they_are_read() {
        for text in ["2px", "0", "-1.5em", "50%", "3vw"] {
            assert_eq!(length(text).unwrap().text(), text);
        }
        assert_eq!(length("1pX").unwrap().text(), "1px");
        assert!(length("10deg").is_none() && length("").is_none() && length("1 px").is_none());
        assert_eq!(angle("400grad"), Some(Data::Angle(400.0, 3)));
        assert_eq!(ratio(Some("xMaxYMin slice")).text(), "xMaxYMin slice");
        assert_eq!(ratio(Some("xMaxYMin sliced")), Data::Ratio(6, 1));
    }

    #[test]
    fn transforms_keep_their_function() {
        let text = "translate(1 2) rotate(90 5 6) scale(2 2) matrix(1 0 0 1 7 8)";
        let transforms = Transform::parse(text);
        let texts: Vec<String> = transforms.iter().map(Transform::text).collect();
        assert_eq!(texts.join(" "), text);
        assert!(Transform::parse("translate(1) wrong").is_empty());
    }
}
