//! Color spaces and mixing:
//! <https://drafts.csswg.org/css-color/#color-conversion>
//!
//! Colors outside of sRGB are clipped to it in the end.

use super::Color;
use crate::cssom::number;
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98,
    ProPhoto,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Oklab,
    /// Lightness, chroma and hue. All hues are in degrees.
    Lch,
    Oklch,
    /// Hue, then two values from 0 to 1.
    Hsl,
    Hwb,
}

/// Which way around the hues are mixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HueMethod {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// A color in any space, without alpha multiplied in.
#[derive(Clone, Copy, Debug)]
pub struct AnyColor {
    pub space: Space,
    /// Missing values, written as `none`, are NaN.
    pub values: [f64; 3],
    pub alpha: f64,
    /// Whether this was written in a way that mixes in sRGB by default.
    pub legacy: bool,
}

/// Values that are missing on both sides are the same.
impl PartialEq for AnyColor {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: f64, b: f64| a == b || a.is_nan() && b.is_nan();
        (self.space, self.legacy) == (other.space, other.legacy)
            && same(self.alpha, other.alpha)
            && self.values.iter().zip(other.values).all(|(a, b)| same(*a, b))
    }
}

type Vector = [f64; 3];
type Matrix = [Vector; 3];

/// From linear light to XYZ with a white of D65.
const SRGB: Matrix = [
    [0.412_390_799_265_959_5, 0.357_584_339_383_878, 0.180_480_788_401_834_3],
    [0.212_639_005_871_510_36, 0.715_168_678_767_756, 0.072_192_315_360_733_71],
    [0.019_330_818_715_591_85, 0.119_194_779_794_625_99, 0.950_532_152_249_660_7],
];
const DISPLAY_P3: Matrix = [
    [0.486_570_948_648_216_2, 0.265_667_693_169_093_1, 0.198_217_285_234_362_5],
    [0.228_974_564_069_748_8, 0.691_738_521_836_506_4, 0.079_286_914_093_745],
    [0.0, 0.045_113_381_858_902_64, 1.043_944_368_900_976],
];
const A98: Matrix = [
    [0.576_669_042_910_131_3, 0.185_558_237_906_546_3, 0.188_228_646_234_995],
    [0.297_344_975_250_535_9, 0.627_363_566_255_465_9, 0.075_291_458_493_998_1],
    [0.027_031_361_386_412_3, 0.070_688_852_535_822_7, 0.991_337_536_837_639_9],
];
const REC2020: Matrix = [
    [0.636_958_048_301_291, 0.144_616_903_586_208_38, 0.168_880_975_164_172_05],
    [0.262_700_212_011_267, 0.677_998_071_518_871, 0.059_301_716_469_861_94],
    [0.0, 0.028_072_693_049_087_5, 1.060_985_057_710_791],
];
/// To XYZ with a white of D50.
const PROPHOTO: Matrix = [
    [0.797_766_644_906_423, 0.135_181_292_655_761_3, 0.031_347_734_126_922_5],
    [0.288_071_128_229_293_5, 0.711_843_217_810_101_6, 0.000_085_653_960_605_2],
    [0.0, 0.0, 0.825_104_602_510_460_1],
];
const D50_TO_D65: Matrix = [
    [0.955_473_452_704_218_2, -0.023_098_536_874_261_423, 0.063_259_308_661_021_7],
    [-0.028_369_706_963_208_136, 1.009_995_458_005_822_6, 0.021_041_398_966_943_008],
    [0.012_314_001_688_319_899, -0.020_507_696_433_477_912, 1.330_365_936_608_075_3],
];
const XYZ_TO_LMS: Matrix = [
    [0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
    [0.032_983_653_932_388_5, 0.929_286_861_586_343_4, 0.036_144_666_350_642_4],
    [0.048_177_189_359_624_2, 0.264_239_531_752_730_8, 0.633_547_828_469_430_9],
];
const LMS_TO_OKLAB: Matrix = [
    [0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
    [1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
    [0.025_904_042_465_547_8, 0.782_771_712_457_529_6, -0.808_675_754_923_077_4],
];
const WHITE_D50: Vector = [0.964_295_676_429_568, 1.0, 0.825_104_602_510_460_1];

fn apply(matrix: &Matrix, v: Vector) -> Vector {
    matrix.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn inverse(m: &Matrix) -> Matrix {
    let minor = |a: usize, b: usize, c: usize, d: usize| m[a][b] * m[c][d] - m[a][d] * m[c][b];
    let determinant = m[0][0] * minor(1, 1, 2, 2) - m[0][1] * minor(1, 0, 2, 2) + m[0][2] * minor(1, 0, 2, 1);
    [
        [minor(1, 1, 2, 2), -minor(0, 1, 2, 2), minor(0, 1, 1, 2)],
        [-minor(1, 0, 2, 2), minor(0, 0, 2, 2), -minor(0, 0, 1, 2)],
        [minor(1, 0, 2, 1), -minor(0, 0, 2, 1), minor(0, 0, 1, 1)],
    ]
    .map(|row| row.map(|n| n / determinant))
}

/// Applies a curve to the size of a number and keeps its sign.
fn curve(v: Vector, f: impl Fn(f64) -> f64) -> Vector {
    v.map(|n| f(n.abs()).copysign(n))
}

fn srgb_to_linear(n: f64) -> f64 {
    if n <= 0.040_45 { n / 12.92 } else { ((n + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(n: f64) -> f64 {
    if n <= 0.003_130_8 { n * 12.92 } else { 1.055 * n.powf(1.0 / 2.4) - 0.055 }
}

fn hsl_to_srgb([hue, s, l]: Vector) -> Vector {
    [0.0, 8.0, 4.0].map(|offset| {
        let k = (offset + hue / 30.0).rem_euclid(12.0);
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

/// The hue, and the largest and smallest channel.
fn hue([r, g, b]: Vector) -> (f64, f64, f64) {
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let range = most - least;
    let sixth = if range <= 0.0 {
        0.0
    } else if most == r {
        (g - b) / range
    } else if most == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    ((sixth * 60.0).rem_euclid(360.0), most, least)
}

fn polar([l, a, b]: Vector) -> Vector {
    [l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0)]
}

fn rectangular([l, chroma, hue]: Vector) -> Vector {
    let (sin, cos) = (hue / 360.0 * TAU).sin_cos();
    [l, chroma * cos, chroma * sin]
}

/// To XYZ with a white of D65.
fn to_xyz(space: Space, v: Vector) -> Vector {
    const EPSILON: f64 = 216.0 / 24389.0;
    const KAPPA: f64 = 24389.0 / 27.0;
    match space {
        Space::Srgb => apply(&SRGB, curve(v, srgb_to_linear)),
        Space::SrgbLinear => apply(&SRGB, v),
        Space::DisplayP3 => apply(&DISPLAY_P3, curve(v, srgb_to_linear)),
        Space::DisplayP3Linear => apply(&DISPLAY_P3, v),
        Space::A98 => apply(&A98, curve(v, |n| n.powf(563.0 / 256.0))),
        Space::Rec2020 => apply(&REC2020, curve(v, |n| n.powf(2.4))),
        Space::ProPhoto => {
            let linear = curve(v, |n| if n <= 16.0 / 512.0 { n / 16.0 } else { n.powf(1.8) });
            to_xyz(Space::XyzD50, apply(&PROPHOTO, linear))
        }
        Space::XyzD65 => v,
        Space::XyzD50 => apply(&D50_TO_D65, v),
        Space::Lab => {
            let y = (v[0] + 16.0) / 116.0;
            let (x, z) = (v[1] / 500.0 + y, y - v[2] / 200.0);
            let part = |n: f64| if n.powi(3) > EPSILON { n.powi(3) } else { (116.0 * n - 16.0) / KAPPA };
            let y = if v[0] > KAPPA * EPSILON { y.powi(3) } else { v[0] / KAPPA };
            to_xyz(Space::XyzD50, [part(x) * WHITE_D50[0], y, part(z) * WHITE_D50[2]])
        }
        Space::Oklab => {
            let lms = apply(&inverse(&LMS_TO_OKLAB), v).map(|n| n.powi(3));
            apply(&inverse(&XYZ_TO_LMS), lms)
        }
        Space::Lch => to_xyz(Space::Lab, rectangular(v)),
        Space::Oklch => to_xyz(Space::Oklab, rectangular(v)),
        Space::Hsl => to_xyz(Space::Srgb, hsl_to_srgb(v)),
        Space::Hwb => {
            let [hue, white, black] = v;
            if white + black >= 1.0 {
                return to_xyz(Space::Srgb, [white / (white + black); 3]);
            }
            let rgb = hsl_to_srgb([hue, 1.0, 0.5]).map(|n| n * (1.0 - white - black) + white);
            to_xyz(Space::Srgb, rgb)
        }
    }
}

fn from_xyz(space: Space, xyz: Vector) -> Vector {
    match space {
        Space::Srgb => curve(apply(&inverse(&SRGB), xyz), linear_to_srgb),
        Space::SrgbLinear => apply(&inverse(&SRGB), xyz),
        Space::DisplayP3 => curve(apply(&inverse(&DISPLAY_P3), xyz), linear_to_srgb),
        Space::DisplayP3Linear => apply(&inverse(&DISPLAY_P3), xyz),
        Space::A98 => curve(apply(&inverse(&A98), xyz), |n| n.powf(256.0 / 563.0)),
        Space::Rec2020 => curve(apply(&inverse(&REC2020), xyz), |n| n.powf(1.0 / 2.4)),
        Space::ProPhoto => {
            let linear = apply(&inverse(&PROPHOTO), from_xyz(Space::XyzD50, xyz));
            curve(linear, |n| if n < 1.0 / 512.0 { n * 16.0 } else { n.powf(1.0 / 1.8) })
        }
        Space::XyzD65 => xyz,
        Space::XyzD50 => apply(&inverse(&D50_TO_D65), xyz),
        Space::Lab => {
            let xyz = from_xyz(Space::XyzD50, xyz);
            let [x, y, z] = [0, 1, 2].map(|index| {
                let n: f64 = xyz[index] / WHITE_D50[index];
                if n > 216.0 / 24389.0 { n.cbrt() } else { (24389.0 / 27.0 * n + 16.0) / 116.0 }
            });
            [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
        }
        Space::Oklab => apply(&LMS_TO_OKLAB, apply(&XYZ_TO_LMS, xyz).map(f64::cbrt)),
        Space::Lch => polar(from_xyz(Space::Lab, xyz)),
        Space::Oklch => polar(from_xyz(Space::Oklab, xyz)),
        Space::Hsl => {
            let (hue, most, least) = hue(from_xyz(Space::Srgb, xyz));
            let light = f64::midpoint(most, least);
            let room = light.min(1.0 - light);
            let saturation = if room == 0.0 { 0.0 } else { (most - light) / room };
            // Too bright for sRGB: the same color from the other side.
            if saturation < 0.0 {
                [(hue + 180.0) % 360.0, -saturation, light]
            } else {
                [hue, saturation, light]
            }
        }
        Space::Hwb => {
            let (hue, most, least) = hue(from_xyz(Space::Srgb, xyz));
            [hue, least, 1.0 - most]
        }
    }
}

impl From<Color> for AnyColor {
    fn from(color: Color) -> Self {
        let values = [color.r, color.g, color.b].map(|n| f64::from(n) / 255.0);
        Self { space: Space::Srgb, values, alpha: f64::from(color.a) / 255.0, legacy: true }
    }
}

impl Space {
    pub fn name(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::SrgbLinear => "srgb-linear",
            Self::DisplayP3 => "display-p3",
            Self::DisplayP3Linear => "display-p3-linear",
            Self::A98 => "a98-rgb",
            Self::ProPhoto => "prophoto-rgb",
            Self::Rec2020 => "rec2020",
            Self::XyzD50 => "xyz-d50",
            Self::XyzD65 => "xyz-d65",
            Self::Lab => "lab",
            Self::Oklab => "oklab",
            Self::Lch => "lch",
            Self::Oklch => "oklch",
            Self::Hsl => "hsl",
            Self::Hwb => "hwb",
        }
    }

    fn hue_index(self) -> Option<usize> {
        match self {
            Self::Lch | Self::Oklch => Some(2),
            Self::Hsl | Self::Hwb => Some(0),
            _ => None,
        }
    }

    /// What each value stands for. Missing ones stay missing in a space that
    /// has the same thing.
    fn kinds(self) -> [&'static str; 3] {
        match self {
            Self::XyzD50 | Self::XyzD65 => ["x", "y", "z"],
            Self::Lab | Self::Oklab => ["light", "a", "b"],
            Self::Lch | Self::Oklch => ["light", "colorful", "hue"],
            Self::Hsl => ["hue", "colorful", "light"],
            Self::Hwb => ["hue", "white", "black"],
            _ => ["red", "green", "blue"],
        }
    }
}

impl AnyColor {
    /// The nearest color that can be shown.
    pub fn to_srgb(self) -> Color {
        self.shown_in(Space::Srgb)
    }

    /// The nearest color of a space that has red, green and blue, which are those of the result.
    pub fn shown_in(self, space: Space) -> Color {
        // Halves are rounded up in spite of small errors.
        let byte = |n: f64| (n * 255.0 + 1e-6).round().clamp(0.0, 255.0) as u8;
        // The lightest and darkest colors are white and black, whatever else
        // they claim to be.
        let light = match self.space {
            Space::Lab | Space::Lch => self.values[0] / 100.0,
            Space::Oklab | Space::Oklch => self.values[0],
            _ => 0.5,
        };
        // Missing values are shown as nothing.
        let light = if light.is_nan() { 0.0 } else { light };
        if !(1e-5..1.0 - 1e-5).contains(&light) {
            let n = if light < 0.5 { 0 } else { 255 };
            return Color { r: n, g: n, b: n, a: byte(if self.alpha.is_nan() { 0.0 } else { self.alpha }) };
        }
        let [r, g, b] = self.convert(space).values.map(byte);
        Color { r, g, b, a: byte(if self.alpha.is_nan() { 0.0 } else { self.alpha }) }
    }

    /// How this is written, unless it is one of the old ways to write a color
    /// of sRGB: <https://drafts.csswg.org/css-color-4/#serializing-color-values>
    pub(crate) fn text(self) -> Option<String> {
        if !self.is_modern() {
            return None;
        }
        let write = |n: f64| if n.is_nan() { "none".to_owned() } else { number(n as f32) };
        let color = match self.space {
            Space::Hsl | Space::Hwb if !self.legacy => self.convert(Space::Srgb),
            _ => self,
        };
        let name = color.space.name();
        let [a, b, c] = color.values;
        let percent = |n: f64| if n.is_nan() { write(n) } else { write(n * 100.0) + "%" };
        let mut text = match color.space {
            Space::Hsl | Space::Hwb => format!("{name}({} {} {}", write(a), percent(b), percent(c)),
            Space::Lab | Space::Oklab | Space::Lch | Space::Oklch => {
                format!("{name}({} {} {}", write(a), write(b), write(c))
            }
            _ => format!("color({name} {} {} {}", write(a), write(b), write(c)),
        };
        if color.alpha.is_nan() || color.alpha < 1.0 {
            text += " / ";
            text += &write(color.alpha);
        }
        Some(text + ")")
    }

    /// Whether this mixes in Oklab, and scripts see the space that it is in.
    pub(crate) fn is_modern(self) -> bool {
        !self.legacy || self.alpha.is_nan() || self.values.iter().any(|n| n.is_nan())
    }

    /// The same color in another space. Nothing is missing afterwards.
    pub fn convert(self, space: Space) -> Self {
        let values = self.values.map(|n| if n.is_nan() { 0.0 } else { n });
        let values = if space == self.space {
            values
        } else {
            from_xyz(space, to_xyz(self.space, values)).map(|n| if n.is_finite() { n } else { 0.0 })
        };
        Self { space, values, ..self }
    }

    /// Converts for mixing: values that are missing or mean nothing stay so.
    fn prepare(self, space: Space) -> Self {
        let mut color = self.convert(space);
        for (from, value) in self.space.kinds().into_iter().zip(self.values) {
            let same = space.kinds().into_iter().position(|kind| kind == from);
            if let Some(index) = same.filter(|_| value.is_nan()) {
                color.values[index] = f64::NAN;
            }
        }
        // Without any chroma, the hue is only noise.
        let gray = match space {
            Space::Lch => color.values[1] <= 0.0015,
            Space::Oklch => color.values[1] <= 0.000_004,
            Space::Hsl => color.values[1] <= 0.000_01,
            Space::Hwb => color.values[1] + color.values[2] >= 0.999_99,
            _ => false,
        };
        if let Some(index) = space.hue_index().filter(|_| gray && self.space != space) {
            color.values[index] = f64::NAN;
        }
        color
    }

    /// Mixes two colors: <https://drafts.csswg.org/css-color/#interpolation>
    pub fn mix(self, other: Self, part: f64, space: Space, method: HueMethod) -> Self {
        let (mut a, mut b) = (self.prepare(space), other.prepare(space));
        let fill = |x: &mut f64, y: &mut f64| {
            if x.is_nan() {
                *x = *y;
            } else if y.is_nan() {
                *y = *x;
            }
        };
        fill(&mut a.alpha, &mut b.alpha);
        a.values.iter_mut().zip(&mut b.values).for_each(|(x, y)| fill(x, y));
        let blend = |x: f64, y: f64| x + (y - x) * part;
        let alpha = blend(a.alpha, b.alpha);
        let mut values = [0.0; 3];
        for (index, value) in values.iter_mut().enumerate() {
            let (x, y) = (a.values[index], b.values[index]);
            *value = if space.hue_index() == Some(index) {
                let (x, y) = turn(x, y, method);
                blend(x, y).rem_euclid(360.0)
            } else if alpha > 0.0 {
                blend(x * a.alpha, y * b.alpha) / alpha
            } else if alpha.is_nan() {
                blend(x, y)
            } else {
                0.0
            };
        }
        Self { space, values, alpha, legacy: false }
    }
}

/// Adds a full turn to one of two hues, so that they mix the right way around.
fn turn(from: f64, to: f64, method: HueMethod) -> (f64, f64) {
    let (from, to) = (from.rem_euclid(360.0), to.rem_euclid(360.0));
    let distance = to - from;
    match method {
        HueMethod::Shorter if distance > 180.0 => (from + 360.0, to),
        HueMethod::Shorter if distance < -180.0 => (from, to + 360.0),
        HueMethod::Longer if 0.0 < distance && distance < 180.0 => (from + 360.0, to),
        HueMethod::Longer if -180.0 < distance && distance <= 0.0 => (from, to + 360.0),
        HueMethod::Increasing if distance < 0.0 => (from, to + 360.0),
        HueMethod::Decreasing if distance > 0.0 => (from + 360.0, to),
        _ => (from, to),
    }
}
