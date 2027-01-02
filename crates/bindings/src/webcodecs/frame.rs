//! <https://w3c.github.io/webcodecs/#videoframe-interface>

use super::color::Tint;
use super::format::{self, Area, Format, Parts, Place, places, write_places};
use super::{Given, choice, duration, out, required, signed, ulong, word};
use crate::embedder::Rect;
use crate::html::canvas::{self, Source};
use crate::webidl::Member::{Async, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_graphics::Surface;
use spook_graphics::gamut::recolor;
use spook_graphics::surface::Picture;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_media::Plane;
use std::cell::RefCell;
use std::sync::Arc;

/// What a `VideoFrame` has.
#[derive(Clone, Debug)]
pub struct Frame {
    pub format: &'static Format,
    /// How many pixels there are in memory.
    pub coded: [usize; 2],
    /// Those that are to be seen.
    pub visible: Area,
    /// How often it is turned by 90 degrees, clockwise, and whether left and right are
    /// swapped after that.
    pub turns: u8,
    pub is_flipped: bool,
    /// How large it is shown, turned.
    pub display: [u32; 2],
    pub timestamp: i64,
    pub duration: Option<u64>,
    pub tint: Tint,
    places: Arc<[Place]>,
    bytes: Arc<[u8]>,
}

/// Two sides, the other way around if something is turned that often.
pub fn turned<T: Copy>([width, height]: [T; 2], turns: u8) -> [T; 2] {
    if turns % 2 == 1 { [height, width] } else { [width, height] }
}

/// How often something is turned by an angle that may be between:
/// <https://w3c.github.io/webcodecs/#videoframe-parse-rotation>
pub fn turns_of(angle: f64) -> u8 {
    ((angle % 360.0) / 90.0 + 0.5).floor().rem_euclid(4.0) as u8
}

/// Turns pixels of four bytes, and then swaps left and right.
fn orient(bytes: Vec<u8>, size: [usize; 2], turns: u8, is_flipped: bool) -> Vec<u8> {
    if turns == 0 && !is_flipped {
        return bytes;
    }
    let [width, height] = turned(size, turns);
    let mut out = Vec::with_capacity(bytes.len());
    for y in 0..height {
        for x in 0..width {
            let x = if is_flipped { width - 1 - x } else { x };
            let [x, y] = match turns {
                0 => [x, y],
                1 => [y, size[1] - 1 - x],
                2 => [size[0] - 1 - x, size[1] - 1 - y],
                _ => [size[0] - 1 - y, x],
            };
            let at = (y * size[0] + x) * 4;
            out.extend_from_slice(bytes.get(at..at + 4).unwrap_or(&[0; 4]));
        }
    }
    out
}

/// Half as many rows or columns of a color, of which each is the middle of two.
fn halve(plane: &Plane, [width, height]: [usize; 2], axis: usize) -> Plane {
    let get = |x: usize, y: usize| {
        let at = y.min(height.saturating_sub(1)) * plane.stride + x.min(width.saturating_sub(1));
        u16::from(plane.data.get(at).copied().unwrap_or(128))
    };
    let (columns, rows) = if axis == 0 { (width.div_ceil(2), height) } else { (width, height.div_ceil(2)) };
    let mut data = Vec::with_capacity(columns * rows);
    for y in 0..rows {
        data.extend((0..columns).map(|x| {
            let sum =
                if axis == 0 { get(2 * x, y) + get(2 * x + 1, y) } else { get(x, 2 * y) + get(x, 2 * y + 1) };
            sum.div_ceil(2) as u8
        }));
    }
    Plane { data, stride: columns }
}

impl Frame {
    /// What a decoder gives.
    pub fn of_picture(picture: &spook_media::Picture, timestamp: i64, duration: Option<u64>) -> Self {
        let size = [picture.width, picture.height];
        let (mut bytes, mut places) = (Vec::with_capacity(picture.bytes()), Vec::new());
        for plane in &picture.planes {
            places.push(Place { offset: bytes.len(), stride: plane.stride });
            bytes.extend_from_slice(&plane.data);
        }
        Self {
            format: Format::of_halved(picture.halved),
            coded: size,
            visible: Area::whole(size),
            turns: 0,
            is_flipped: false,
            display: size.map(|side| side as u32),
            timestamp,
            duration,
            tint: Tint::of_picture(picture),
            places: places.into(),
            bytes: bytes.into(),
        }
    }

    /// Something that canvases can draw.
    pub fn of_drawn(picture: Picture, timestamp: i64, duration: Option<u64>) -> Self {
        let space = Tint::of_space(picture.space()).space();
        let picture = picture.in_space(space);
        let [width, height] = picture.size();
        let bytes = Surface::showing(picture).read(0, 0, width, height);
        let size = [width as usize, height as usize];
        Self {
            format: &format::RGBA,
            coded: size,
            visible: Area::whole(size),
            turns: 0,
            is_flipped: false,
            display: [width, height],
            timestamp,
            duration,
            tint: Tint::of_space(space),
            places: [Place { offset: 0, stride: size[0] * 4 }].into(),
            bytes: bytes.into(),
        }
    }

    /// The same without its alpha.
    fn opaque(self) -> Self {
        let name = match self.format.name {
            "RGBA" => "RGBX",
            "BGRA" => "BGRX",
            name => &name.replace('A', ""),
        };
        Self { format: Format::named(name).unwrap_or(self.format), ..self }
    }

    fn size_in_memory(&self) -> usize {
        self.bytes.len()
    }

    /// Each row of a part of a plane.
    fn rows(&self, plane: usize, area: Area) -> impl Iterator<Item = &[u8]> {
        let Area { at: [x, y], size: [width, height] } = self.format.planes()[plane].area(area);
        let Place { offset, stride } = self.places[plane];
        (y..y + height).map(move |row| {
            let start = offset + row * stride + x;
            self.bytes.get(start..start + width).unwrap_or(&[])
        })
    }

    /// A part of a plane with a byte for each number.
    fn plane(&self, plane: usize, area: Area) -> Plane {
        let mut data = Vec::new();
        let mut stride = 0;
        for row in self.rows(plane, area) {
            if self.format.depth == 8 {
                data.extend_from_slice(row);
            } else {
                let (shift, half) = (self.format.depth - 8, 1 << (self.format.depth - 9));
                data.extend(row.as_chunks().0.iter().map(|it| {
                    let number = u32::from(u16::from_le_bytes(*it));
                    ((number + half) >> shift).min(255) as u8
                }));
            }
            stride = stride.max(row.len() * 8 / if self.format.depth == 8 { 8 } else { 16 });
        }
        Plane { data, stride }
    }

    /// A part as brightness and colors, unless it is red, green and blue.
    fn film(&self, area: Area) -> Option<spook_media::Picture> {
        let (planes, halved) = match self.format.parts {
            Parts::One { .. } => return None,
            Parts::Three(halved) => ([0, 1, 2].map(|plane| self.plane(plane, area)), halved),
            Parts::Two => {
                let both = self.plane(1, area);
                let one = |at: usize| Plane {
                    data: both.data.iter().skip(at).step_by(2).copied().collect(),
                    stride: both.stride / 2,
                };
                ([self.plane(0, area), one(0), one(1)], [true; 2])
            }
        };
        Some(spook_media::Picture {
            width: area.size[0],
            height: area.size[1],
            planes,
            halved,
            colors: self.tint.colors(),
            is_full: self.tint.is_full.unwrap_or(false),
        })
    }

    /// A part as red, green, blue and alpha.
    fn rgba(&self, area: Area) -> Vec<u8> {
        let Some(film) = self.film(area) else {
            let mut bytes: Vec<u8> = self.rows(0, area).flatten().copied().collect();
            let is_reversed = self.format.parts == Parts::One { is_reversed: true };
            for pixel in bytes.as_chunks_mut::<4>().0 {
                if is_reversed {
                    pixel.swap(0, 2);
                }
                if !self.format.has_alpha {
                    pixel[3] = 255;
                }
            }
            return bytes;
        };
        let mut bytes = film.rgba();
        if self.format.has_alpha {
            let alpha = self.plane(3, area);
            bytes.as_chunks_mut::<4>().0.iter_mut().zip(alpha.data).for_each(|(pixel, it)| pixel[3] = it);
        }
        bytes
    }

    /// What is to be seen, as canvases draw it, but with the size that it has in memory.
    fn picture(&self) -> Option<Picture> {
        let bytes = orient(self.rgba(self.visible), self.visible.size, self.turns, self.is_flipped);
        let [width, height] = turned(self.visible.size, self.turns).map(|side| side as u32);
        Some(Picture::from_rgba(width, height, &bytes)?.meant_in(self.tint.space()))
    }

    /// What is to be seen with another size, as encoders want it, and what its numbers
    /// mean then. It is not turned.
    pub fn for_encoder(&self, size: [usize; 2]) -> (spook_media::Picture, Tint) {
        let Some(mut film) = self.film(self.visible) else {
            let [width, height] = self.visible.size;
            let film = spook_media::Picture::from_rgba(width, height, &self.rgba(self.visible));
            let tint = Tint { matrix: Some("smpte170m"), is_full: Some(false), ..self.tint };
            return (if [width, height] == size { film } else { film.scaled(size) }, tint);
        };
        let mut area = [film.width, film.height];
        for axis in 0..2 {
            if film.halved[axis] {
                area[axis] = area[axis].div_ceil(2);
            } else {
                for plane in &mut film.planes[1..] {
                    *plane = halve(plane, area, axis);
                }
                area[axis] = area[axis].div_ceil(2);
            }
        }
        film.halved = [true; 2];
        (if [film.width, film.height] == size { film } else { film.scaled(size) }, self.tint)
    }

    pub fn object(self, cx: &mut Cx) -> JsResult {
        cx.vm.add_external_bytes(self.size_in_memory());
        cx.create("VideoFrame", Holder::new(self))
    }
}

/// A `VideoFrame`, which has nothing but its times once it is closed.
pub struct Holder {
    frame: RefCell<Option<Frame>>,
    timestamp: i64,
    duration: Option<u64>,
}

impl State for Holder {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.frame.borrow().as_ref().map_or(0, Frame::size_in_memory));
    }
}

