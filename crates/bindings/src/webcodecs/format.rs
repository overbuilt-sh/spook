//! How pictures are in memory: <https://w3c.github.io/webcodecs/#pixel-format>

use super::{required, ulong};
use crate::webidl::Cx;
use spook_js::{JsResult, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parts {
    /// Brightness and two colors, of which those can have half the size, across and
    /// down.
    Three([bool; 2]),
    /// Brightness, and both colors together.
    Two,
    /// Red, green and blue, or the other way around.
    One { is_reversed: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Format {
    pub name: &'static str,
    pub parts: Parts,
    pub has_alpha: bool,
    /// How many bits a number has.
    pub depth: u32,
}

const fn three(name: &'static str, halved: [bool; 2], has_alpha: bool, depth: u32) -> Format {
    Format { name, parts: Parts::Three(halved), has_alpha, depth }
}

const fn one(name: &'static str, is_reversed: bool, has_alpha: bool) -> Format {
    Format { name, parts: Parts::One { is_reversed }, has_alpha, depth: 8 }
}

const QUARTER: [bool; 2] = [true, true];
const HALF: [bool; 2] = [true, false];
const WHOLE: [bool; 2] = [false, false];

pub static RGBA: Format = one("RGBA", false, true);
pub static RGBX: Format = one("RGBX", false, false);
pub static I420: Format = three("I420", QUARTER, false, 8);

static OTHERS: [Format; 20] = [
    three("I420P10", QUARTER, false, 10),
    three("I420P12", QUARTER, false, 12),
    three("I420A", QUARTER, true, 8),
    three("I420AP10", QUARTER, true, 10),
    three("I420AP12", QUARTER, true, 12),
    three("I422", HALF, false, 8),
    three("I422P10", HALF, false, 10),
    three("I422P12", HALF, false, 12),
    three("I422A", HALF, true, 8),
    three("I422AP10", HALF, true, 10),
    three("I422AP12", HALF, true, 12),
    three("I444", WHOLE, false, 8),
    three("I444P10", WHOLE, false, 10),
    three("I444P12", WHOLE, false, 12),
    three("I444A", WHOLE, true, 8),
    three("I444AP10", WHOLE, true, 10),
    three("I444AP12", WHOLE, true, 12),
    Format { name: "NV12", parts: Parts::Two, has_alpha: false, depth: 8 },
    one("BGRA", true, true),
    one("BGRX", true, false),
];

/// One of the planes of a format.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    halved: [bool; 2],
    /// How many bytes belong together.
    size: usize,
}

/// A part of a picture, from a corner on, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub at: [usize; 2],
    pub size: [usize; 2],
}

impl Area {
    pub fn whole(size: [usize; 2]) -> Self {
        Self { at: [0, 0], size }
    }
}

impl Plane {
    /// The bytes across and the rows that belong to a part.
    pub fn area(self, area: Area) -> Area {
        let (mut at, mut size) = (area.at, area.size);
        for axis in 0..2 {
            if self.halved[axis] {
                (at[axis], size[axis]) = (at[axis] / 2, size[axis].div_ceil(2));
            }
        }
        Area {
            at: [at[0].saturating_mul(self.size), at[1]],
            size: [size[0].saturating_mul(self.size), size[1]],
        }
    }
}

/// Where a plane starts, and how far it is from one row to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub offset: usize,
    pub stride: usize,
}

