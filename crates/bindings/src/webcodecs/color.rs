//! <https://w3c.github.io/webcodecs/#videocolorspace>

use super::word;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::color_space::Space;
use spook_js::{JsResult, ObjectId, Value};
use spook_media::{Colors, Picture};

/// What the numbers of a picture mean. Nothing for what is not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tint {
    pub primaries: Option<&'static str>,
    pub transfer: Option<&'static str>,
    pub matrix: Option<&'static str>,
    pub is_full: Option<bool>,
}

impl State for Tint {
    fn is_fixed(&self) -> bool {
        true
    }
}

const PRIMARIES: &[&str] = &["bt709", "bt470bg", "smpte170m", "bt2020", "smpte432"];
const TRANSFERS: &[&str] = &["bt709", "smpte170m", "iec61966-2-1", "linear", "pq", "hlg"];
const MATRICES: &[&str] = &["rgb", "bt709", "bt470bg", "smpte170m", "bt2020-ncl"];

impl Tint {
    const fn new(primaries: &'static str, transfer: &'static str, matrix: &'static str, full: bool) -> Self {
        let (primaries, transfer) = (Some(primaries), Some(transfer));
        Self { primaries, transfer, matrix: Some(matrix), is_full: Some(full) }
    }

    /// What pictures of brightness and color have if nobody says.
    pub const VIDEO: Self = Self::new("bt709", "bt709", "bt709", false);
    pub const SRGB: Self = Self::new("bt709", "iec61966-2-1", "rgb", true);

    /// That of red, green and blue in the space of a canvas.
    pub fn of_space(space: Space) -> Self {
        match space {
            Space::DisplayP3 => Self { primaries: Some("smpte432"), ..Self::SRGB },
            _ => Self::SRGB,
        }
    }

    /// What a decoder says.
    pub fn of_picture(picture: &Picture) -> Self {
        let mut tint = match picture.colors {
            Colors::Bt601 => Self::new("smpte170m", "smpte170m", "smpte170m", false),
            Colors::Bt709 => Self::VIDEO,
            Colors::Bt2020 => Self::new("bt2020", "bt709", "bt2020-ncl", false),
            Colors::Rgb => Self::SRGB,
        };
        tint.is_full = Some(picture.is_full);
        tint
    }

    pub fn colors(self) -> Colors {
        match self.matrix {
            Some("rgb") => Colors::Rgb,
            Some("bt470bg" | "smpte170m") => Colors::Bt601,
            Some("bt2020-ncl") => Colors::Bt2020,
            _ => Colors::Bt709,
        }
    }

    /// What its red, green and blue mean for a canvas. Others than these two are
    /// taken for the first.
    pub fn space(self) -> Space {
        if self.primaries == Some("smpte432") { Space::DisplayP3 } else { Space::Srgb }
    }

    /// From a `VideoColorSpaceInit`.
    pub fn read(cx: &mut Cx, init: Option<ObjectId>) -> JsResult<Self> {
        let full = cx.member(init, "fullRange")?.filter(|value| *value != Value::Null);
        let is_full = full.map(|value| cx.vm.to_boolean(value));
        let mut part = |name, known| match cx.member(init, name)? {
            None | Some(Value::Null) => Ok(None),
            Some(value) => word(cx, value, name, known).map(Some),
        };
        let matrix = part("matrix", MATRICES)?;
        let primaries = part("primaries", PRIMARIES)?;
        let transfer = part("transfer", TRANSFERS)?;
        Ok(Self { primaries, transfer, matrix, is_full })
    }

    /// The same as a dictionary.
    pub fn write(self, cx: &mut Cx) -> Value {
        let object = cx.vm.new_object();
        for (name, value) in
            [("primaries", self.primaries), ("transfer", self.transfer), ("matrix", self.matrix)]
        {
            let value = value.map_or(Value::Null, |value| cx.vm.new_string(value));
            cx.put(object, name, value);
        }
        cx.put(object, "fullRange", self.is_full.map_or(Value::Null, Value::from));
        object.into()
    }
}

fn part(cx: &mut Cx, part: fn(&Tint) -> Option<&'static str>) -> JsResult {
    let part = part(&*cx.state::<Tint>()?);
    cx.nullable(part)
}

pub const COLOR_SPACE: Interface = interface("VideoColorSpace")
    .with_dedicated_workers()
    .constructor(0, |cx| {
        let init = cx.dict(0)?;
        let tint = Tint::read(cx, init)?;
        cx.construct(tint)
    })
    .members(&[
        Get("primaries", |cx| part(cx, |tint| tint.primaries)),
        Get("transfer", |cx| part(cx, |tint| tint.transfer)),
        Get("matrix", |cx| part(cx, |tint| tint.matrix)),
        Get("fullRange", |cx| Ok(cx.state::<Tint>()?.is_full.map_or(Value::Null, Value::from))),
        Method("toJSON", 0, |cx| {
            let tint = *cx.state::<Tint>()?;
            Ok(tint.write(cx))
        }),
    ]);