impl Holder {
    fn new(frame: Frame) -> Self {
        Self { timestamp: frame.timestamp, duration: frame.duration, frame: RefCell::new(Some(frame)) }
    }

    pub fn get(&self) -> Option<Frame> {
        self.frame.borrow().clone()
    }

    pub fn take(&self) -> Option<Frame> {
        self.frame.take()
    }
}

/// A frame as something to draw, if it is one.
pub fn source(cx: &mut Cx, value: Value) -> Option<JsResult<Option<Source>>> {
    let holder = cx.state_of::<Holder>(value)?;
    let Some(frame) = holder.get() else {
        return Some(cx.throw("InvalidStateError", "The frame is closed"));
    };
    let size = frame.display.map(f64::from);
    Some(Ok(frame.picture().map(|picture| Source { picture, size, is_clean: true })))
}

/// What both kinds of `new VideoFrame` say about how it is shown.
struct Look {
    visible: Option<[f64; 4]>,
    turns: u8,
    is_flipped: bool,
    display: [Option<u32>; 2],
}

/// A `DOMRectInit`, as x, y, width and height.
fn rect(cx: &mut Cx, value: Value) -> JsResult<[f64; 4]> {
    let dict = cx.to_dict(value)?;
    let mut number = |name| match cx.member(dict, name)? {
        Some(value) => cx.vm.to_number(value),
        None => Ok(0.0),
    };
    let (height, width) = (number("height")?, number("width")?);
    Ok([number("x")?, number("y")?, width, height])
}

