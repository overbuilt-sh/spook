//! <https://html.spec.whatwg.org/multipage/canvas.html>
//!
//! Known gaps: anything but the 2D and bitmap contexts, filters that are
//! objects, and pixels of more than eight bits a channel. Filters and glyphs
//! with colors of their own are drawn as sRGB, whatever the canvas has.

mod bitmap;
mod capture;
mod context;
mod ink;
mod offscreen;
pub mod path;
pub mod pixels;
#[cfg(feature = "webgl")]
pub mod webgl;

pub use bitmap::{
    BITMAP_CONTEXT, Bitmap, Holder, IMAGE_BITMAP, create as create_bitmap, object as bitmap_object,
};
pub use capture::{CANVAS_TRACK, capture_stream};
pub use context::{CONTEXT, OFFSCREEN_CONTEXT, TEXT_METRICS};
pub use ink::{CANVAS_GRADIENT, CANVAS_PATTERN};
pub use offscreen::{OFFSCREEN_CANVAS, Offscreen, open as open_canvas, take_control};
pub use path::PATH_2D;
pub use pixels::IMAGE_DATA;

use crate::dom::mutation;
use crate::embedder::Pixels;
use crate::fetch::blob::{self, Blob};
use crate::html::encoding::to_base64;
use crate::html::reflect::parse_integer;
use crate::webidl::Cx;
use bitmap::BitmapContext;
use context::{Attributes, Context};
use offscreen::Placeholder;
use spook_css::color_space::Space;
use spook_dom::NodeId;
use spook_graphics::Surface;
use spook_graphics::surface::Picture;
use spook_js::{JsResult, ObjectId, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// The most memory that a page's canvases may take together.
const MAX_BYTES: usize = 1 << 29;

/// <https://html.spec.whatwg.org/multipage/canvas.html#predefinedcolorspace>
pub const SPACES: [Space; 4] = [Space::Srgb, Space::SrgbLinear, Space::DisplayP3, Space::DisplayP3Linear];

pub type SharedSurface = Arc<Mutex<Surface>>;

/// The canvases of a document that can be drawn on.
pub type Surfaces = std::cell::RefCell<Vec<Weak<Mutex<Surface>>>>;

/// What a canvas shows, which may be drawn on another thread.
#[derive(Clone)]
pub struct Backing {
    surface: SharedSurface,
    /// Whether scripts may read it.
    is_clean: Arc<AtomicBool>,
    /// Whether an element shows it.
    is_shown: bool,
    /// What that element had when it gave control away.
    inherited: Option<Arc<Inherited>>,
    /// Who wants to know of each picture.
    watch: Arc<capture::Watch>,
}

/// What text has from the element that a canvas was made from, whatever happens
/// to that later:
/// <https://html.spec.whatwg.org/multipage/canvas.html#offscreencanvas-inherited-lang>
struct Inherited {
    language: String,
    is_rtl: bool,
}

impl Backing {
    fn new(cx: &Cx, size: [u32; 2], is_shown: bool) -> Self {
        let surface = Arc::new(Mutex::new(blank(cx, size)));
        cx.world.surfaces.borrow_mut().push(Arc::downgrade(&surface));
        Self {
            surface,
            is_clean: Arc::new(AtomicBool::new(true)),
            is_shown,
            inherited: None,
            watch: Arc::default(),
        }
    }

    /// One that an element shows.
    fn shown(cx: &Cx, canvas: Value, size: [u32; 2]) -> Self {
        Self { watch: capture::early(cx, canvas), ..Self::new(cx, size, true) }
    }

    pub fn surface(&self) -> MutexGuard<'_, Surface> {
        self.surface.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_clean(&self) -> bool {
        self.is_clean.load(Ordering::Relaxed)
    }

    pub fn set_clean(&self, is_clean: bool) {
        self.is_clean.store(is_clean, Ordering::Relaxed);
    }

    /// Says that something was drawn.
    pub fn changed(&self, cx: &Cx) {
        if self.is_shown {
            cx.world.embedder.surface_changed();
        }
        self.watch.changed(cx, self);
    }

    /// Starts over with another size, or the same one.
    fn resize(&self, cx: &Cx, size: [u32; 2]) {
        // The old one goes first, to not count twice.
        *self.surface() = Surface::unusable(0, 0);
        let surface = blank(cx, size);
        *self.surface() = surface;
        self.set_clean(true);
        if self.is_shown {
            cx.world.embedder.surface_resized();
        }
        self.watch.changed(cx, self);
    }

    fn size(&self) -> [u32; 2] {
        let surface = self.surface();
        [surface.width(), surface.height()]
    }

    /// The picture for scripts to read, if they may.
    fn file(&self, cx: &mut Cx, format: Format) -> JsResult<Option<Vec<u8>>> {
        if !self.is_clean() {
            return cx.throw("SecurityError", "The canvas shows data of other origins");
        }
        let file = format.write(&self.surface());
        Ok(file)
    }
}

/// What kind of file to make. Other kinds than these become PNG files:
/// <https://html.spec.whatwg.org/multipage/canvas.html#a-serialisation-of-the-bitmap-as-a-file>
#[derive(Clone, Copy)]
enum Format {
    Png,
    /// With the quality.
    Jpeg(f64),
}

impl Format {
    fn new(kind: &str, quality: Option<f64>) -> Self {
        if !kind.eq_ignore_ascii_case("image/jpeg") {
            return Self::Png;
        }
        // The same as in other browsers.
        Self::Jpeg(quality.filter(|quality| (0.0..=1.0).contains(quality)).unwrap_or(0.92))
    }

    /// From two arguments, of which the second one only counts if it is a number.
    fn from_args(cx: &mut Cx, first: usize) -> JsResult<Self> {
        let kind = if cx.arg(first).is_undefined() { String::new() } else { cx.string(first)? };
        Ok(Self::new(&kind, cx.arg(first + 1).as_number()))
    }

    fn write(self, surface: &Surface) -> Option<Vec<u8>> {
        match self {
            Self::Png => surface.to_png(),
            Self::Jpeg(quality) => surface.to_jpeg(quality),
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg(_) => "image/jpeg",
        }
    }
}

/// The `colorSpace` of a dictionary, if it has one.
pub fn color_space(cx: &mut Cx, options: Option<ObjectId>) -> JsResult<Option<Space>> {
    let Some(word) = cx.member_string(options, "colorSpace")? else { return Ok(None) };
    match SPACES.into_iter().find(|space| space.name() == word) {
        Some(space) => Ok(Some(space)),
        None => cx.type_error("That is no colorSpace"),
    }
}

/// The same for a member that has no effect, but must be one of the known words.
fn check_word(cx: &mut Cx, options: Option<ObjectId>, name: &str, known: &[&str]) -> JsResult<()> {
    match cx.member_string(options, name)? {
        Some(word) if !known.contains(&word.as_str()) => cx.type_error(&format!("That is no {name}")),
        _ => Ok(()),
    }
}

fn size(cx: &Cx, node: NodeId) -> [u32; 2] {
    let side = |name, default| {
        let value = mutation::attr(cx, node, name).and_then(|text| parse_integer(&text));
        value.and_then(|n| u32::try_from(n).ok()).unwrap_or(default)
    };
    [side("width", 300), side("height", 150)]
}

/// A blank surface, which nothing can be drawn on if memory runs out.
fn blank(cx: &Cx, [width, height]: [u32; 2]) -> Surface {
    let mut surfaces = cx.world.surfaces.borrow_mut();
    surfaces.retain(|surface| surface.strong_count() > 0);
    let bytes = |surface: &Weak<Mutex<Surface>>| {
        surface.upgrade().map_or(0, |surface| surface.lock().map_or(0, |surface| surface.bytes()))
    };
    let used: usize = surfaces.iter().map(bytes).sum();
    let wanted = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if used.saturating_add(wanted) > MAX_BYTES {
        Surface::unusable(width, height)
    } else {
        Surface::new(width, height)
    }
}

/// What an element keeps under a name.
fn kept(cx: &Cx, canvas: Value, name: &str) -> Option<Value> {
    let platform = cx.world.platform(cx.vm, canvas)?;
    let cache = platform.cache.borrow();
    cache.iter().find(|(known, _)| *known == name).map(|(_, value)| *value)
}

/// What a canvas of either kind has been drawn on, if it was.
fn backing_of(cx: &Cx, canvas: Value) -> Option<Backing> {
    if let Some(offscreen) = cx.state_of::<Offscreen>(canvas) {
        return offscreen.backing();
    }
    if let Some(placeholder) = kept(cx, canvas, "placeholder") {
        return cx.state_of::<Placeholder>(placeholder).map(|placeholder| placeholder.0.clone());
    }
    let context = kept(cx, canvas, "context")?;
    #[cfg(feature = "webgl")]
    if let Some(gl) = cx.state_of::<webgl::Gl>(context) {
        return Some(gl.backing.clone());
    }
    let drawn = cx.state_of::<Context>(context).map(|context| context.backing.clone());
    drawn.or_else(|| cx.state_of::<BitmapContext>(context).map(|context| context.backing.clone()))
}

/// Makes the context that a canvas asks for first. Null if there is no such kind.
fn make_context(
    cx: &mut Cx,
    kind: &str,
    interface: &str,
    attributes: Attributes,
    backing: impl FnOnce(&Cx) -> Backing,
) -> JsResult {
    let canvas = cx.this;
    match kind {
        "2d" => {
            let context = Context::new(canvas, backing(cx), attributes);
            cx.create(interface, context)
        }
        "bitmaprenderer" => {
            let context = BitmapContext { canvas, backing: backing(cx) };
            cx.create("ImageBitmapRenderingContext", context)
        }
        _ => Ok(Value::Null),
    }
}

/// Whether a context is of the kind that a script asks for.
fn is_kind(cx: &Cx, context: Value, kind: &str) -> bool {
    match kind {
        "2d" => cx.state_of::<Context>(context).is_some(),
        "bitmaprenderer" => cx.state_of::<BitmapContext>(context).is_some(),
        _ => false,
    }
}

/// <https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-getcontext>
pub fn get_context(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    // Reading the options can make the context already.
    let kind = cx.string(0)?;
    #[cfg(feature = "webgl")]
    if matches!(kind.as_str(), "webgl" | "experimental-webgl") {
        return webgl::create(cx, node);
    }
    let attributes = context::attributes(cx, 1)?;
    refuse_placeholder(cx)?;
    if let Some(context) = kept(cx, cx.this, "context") {
        return Ok(if is_kind(cx, context, &kind) { context } else { Value::Null });
    }
    let context = make_context(cx, &kind, "CanvasRenderingContext2D", attributes, |cx| {
        let backing = Backing::shown(cx, cx.this, size(cx, node));
        cx.view_of(node).show_surface(node, &backing.surface);
        backing
    })?;
    if context != Value::Null {
        cx.set_cached("context", context);
    }
    Ok(context)
}

/// Throws if an `OffscreenCanvas` controls this element.
fn refuse_placeholder(cx: &mut Cx) -> JsResult<()> {
    match kept(cx, cx.this, "placeholder") {
        Some(_) => cx.throw("InvalidStateError", "The canvas is controlled by an OffscreenCanvas"),
        None => Ok(()),
    }
}

pub fn set_side(cx: &mut Cx, name: &'static str) -> JsResult {
    refuse_placeholder(cx)?;
    let default = if name == "width" { 300 } else { 150 };
    crate::html::reflect::set(cx, name, crate::webidl::Reflect::ULong(default))
}

/// Setting a size, even the same one, starts over.
pub fn resized(cx: &mut Cx, node: NodeId) {
    let Ok(canvas) = cx.wrap(node) else { return };
    if kept(cx, canvas, "placeholder").is_some() {
        return;
    }
    if let Some(context) = kept(cx, canvas, "context").and_then(|context| cx.state_of::<Context>(context)) {
        context.resize(cx, size(cx, node));
    }
    #[cfg(feature = "webgl")]
    if let Some(gl) = kept(cx, canvas, "context").and_then(|context| cx.state_of::<webgl::Gl>(context)) {
        gl.resize(cx, size(cx, node));
    }
}

fn file(cx: &mut Cx, format: Format) -> JsResult<Option<Vec<u8>>> {
    let node = cx.this_node()?;
    refuse_placeholder(cx)?;
    match backing_of(cx, cx.this) {
        Some(backing) => backing.file(cx, format),
        None => Ok(format.write(&blank(cx, size(cx, node)))),
    }
}

pub fn to_data_url(cx: &mut Cx) -> JsResult {
    let format = Format::from_args(cx, 0)?;
    let text = match file(cx, format)? {
        Some(bytes) => format!("data:{};base64,{}", format.mime(), to_base64(&bytes)),
        None => "data:,".to_owned(),
    };
    cx.new_string(&text)
}

fn file_blob(cx: &mut Cx, bytes: Vec<u8>, format: Format) -> JsResult {
    blob::object(cx, Blob { bytes: bytes.into(), kind: format.mime().into(), ..Blob::default() })
}

pub fn to_blob(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let format = Format::from_args(cx, 1)?;
    let blob = match file(cx, format)? {
        Some(bytes) => file_blob(cx, bytes, format)?,
        None => Value::Null,
    };
    cx.queue(vec![callback, blob], |cx, values| {
        cx.call_back(values[0], Value::Undefined, &values[1..]);
    });
    Ok(Value::Undefined)
}

/// What an `ImageBitmap` that is not closed holds.
pub fn bitmap_of(cx: &Cx, value: Value) -> Option<Bitmap> {
    cx.state_of::<Holder>(value)?.get()
}

/// Something to draw.
pub struct Source {
    pub picture: Picture,
    /// How large it is meant to be. Its pixels can be smaller than that.
    pub size: [f64; 2],
    pub is_clean: bool,
}

impl Source {
    pub fn new(picture: Picture, is_clean: bool) -> Self {
        Self { size: picture.size().map(f64::from), picture, is_clean }
    }

    /// The same with as many pixels as its size says.
    fn fitted(self) -> Self {
        let from = self.picture.size();
        let to = self.size.map(|side| (side.round() as u32).max(1));
        if from == to {
            return self;
        }
        match bitmap::resized(&self.picture, to, false, true) {
            Some(picture) => Self { picture, ..self },
            None => self,
        }
    }
}

/// The picture that a value stands for, or `None` if there is nothing to draw
/// yet. <https://html.spec.whatwg.org/multipage/canvas.html#check-the-usability-of-the-image-argument>
pub fn source(cx: &mut Cx, value: Value) -> JsResult<Option<Source>> {
    source_at(cx, value, true, &|_| 1.0)
}

/// The same with how large a picture of a size is going to be drawn. How the
/// element is styled can keep it from being turned the way the camera says.
pub fn source_at(
    cx: &mut Cx,
    value: Value,
    is_styled: bool,
    scale: &dyn Fn([f64; 2]) -> f64,
) -> JsResult<Option<Source>> {
    if let Some(found) = crate::webcodecs::frame_source(cx, value) {
        return found;
    }
    if let Some(bitmap) = cx.state_of::<Holder>(value) {
        return match bitmap.get() {
            Some(Bitmap { picture, is_clean }) => Ok(Some(Source::new(picture, is_clean))),
            None => cx.throw("InvalidStateError", "The bitmap is closed"),
        };
    }
    let name = cx.node_of(value).map(|node| (node, super::html_name(cx, node)));
    match name {
        None if cx.state_of::<Offscreen>(value).is_some() => {}
        Some((node, name)) if name == "canvas" => {
            if backing_of(cx, value).is_none() {
                let size = size(cx, node);
                if size.contains(&0) {
                    return cx.throw("InvalidStateError", "The canvas is empty");
                }
                let picture = blank(cx, size).picture();
                return Ok(picture.map(|picture| Source::new(picture, true)));
            }
        }
        Some((node, name)) if name == "img" || super::is_image(cx, node) => {
            let Some(source) = super::loads::image_source(cx, node) else { return Ok(None) };
            if cx.view().picture(&source) == crate::embedder::Picture::Failed {
                return cx.throw("InvalidStateError", "The picture is broken");
            }
            let pixels = cx.view().pixels(is_styled.then_some(node), &source, scale);
            let density = super::loads::density(cx, node);
            return Ok(pixels.map(|Pixels { picture, size, is_shared }| Source {
                picture,
                size: size.map(|length| length / density),
                is_clean: is_shared,
            }));
        }
        Some((node, name)) if name == "video" => {
            let Some((frame, is_clean)) = super::media::frame(cx, node) else { return Ok(None) };
            let picture = Picture::from_rgba(frame.width as u32, frame.height as u32, &frame.rgba());
            return Ok(picture.map(|picture| Source::new(picture, is_clean)));
        }
        _ => return cx.type_error("The argument is not a picture"),
    }
    let Some(backing) = backing_of(cx, value).filter(|backing| !backing.size().contains(&0)) else {
        return cx.throw("InvalidStateError", "The canvas is empty");
    };
    let picture = backing.surface().picture();
    Ok(picture.map(|picture| Source::new(picture, backing.is_clean())))
}