impl Format {
    pub fn named(name: &str) -> Option<&'static Self> {
        [&RGBA, &RGBX, &I420].into_iter().chain(&OTHERS).find(|format| format.name == name)
    }

    /// The one for what a decoder gives.
    pub fn of_halved(halved: [bool; 2]) -> &'static Self {
        Self::named(match halved {
            [true, true] => "I420",
            [true, false] => "I422",
            _ => "I444",
        })
        .unwrap_or(&I420)
    }

    pub fn is_rgb(&self) -> bool {
        matches!(self.parts, Parts::One { .. })
    }

    pub fn planes(&self) -> Vec<Plane> {
        let size = if self.depth > 8 { 2 } else { 1 };
        let first = Plane { halved: WHOLE, size };
        let mut planes = match self.parts {
            Parts::One { .. } => return vec![Plane { halved: WHOLE, size: 4 }],
            Parts::Two => return vec![first, Plane { halved: QUARTER, size: 2 }],
            Parts::Three(halved) => vec![first, Plane { halved, size }, Plane { halved, size }],
        };
        planes.extend(self.has_alpha.then_some(first));
        planes
    }

    /// Whether a part starts where a color does.
    pub fn can_start(&self, at: [usize; 2]) -> bool {
        let halved = match self.parts {
            Parts::One { .. } => WHOLE,
            Parts::Two => QUARTER,
            Parts::Three(halved) => halved,
        };
        (0..2).all(|axis| !halved[axis] || at[axis].is_multiple_of(2))
    }

    /// Where everything goes, and how many bytes that takes. Without `given`, there is
    /// nothing between rows and planes.
    /// <https://w3c.github.io/webcodecs/#videoframe-compute-layout-and-allocation-size>
    pub fn layout(
        &self,
        size: [usize; 2],
        given: Option<&[Place]>,
    ) -> Result<(Vec<Place>, usize), &'static str> {
        const TOO_MUCH: &str = "The picture is too large";
        let planes = self.planes();
        if given.is_some_and(|given| given.len() != planes.len()) {
            return Err("The layout has another number of planes");
        }
        let (mut places, mut ends, mut total) = (Vec::new(), Vec::new(), 0);
        for (index, plane) in planes.iter().enumerate() {
            let [width, height] = plane.area(Area::whole(size)).size;
            let place = match given {
                Some(given) => given[index],
                None => Place { offset: total, stride: width },
            };
            if place.stride < width {
                return Err("The rows of the layout are too short");
            }
            let fits = |bytes: &usize| u32::try_from(*bytes).is_ok();
            let length = place.stride.checked_mul(height).filter(fits).ok_or(TOO_MUCH)?;
            let end = place.offset.checked_add(length).filter(fits).ok_or(TOO_MUCH)?;
            let overlaps =
                |(other, other_end): (&Place, &usize)| end > other.offset && *other_end > place.offset;
            if places.iter().zip(&ends).any(overlaps) {
                return Err("The planes of the layout are on top of each other");
            }
            places.push(place);
            ends.push(end);
            total = total.max(end);
        }
        Ok((places, total))
    }
}

/// A `sequence<PlaneLayout>`.
pub fn places(cx: &mut Cx, value: Value) -> JsResult<Vec<Place>> {
    if !value.is_object() {
        return cx.type_error("The layout is not a list");
    }
    let list = cx.vm.values_of(value)?;
    cx.hold(&list);
    let mut places = Vec::with_capacity(list.len().min(4));
    for place in list {
        let place = cx.to_dict(place)?;
        let offset = required(cx, place, "offset")?;
        let offset = ulong(cx, offset)? as usize;
        let stride = required(cx, place, "stride")?;
        places.push(Place { offset, stride: ulong(cx, stride)? as usize });
    }
    Ok(places)
}

/// The same the other way around.
pub fn write_places(cx: &mut Cx, places: &[Place]) -> Value {
    let list = cx.vm.new_array(Vec::new());
    for (index, place) in places.iter().enumerate() {
        let object = cx.vm.new_object();
        cx.put(object, "offset", place.offset.into());
        cx.put(object, "stride", place.stride.into());
        let key = spook_js::PropertyKey::Index(index as u32);
        cx.vm.define_value(list, key, object.into(), spook_js::Flags::ALL);
    }
    list.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planes_have_their_places() {
        let place = |offset, stride| Place { offset, stride };
        let (places, size) = I420.layout([3, 3], None).unwrap();
        assert_eq!((places, size), (vec![place(0, 3), place(9, 2), place(13, 2)], 17));
        let named = |name| Format::named(name).unwrap();
        assert_eq!(named("NV12").layout([4, 2], None).unwrap().1, 12);
        assert_eq!(named("I422AP10").layout([4, 2], None).unwrap().1, 48);
        assert_eq!(RGBA.layout([2, 2], Some(&[place(4, 12)])).unwrap().1, 28);
        assert!(RGBA.layout([2, 2], Some(&[place(0, 7)])).is_err());
        assert!(RGBA.layout([2, 2], Some(&[])).is_err());
        assert!(RGBA.layout([usize::from(u16::MAX), 1 << 20], None).is_err());
        assert!(named("NV12").layout([2, 2], Some(&[place(0, 2), place(3, 2)])).is_err());
        assert!(I420.can_start([2, 2]) && !I420.can_start([2, 1]));
        assert!(named("I422").can_start([2, 1]) && RGBA.can_start([1, 1]));
    }
}