/// <https://w3c.github.io/webcodecs/#videoframe-parse-visible-rect>
fn area(cx: &mut Cx, rect: [f64; 4], coded: [usize; 2], format: &Format) -> JsResult<Area> {
    let is_inside = |axis: usize| rect[axis] + rect[axis + 2] <= coded[axis] as f64;
    if rect.iter().any(|side| !side.is_finite() || *side < 0.0) || !is_inside(0) || !is_inside(1) {
        return cx.type_error("The rectangle is not inside of the frame");
    }
    let [x, y, width, height] = rect.map(|side| side as usize);
    if width == 0 || height == 0 {
        return cx.type_error("The rectangle is empty");
    }
    if !format.can_start([x, y]) {
        return cx.type_error("The rectangle does not start with a color");
    }
    Ok(Area { at: [x, y], size: [width, height] })
}

impl Look {
    /// Reads the members that have to do with this, in the order of the alphabet as
    /// far as that can be told.
    fn read(cx: &mut Cx, init: Option<ObjectId>) -> JsResult<Self> {
        let height = cx.member(init, "displayHeight")?.map(|it| ulong(cx, it)).transpose()?;
        let width = cx.member(init, "displayWidth")?.map(|it| ulong(cx, it)).transpose()?;
        let is_flipped = cx.member_bool(init, "flip")?;
        let angle = cx.member(init, "rotation")?.map(|it| cx.finite(it)).transpose()?;
        let visible = cx.member(init, "visibleRect")?.map(|it| rect(cx, it)).transpose()?;
        let display = [width, height];
        if width.is_some() != height.is_some() || display.contains(&Some(0)) {
            return cx.type_error("The display size has to have both sides");
        }
        Ok(Self { visible, turns: turns_of(angle.unwrap_or(0.0)), is_flipped, display })
    }

