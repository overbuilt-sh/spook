//! <https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface>

use super::bitmap::{self, Bitmap};
use super::context::{self, Context};
use super::{
    Backing, Format, Inherited, backing_of, file_blob, is_kind, kept, make_context, refuse_placeholder, size,
};
use crate::webidl::Member::{Async, Attr, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};

/// A canvas without an element, or one that an element shows.
pub struct Offscreen {
    /// Nothing once it was sent elsewhere.
    backing: RefCell<Option<Backing>>,
    context: Cell<Value>,
}

impl State for Offscreen {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.context.get());
    }
}

/// What an element keeps to show the canvas that controls it. Scripts never see
/// the object.
pub struct Placeholder(pub Backing);

impl State for Placeholder {}

impl Offscreen {
    pub fn backing(&self) -> Option<Backing> {
        self.backing.borrow().clone()
    }

    pub fn has_context(&self) -> bool {
        self.context.get().is_object()
    }

    /// Takes the canvas away to send it elsewhere.
    pub fn take(&self) -> Option<Backing> {
        self.backing.take()
    }
}

/// The object for a canvas that came from somewhere.
pub fn open(cx: &mut Cx, backing: Backing) -> JsResult {
    cx.world.surfaces.borrow_mut().push(std::sync::Arc::downgrade(&backing.surface));
    let backing = RefCell::new(Some(backing));
    cx.create("OffscreenCanvas", Offscreen { backing, context: Cell::default() })
}

/// `canvas.transferControlToOffscreen()`
pub fn take_control(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    refuse_placeholder(cx)?;
    if kept(cx, cx.this, "context").is_some() {
        return cx.throw("InvalidStateError", "The canvas has a context");
    }
    let mut backing = Backing::shown(cx, cx.this, size(cx, node));
    let language = cx.world.document.borrow().language(node).unwrap_or_default().to_owned();
    let is_rtl = context::has_rtl_style(cx, node);
    backing.inherited = Some(std::sync::Arc::new(Inherited { language, is_rtl }));
    cx.view_of(node).show_surface(node, &backing.surface);
    let placeholder = cx.create("OffscreenCanvas", Placeholder(backing.clone()))?;
    cx.set_cached("placeholder", placeholder);
    open(cx, backing)
}

/// `[EnforceRange] unsigned long long`, but not more than a surface can say.
fn side(cx: &mut Cx, index: usize) -> JsResult<u32> {
    let value = cx.whole(cx.arg(index))?;
    Ok(u32::try_from(value).unwrap_or(u32::MAX))
}

fn get_side(cx: &mut Cx, axis: usize) -> JsResult {
    let backing = cx.state::<Offscreen>()?.backing();
    Ok(backing.map_or(0, |backing| backing.size()[axis]).into())
}

fn set_side(cx: &mut Cx, axis: usize) -> JsResult {
    let (canvas, side) = (cx.state::<Offscreen>()?, side(cx, 0)?);
    if let Some(backing) = canvas.backing() {
        let mut size = backing.size();
        size[axis] = side;
        match cx.state_of::<Context>(canvas.context.get()) {
            Some(context) => context.resize(cx, size),
            None => backing.resize(cx, size),
        }
    }
    Ok(Value::Undefined)
}

fn in_use(cx: &mut Cx) -> JsResult<Backing> {
    match backing_of(cx, cx.this) {
        Some(backing) => Ok(backing),
        None => cx.throw("InvalidStateError", "The canvas was sent elsewhere"),
    }
}

fn get_context(cx: &mut Cx) -> JsResult {
    let (canvas, kind) = (cx.state::<Offscreen>()?, cx.string(0)?);
    if !["2d", "bitmaprenderer", "webgl", "webgl2", "webgpu"].contains(&kind.as_str()) {
        return cx.type_error("There is no such context");
    }
    let attributes = context::attributes(cx, 1)?;
    let backing = in_use(cx)?;
    let context = canvas.context.get();
    if context.is_object() {
        return Ok(if is_kind(cx, context, &kind) { context } else { Value::Null });
    }
    let context = make_context(cx, &kind, "OffscreenCanvasRenderingContext2D", attributes, |_| backing)?;
    if context.is_object() {
        canvas.context.set(context);
    }
    Ok(context)
}

fn transfer_to_bitmap(cx: &mut Cx) -> JsResult {
    let backing = in_use(cx)?;
    if !cx.state::<Offscreen>()?.has_context() {
        return cx.throw("InvalidStateError", "The canvas has no context");
    }
    let picture = backing.surface().picture();
    let Some(picture) = picture else {
        return cx.throw("InvalidStateError", "The canvas is empty");
    };
    backing.surface().clear();
    backing.changed(cx);
    bitmap::object(cx, Bitmap { picture, is_clean: backing.is_clean() })
}

fn to_blob(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let quality = match cx.member(options, "quality")? {
        Some(quality) => Some(cx.vm.to_number(quality)?),
        None => None,
    };
    let format = Format::new(&cx.member_string(options, "type")?.unwrap_or_default(), quality);
    let backing = in_use(cx)?;
    let Some(file) = backing.file(cx, format)? else {
        return cx.throw("IndexSizeError", "The canvas is empty");
    };
    let blob = file_blob(cx, file, format)?;
    let promise = cx.vm.new_host_promise();
    cx.queue(vec![promise.into(), blob], |cx, values| {
        if let Value::Object(promise) = values[0] {
            cx.vm.settle_promise(promise, Ok(values[1]));
        }
    });
    Ok(promise.into())
}

pub const OFFSCREEN_CANVAS: Interface = interface("OffscreenCanvas")
    .everywhere()
    .extends("EventTarget")
    .constructor(2, |cx| {
        let size = [side(cx, 0)?, side(cx, 1)?];
        let backing = RefCell::new(Some(Backing::new(cx, size, false)));
        cx.construct(Offscreen { backing, context: Cell::default() })
    })
    .members(&[
        Attr("width", |cx| get_side(cx, 0), |cx| set_side(cx, 0)),
        Attr("height", |cx| get_side(cx, 1), |cx| set_side(cx, 1)),
        Method("getContext", 1, get_context),
        Method("transferToImageBitmap", 0, transfer_to_bitmap),
        Async("convertToBlob", 0, to_blob),
        Handler("oncontextlost"),
        Handler("oncontextrestored"),
    ]);