    /// Changes a frame that is shown in another way.
    /// <https://w3c.github.io/webcodecs/#videoframe-initialize-visible-rect-orientation-and-display-size>
    fn apply(&self, cx: &mut Cx, frame: &mut Frame) -> JsResult<()> {
        let shown = turned(frame.display, frame.turns);
        let was = frame.visible.size;
        if let Some(visible) = self.visible {
            frame.visible = area(cx, visible, frame.coded, frame.format)?;
        }
        frame.turns =
            if frame.is_flipped { frame.turns + 4 - self.turns } else { frame.turns + self.turns } % 4;
        frame.is_flipped ^= self.is_flipped;
        if let [Some(width), Some(height)] = self.display {
            frame.display = [width, height];
            return Ok(());
        }
        let side = |axis: usize| {
            let scale = f64::from(shown[axis]) / was[axis] as f64;
            (frame.visible.size[axis] as f64 * scale).round() as u32
        };
        frame.display = turned([side(0), side(1)], frame.turns);
        if frame.display.contains(&0) {
            return cx.type_error("The display size would be empty");
        }
        Ok(())
    }
}

fn check_metadata(cx: &mut Cx, init: Option<ObjectId>) -> JsResult<()> {
    match cx.member(init, "metadata")? {
        Some(value) => cx.to_dict(value).map(|_| ()),
        None => Ok(()),
    }
}

const NAMES: [&str; 23] = [
    "I420", "I420P10", "I420P12", "I420A", "I420AP10", "I420AP12", "I422", "I422P10", "I422P12", "I422A",
    "I422AP10", "I422AP12", "I444", "I444P10", "I444P12", "I444A", "I444AP10", "I444AP12", "NV12", "RGBA",
    "RGBX", "BGRA", "BGRX",
];

fn named(cx: &mut Cx, value: Value) -> JsResult<&'static Format> {
    let name = word(cx, value, "format", &NAMES)?;
    Ok(Format::named(name).unwrap_or(&format::RGBA))
}

/// `new VideoFrame(data, init)`
fn from_buffer(cx: &mut Cx) -> JsResult {
    let init = cx.dict(1)?;
    let height = required(cx, init, "codedHeight")?;
    let height = ulong(cx, height)?;
    let width = required(cx, init, "codedWidth")?;
    let width = ulong(cx, width)?;
    let colors = cx.member(init, "colorSpace")?;
    let colors = match colors {
        Some(colors) => {
            let colors = cx.to_dict(colors)?;
            Some(Tint::read(cx, colors)?)
        }
        None => None,
    };
    let duration = duration(cx, init)?;
    let format = required(cx, init, "format")?;
    let format = named(cx, format)?;
    let layout = cx.member(init, "layout")?.map(|it| places(cx, it)).transpose()?;
    check_metadata(cx, init)?;
    let timestamp = required(cx, init, "timestamp")?;
    let timestamp = signed(cx, timestamp)?;
    let data = cx.arg(0);
    let given = Given::read(cx, data, init)?;
    let look = Look::read(cx, init)?;
    if width == 0 || height == 0 {
        return cx.type_error("The frame has no pixels");
    }
    let coded = [width as usize, height as usize];
    let visible = match look.visible {
        Some(visible) => area(cx, visible, coded, format)?,
        None => Area::whole(coded),
    };
    let (places, size) = match format.layout(coded, layout.as_deref()) {
        Ok(found) => found,
        Err(reason) => return cx.type_error(reason),
    };
    given.check(cx)?;
    if given.length(cx) < size {
        return cx.type_error("There are not enough data");
    }
    let Ok((packed, size)) = format.layout(visible.size, None) else {
        return cx.type_error("The frame is too large");
    };
    let mut bytes = Vec::with_capacity(size);
    if let Some((memory, start, length)) = cx.vm.buffer_source_range(data) {
        memory.read(|memory| {
            let memory = memory.get(start..start + length).unwrap_or_default();
            for (plane, place) in format.planes().into_iter().zip(&places) {
                let Area { at: [x, y], size: [width, height] } = plane.area(visible);
                for row in y..y + height {
                    let start = place.offset + row * place.stride + x;
                    bytes.extend_from_slice(memory.get(start..start + width).unwrap_or_default());
                }
            }
        });
    }
    given.detach(cx);
    let mut frame = Frame {
        format,
        coded: visible.size,
        visible: Area::whole(visible.size),
        turns: 0,
        is_flipped: false,
        display: visible.size.map(|side| side as u32),
        timestamp,
        duration,
        tint: colors.unwrap_or(if format.is_rgb() { Tint::SRGB } else { Tint::VIDEO }),
        places: packed.into(),
        bytes: bytes.into(),
    };
    Look { visible: None, ..look }.apply(cx, &mut frame)?;
    cx.vm.add_external_bytes(frame.size_in_memory());
    cx.construct(Holder::new(frame))
}

/// A whole number, whatever it is.
fn loose(cx: &mut Cx, value: Value) -> JsResult<i64> {
    Ok(cx.vm.to_number(value)? as i64)
}

/// `new VideoFrame(image, init)`
fn from_image(cx: &mut Cx) -> JsResult {
    let image = cx.arg(0);
    let init = cx.dict(1)?;
    let is_opaque = choice(cx, init, "alpha", &["keep", "discard"])? == "discard";
    let duration = cx.member(init, "duration")?.map(|it| loose(cx, it)).transpose()?.map(|it| it as u64);
    check_metadata(cx, init)?;
    let timestamp = cx.member(init, "timestamp")?.map(|it| loose(cx, it)).transpose()?;
    let look = Look::read(cx, init)?;
    let mut frame = if let Some(holder) = cx.state_of::<Holder>(image) {
        let Some(frame) = holder.get() else {
            return cx.throw("InvalidStateError", "The frame is closed");
        };
        let (timestamp, duration) = (timestamp.unwrap_or(frame.timestamp), duration.or(frame.duration));
        Frame { timestamp, duration, ..frame }
    } else if let Some(node) = cx.node_of(image).filter(|node| crate::html::html_name(cx, *node) == "video") {
        let Some((picture, is_clean)) = crate::html::media::frame(cx, node) else {
            return cx.throw("InvalidStateError", "There is no picture yet");
        };
        if !is_clean {
            return cx.throw("SecurityError", "The video is from another origin");
        }
        let now = (crate::html::media::place(cx, node) * 1_000_000.0) as i64;
        Frame::of_picture(&picture, timestamp.unwrap_or(now), duration)
    } else {
        let source = canvas::source_at(cx, image, false, &|_| 1.0)?;
        let Some(source) = source else {
            return cx.throw("InvalidStateError", "There is no picture yet");
        };
        let Some(timestamp) = timestamp else {
            return cx.type_error("There is no timestamp");
        };
        if !source.is_clean {
            return cx.throw("SecurityError", "The picture is from another origin");
        }
        let frame = Frame::of_drawn(source.picture, timestamp, duration);
        let display = source.size.map(|side| (side.round() as u32).max(1));
        Frame { display, ..frame }
    };
    look.apply(cx, &mut frame)?;
    if is_opaque && frame.format.has_alpha {
        frame = frame.opaque();
    }
    cx.vm.add_external_bytes(frame.size_in_memory());
    cx.construct(Holder::new(frame))
}

fn construct(cx: &mut Cx) -> JsResult {
    if cx.vm.buffer_source_range(cx.arg(0)).is_some() { from_buffer(cx) } else { from_image(cx) }
}

fn open(cx: &mut Cx) -> JsResult<Frame> {
    match cx.state::<Holder>()?.get() {
        Some(frame) => Ok(frame),
        None => cx.throw("InvalidStateError", "The frame is closed"),
    }
}

/// How a script wants to have a frame.
struct Order {
    area: Area,
    format: &'static Format,
    /// What its colors mean, if they have to become others.
    tint: Option<Tint>,
    places: Vec<Place>,
    size: usize,
}

/// <https://w3c.github.io/webcodecs/#videoframe-parse-videoframecopytooptions>
fn order(cx: &mut Cx, frame: &Frame, options: Option<ObjectId>) -> JsResult<Order> {
    let space = canvas::color_space(cx, options)?;
    let format = cx.member(options, "format")?.map(|it| named(cx, it)).transpose()?;
    let layout = cx.member(options, "layout")?.map(|it| places(cx, it)).transpose()?;
    let area = match cx.member(options, "rect")? {
        Some(value) => {
            let rect = rect(cx, value)?;
            area(cx, rect, frame.coded, frame.format)?
        }
        None => frame.visible,
    };
    let format = format.unwrap_or(frame.format);
    if format != frame.format && !format.is_rgb() {
        return cx.throw("NotSupportedError", "Frames only become red, green and blue");
    }
    // Without a format, the space does not count.
    let tint = (format.is_rgb()).then(|| {
        let usual =
            if frame.format.is_rgb() { frame.tint.space() } else { spook_css::color_space::Space::Srgb };
        Tint::of_space(space.unwrap_or(usual))
    });
    let is_same = format == frame.format && tint.is_none_or(|tint| tint.space() == frame.tint.space());
    let (places, size) = match format.layout(area.size, layout.as_deref()) {
        Ok(found) => found,
        Err(reason) => return cx.type_error(reason),
    };
    Ok(Order { area, format, tint: tint.filter(|_| !is_same), places, size })
}

impl Order {
    fn write(&self, frame: &Frame, out: &mut [u8]) {
        if let Some(tint) = self.tint {
            let mut bytes = frame.rgba(self.area);
            recolor(&mut bytes, frame.tint.space(), tint.space());
            for pixel in bytes.as_chunks_mut::<4>().0 {
                if self.format.parts == (Parts::One { is_reversed: true }) {
                    pixel.swap(0, 2);
                }
                if !self.format.has_alpha {
                    pixel[3] = 255;
                }
            }
            let Place { offset, stride } = self.places[0];
            for (row, bytes) in bytes.chunks_exact(self.area.size[0] * 4).enumerate() {
                let start = offset + row * stride;
                out[start..start + bytes.len()].copy_from_slice(bytes);
            }
            return;
        }
        for (plane, place) in self.places.iter().enumerate() {
            for (row, bytes) in frame.rows(plane, self.area).enumerate() {
                let start = place.offset + row * place.stride;
                out[start..start + bytes.len()].copy_from_slice(bytes);
            }
        }
    }
}

fn copy_to(cx: &mut Cx) -> JsResult {
    let to = out(cx, 0)?;
    let options = cx.dict(1)?;
    let frame = open(cx)?;
    let order = order(cx, &frame, options)?;
    // Reading the options may have changed the memory.
    let to = super::Out { ..out(cx, 0).unwrap_or(to) };
    if to.length < order.size {
        return cx.type_error("The destination is too small");
    }
    to.write(|to| order.write(&frame, to));
    Ok(write_places(cx, &order.places))
}

fn number(cx: &mut Cx, read: fn(&Frame) -> f64) -> JsResult {
    Ok(cx.state::<Holder>()?.frame.borrow().as_ref().map_or(0.0, read).into())
}

/// A rectangle of a frame, always the same one.
fn rectangle(cx: &mut Cx, name: &'static str, read: fn(&Frame) -> Area) -> JsResult {
    let Some(area) = cx.state::<Holder>()?.frame.borrow().as_ref().map(read) else { return Ok(Value::Null) };
    cx.cached(name, |cx| {
        let [x, y, width, height] =
            [area.at[0], area.at[1], area.size[0], area.size[1]].map(|side| side as f64);
        crate::cssom::geometry::fixed_rect(cx, Rect { x, y, width, height })
    })
}

pub const VIDEO_FRAME: Interface =
    interface("VideoFrame").with_dedicated_workers().constructor(1, construct).members(&[
        Get("format", |cx| {
            let name = cx.state::<Holder>()?.frame.borrow().as_ref().map(|frame| frame.format.name);
            cx.nullable(name)
        }),
        Get("codedWidth", |cx| number(cx, |frame| frame.coded[0] as f64)),
        Get("codedHeight", |cx| number(cx, |frame| frame.coded[1] as f64)),
        Get("codedRect", |cx| rectangle(cx, "codedRect", |frame| Area::whole(frame.coded))),
        Get("visibleRect", |cx| rectangle(cx, "visibleRect", |frame| frame.visible)),
        Get("rotation", |cx| number(cx, |frame| f64::from(frame.turns) * 90.0)),
        Get("flip", |cx| {
            Ok(cx.state::<Holder>()?.frame.borrow().as_ref().is_some_and(|it| it.is_flipped).into())
        }),
        Get("displayWidth", |cx| number(cx, |frame| frame.display[0].into())),
        Get("displayHeight", |cx| number(cx, |frame| frame.display[1].into())),
        Get("duration", |cx| Ok(cx.state::<Holder>()?.duration.map_or(Value::Null, |it| (it as f64).into()))),
        Get("timestamp", |cx| Ok((cx.state::<Holder>()?.timestamp as f64).into())),
        Get("colorSpace", |cx| {
            let tint = cx.state::<Holder>()?.frame.borrow().as_ref().map(|frame| frame.tint);
            let name = if tint.is_some() { "colorSpace" } else { "no colorSpace" };
            cx.cached(name, |cx| cx.create("VideoColorSpace", tint.unwrap_or_default()))
        }),
        Method("metadata", 0, |cx| {
            open(cx)?;
            Ok(cx.vm.new_object().into())
        }),
        Method("allocationSize", 0, |cx| {
            let options = cx.dict(0)?;
            let frame = open(cx)?;
            Ok(order(cx, &frame, options)?.size.into())
        }),
        Async("copyTo", 1, |cx| {
            let layout = copy_to(cx)?;
            cx.resolved(layout)
        }),
        Method("clone", 0, |cx| open(cx)?.object(cx)),
        Method("close", 0, |cx| {
            cx.state::<Holder>()?.take();
            Ok(Value::Undefined)
        }),
    ]);

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(names: &str) -> Vec<u8> {
        names.bytes().flat_map(|name| [name, 0, 0, 255]).collect()
    }

    #[test]
    fn frames_are_turned_and_flipped() {
        let turn = |turns, is_flipped| orient(pixels("abcdef"), [3, 2], turns, is_flipped);
        assert_eq!(turn(0, true), pixels("cbafed"));
        assert_eq!(turn(1, false), pixels("daebfc"));
        assert_eq!(turn(1, true), pixels("adbecf"));
        assert_eq!(turn(2, false), pixels("fedcba"));
        assert_eq!(turn(3, false), pixels("cfbead"));
        let angles = [(-315.0, 1), (44.0, 0), (45.0, 1), (-45.0, 0), (270.0, 3), (359.0, 0), (1e9, 3)];
        for (angle, turns) in angles {
            assert_eq!(turns_of(angle), turns, "{angle}");
        }
    }

    #[test]
    fn colors_get_half_the_size_for_encoders() {
        let plane = Plane { data: vec![0, 10, 20, 30, 40, 50], stride: 3 };
        assert_eq!(halve(&plane, [3, 2], 0).data, [5, 20, 35, 50]);
        assert_eq!(halve(&plane, [3, 2], 1).data, [15, 25, 35]);
    }
}
