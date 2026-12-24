//! The interfaces of SVG elements: <https://svgwg.org/svg2-draft/>

use super::Side::{self, Both, Height, Width};
use super::animated::{self, Kind};
use super::list::{self, ListKind};
use super::{path, queries, smil, values};
use crate::cssom::sheets;
use crate::html::elements::{COMMON, CROSS_ORIGIN, LINK_PARTS, REFERRER_POLICY, REL_LIST};
use crate::html::handlers;
use crate::webidl::Member::{self, Animated, Async, Attr, Const, Get, Method, Reflect};
use crate::webidl::Reflect::{Bool, Str};
use crate::webidl::{Interface, interface};
use spook_js::Value;

pub fn interface_name(name: &str) -> &'static str {
    match name {
        "g" => "SVGGElement",
        "defs" => "SVGDefsElement",
        "desc" => "SVGDescElement",
        "metadata" => "SVGMetadataElement",
        "title" => "SVGTitleElement",
        "symbol" => "SVGSymbolElement",
        "use" => "SVGUseElement",
        "switch" => "SVGSwitchElement",
        "path" => "SVGPathElement",
        "rect" => "SVGRectElement",
        "circle" => "SVGCircleElement",
        "ellipse" => "SVGEllipseElement",
        "line" => "SVGLineElement",
        "polyline" => "SVGPolylineElement",
        "polygon" => "SVGPolygonElement",
        "text" => "SVGTextElement",
        "tspan" => "SVGTSpanElement",
        "textPath" => "SVGTextPathElement",
        "image" => "SVGImageElement",
        "foreignObject" => "SVGForeignObjectElement",
        "marker" => "SVGMarkerElement",
        "linearGradient" => "SVGLinearGradientElement",
        "radialGradient" => "SVGRadialGradientElement",
        "stop" => "SVGStopElement",
        "pattern" => "SVGPatternElement",
        "view" => "SVGViewElement",
        "clipPath" => "SVGClipPathElement",
        "mask" => "SVGMaskElement",
        "filter" => "SVGFilterElement",
        "feBlend" => "SVGFEBlendElement",
        "feColorMatrix" => "SVGFEColorMatrixElement",
        "feComponentTransfer" => "SVGFEComponentTransferElement",
        "feFuncR" => "SVGFEFuncRElement",
        "feFuncG" => "SVGFEFuncGElement",
        "feFuncB" => "SVGFEFuncBElement",
        "feFuncA" => "SVGFEFuncAElement",
        "feComposite" => "SVGFECompositeElement",
        "feConvolveMatrix" => "SVGFEConvolveMatrixElement",
        "feDiffuseLighting" => "SVGFEDiffuseLightingElement",
        "feDistantLight" => "SVGFEDistantLightElement",
        "fePointLight" => "SVGFEPointLightElement",
        "feSpotLight" => "SVGFESpotLightElement",
        "feDisplacementMap" => "SVGFEDisplacementMapElement",
        "feDropShadow" => "SVGFEDropShadowElement",
        "feFlood" => "SVGFEFloodElement",
        "feGaussianBlur" => "SVGFEGaussianBlurElement",
        "feImage" => "SVGFEImageElement",
        "feMerge" => "SVGFEMergeElement",
        "feMergeNode" => "SVGFEMergeNodeElement",
        "feMorphology" => "SVGFEMorphologyElement",
        "feOffset" => "SVGFEOffsetElement",
        "feSpecularLighting" => "SVGFESpecularLightingElement",
        "feTile" => "SVGFETileElement",
        "feTurbulence" => "SVGFETurbulenceElement",
        "svg" => "SVGSVGElement",
        "animate" => "SVGAnimateElement",
        "animateMotion" => "SVGAnimateMotionElement",
        "animateTransform" => "SVGAnimateTransformElement",
        "set" => "SVGSetElement",
        "mpath" => "SVGMPathElement",
        "a" => "SVGAElement",
        "style" => "SVGStyleElement",
        "script" => "SVGScriptElement",
        _ => "SVGElement",
    }
}

/// An attribute that is a length with the same name.
pub const fn length(name: &'static str, side: Side, initial: &'static str, signed: bool) -> Member {
    Animated(name, name, Kind::Length { side, initial, signed })
}

pub const UNITS: &[&str] = &["userSpaceOnUse", "objectBoundingBox"];
pub const RATIO: Member = Animated("preserveAspectRatio", "preserveAspectRatio", Kind::Ratio);
const FIT: &[Member] = &[Animated("viewBox", "viewBox", Kind::Rect), RATIO];
pub const HREF: &[Member] = &[Animated("href", "href", Kind::Href)];
/// <https://svgwg.org/svg2-draft/types.html#InterfaceSVGTests>
const TESTS: &[Member] = &[
    Get("requiredExtensions", |cx| {
        list::member(cx, "requiredExtensions", "requiredExtensions", ListKind::Words(" "), false)
    }),
    Get("systemLanguage", |cx| {
        list::member(cx, "systemLanguage", "systemLanguage", ListKind::Words(", "), false)
    }),
];
const POINTS: &[Member] = &[
    Get("points", |cx| list::member(cx, "points", "points", ListKind::Points, false)),
    Get("animatedPoints", |cx| list::member(cx, "animatedPoints", "points", ListKind::Points, true)),
];

pub const ELEMENT: Interface = interface("SVGElement")
    .extends("Element")
    .members(&[
        Animated("className", "class", Kind::Text),
        Get("ownerSVGElement", |cx| {
            let owner = queries::owner(cx)?;
            cx.wrap_opt(owner)
        }),
        Get("viewportElement", |cx| {
            let viewport = queries::viewport_element(cx)?;
            cx.wrap_opt(viewport)
        }),
    ])
    .mixins(&[COMMON, handlers::GLOBAL_HANDLERS]);

pub const GRAPHICS: Interface = interface("SVGGraphicsElement")
    .extends("SVGElement")
    .members(&[
        Animated("transform", "transform", Kind::List(ListKind::Transforms)),
        Method("getBBox", 0, queries::bounds),
        Method("getCTM", 0, |cx| queries::matrix(cx, false)),
        Method("getScreenCTM", 0, |cx| queries::matrix(cx, true)),
    ])
    .mixins(&[TESTS]);

pub const GEOMETRY: Interface = interface("SVGGeometryElement").extends("SVGGraphicsElement").members(&[
    Animated("pathLength", "pathLength", Kind::Number(0.0)),
    Method("isPointInFill", 0, |cx| queries::contains(cx, false)),
    Method("isPointInStroke", 0, |cx| queries::contains(cx, true)),
    Method("getTotalLength", 0, queries::total_length),
    Method("getPointAtLength", 1, queries::point_at_length),
]);

pub const SVG: Interface = interface("SVGSVGElement")
    .extends("SVGGraphicsElement")
    .members(&[
        length("x", Width, "0", true),
        length("y", Height, "0", true),
        length("width", Width, "100%", false),
        length("height", Height, "100%", false),
        Attr("currentScale", queries::scale, queries::set_scale),
        Get("currentTranslate", queries::translation),
        Method("getIntersectionList", 2, |cx| queries::touching(cx, false)),
        Method("getEnclosureList", 2, |cx| queries::touching(cx, true)),
        Method("checkIntersection", 2, |cx| queries::touches(cx, false)),
        Method("checkEnclosure", 2, |cx| queries::touches(cx, true)),
        Method("deselectAll", 0, queries::deselect),
        Method("createSVGNumber", 0, |cx| queries::create(cx, super::Data::Number(0.0))),
        Method("createSVGLength", 0, |cx| queries::create(cx, super::Data::Length(0.0, 0))),
        Method("createSVGAngle", 0, |cx| queries::create(cx, super::Data::Angle(0.0, 0))),
        Method("createSVGPoint", 0, |cx| queries::create(cx, super::Data::Point([0.0; 2]))),
        Method("createSVGMatrix", 0, |cx| queries::create(cx, super::Data::Matrix(queries::IDENTITY))),
        Method("createSVGRect", 0, |cx| queries::create(cx, super::Data::Rect(Default::default()))),
        Method("createSVGTransform", 0, |cx| {
            let transform = values::Transform::from_matrix(queries::IDENTITY);
            queries::create(cx, super::Data::Transform(transform))
        }),
        Method("createSVGTransformFromMatrix", 0, |cx| {
            let transform = values::from_argument(cx)?;
            queries::create(cx, transform)
        }),
        Method("getElementById", 1, queries::by_id),
        Method("pauseAnimations", 0, |cx| smil::pause(cx, true)),
        Method("unpauseAnimations", 0, |cx| smil::pause(cx, false)),
        Method("animationsPaused", 0, smil::is_paused),
        Method("getCurrentTime", 0, smil::current_time),
        Method("setCurrentTime", 1, smil::set_current_time),
        // These do nothing: <https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__suspendRedraw>
        Method("suspendRedraw", 1, |cx| {
            cx.ulong(0)?;
            Ok(1.0.into())
        }),
        Method("unsuspendRedraw", 1, |cx| {
            cx.ulong(0)?;
            Ok(Value::Undefined)
        }),
        Method("unsuspendRedrawAll", 0, |_| Ok(Value::Undefined)),
        Method("forceRedraw", 0, |_| Ok(Value::Undefined)),
    ])
    .mixins(&[FIT, handlers::WINDOW_HANDLERS]);

pub const ANIMATION: Interface = interface("SVGAnimationElement")
    .extends("SVGElement")
    .members(smil::MEMBERS)
    .mixins(&[TESTS, smil::HANDLERS]);

pub const ANIMATE: Interface = interface("SVGAnimateElement").extends("SVGAnimationElement");
pub const SET: Interface = interface("SVGSetElement").extends("SVGAnimationElement");
pub const ANIMATE_MOTION: Interface = interface("SVGAnimateMotionElement").extends("SVGAnimationElement");
pub const ANIMATE_TRANSFORM: Interface =
    interface("SVGAnimateTransformElement").extends("SVGAnimationElement");
pub const MOTION_PATH: Interface = interface("SVGMPathElement").extends("SVGElement").mixins(&[HREF]);

pub const A: Interface = interface("SVGAElement")
    .extends("SVGGraphicsElement")
    .members(&[
        Animated("target", "target", Kind::Text),
        Reflect("download", "download", Str),
        Reflect("hreflang", "hreflang", Str),
        Reflect("type", "type", Str),
        Reflect("ping", "ping", Str),
        Reflect("rel", "rel", Str),
        REL_LIST,
        REFERRER_POLICY,
    ])
    .mixins(&[HREF, LINK_PARTS]);

pub const STYLE: Interface = interface("SVGStyleElement").extends("SVGElement").members(&[
    Reflect("type", "type", Str),
    Reflect("media", "media", Str),
    Reflect("title", "title", Str),
    Attr("disabled", sheets::is_disabled, sheets::set_disabled),
    Get("sheet", sheets::of_element),
]);

pub const SCRIPT: Interface = interface("SVGScriptElement")
    .extends("SVGElement")
    .members(&[
        Reflect("type", "type", Str),
        Reflect("async", "async", Bool),
        Reflect("defer", "defer", Bool),
        CROSS_ORIGIN,
        REFERRER_POLICY,
    ])
    .mixins(&[HREF]);

pub const TEXT_CONTENT: Interface =
    interface("SVGTextContentElement").extends("SVGGraphicsElement").members(&[
        Const("LENGTHADJUST_UNKNOWN", 0.0),
        Const("LENGTHADJUST_SPACING", 1.0),
        Const("LENGTHADJUST_SPACINGANDGLYPHS", 2.0),
        length("textLength", Width, "0", false),
        Animated("lengthAdjust", "lengthAdjust", Kind::Word(&["spacing", "spacingAndGlyphs"], 1)),
        Method("getNumberOfChars", 0, queries::letter_count),
        Method("getComputedTextLength", 0, queries::text_length),
        Method("getSubStringLength", 2, queries::part_length),
        Method("selectSubString", 2, queries::select_part),
        Method("getStartPositionOfChar", 1, |cx| queries::letter_point(cx, |letter| letter.start)),
        Method("getEndPositionOfChar", 1, |cx| queries::letter_point(cx, |letter| letter.end)),
        Method("getExtentOfChar", 1, queries::letter_area),
        Method("getRotationOfChar", 1, queries::letter_angle),
        Method("getCharNumAtPosition", 0, queries::letter_at),
    ]);

pub const TEXT_POSITIONING: Interface =
    interface("SVGTextPositioningElement").extends("SVGTextContentElement").members(&[
        Animated("x", "x", Kind::List(ListKind::Lengths(Width))),
        Animated("y", "y", Kind::List(ListKind::Lengths(Height))),
        Animated("dx", "dx", Kind::List(ListKind::Lengths(Width))),
        Animated("dy", "dy", Kind::List(ListKind::Lengths(Height))),
        Animated("rotate", "rotate", Kind::List(ListKind::Numbers)),
    ]);

pub const GRADIENT: Interface = interface("SVGGradientElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_SPREADMETHOD_UNKNOWN", 0.0),
        Const("SVG_SPREADMETHOD_PAD", 1.0),
        Const("SVG_SPREADMETHOD_REFLECT", 2.0),
        Const("SVG_SPREADMETHOD_REPEAT", 3.0),
        Animated("gradientUnits", "gradientUnits", Kind::Word(UNITS, 2)),
        Animated("gradientTransform", "gradientTransform", Kind::List(ListKind::Transforms)),
        Animated("spreadMethod", "spreadMethod", Kind::Word(&["pad", "reflect", "repeat"], 1)),
    ])
    .mixins(&[HREF]);

const UNIT_TYPES: Interface = interface("SVGUnitTypes").members(&[
    Const("SVG_UNIT_TYPE_UNKNOWN", 0.0),
    Const("SVG_UNIT_TYPE_USERSPACEONUSE", 1.0),
    Const("SVG_UNIT_TYPE_OBJECTBOUNDINGBOX", 2.0),
]);

pub const G: Interface = interface("SVGGElement").extends("SVGGraphicsElement");
pub const DEFS: Interface = interface("SVGDefsElement").extends("SVGGraphicsElement");
pub const DESC: Interface = interface("SVGDescElement").extends("SVGElement");
pub const METADATA: Interface = interface("SVGMetadataElement").extends("SVGElement");
pub const TITLE: Interface = interface("SVGTitleElement").extends("SVGElement");
pub const SYMBOL: Interface = interface("SVGSymbolElement").extends("SVGGraphicsElement").mixins(&[FIT]);
pub const USE: Interface = interface("SVGUseElement")
    .extends("SVGGraphicsElement")
    .members(&[
        length("x", Width, "0", true),
        length("y", Height, "0", true),
        length("width", Width, "0", false),
        length("height", Height, "0", false),
    ])
    .mixins(&[HREF]);
pub const SWITCH: Interface = interface("SVGSwitchElement").extends("SVGGraphicsElement");
pub const PATH: Interface = interface("SVGPathElement").extends("SVGGeometryElement").members(&[
    Method("getPathData", 0, path::get),
    Method("setPathData", 1, path::set),
    Method("getPathSegmentAtLength", 1, path::segment_at),
]);
pub const RECTANGLE: Interface = interface("SVGRectElement").extends("SVGGeometryElement").members(&[
    length("x", Width, "0", true),
    length("y", Height, "0", true),
    length("width", Width, "0", false),
    length("height", Height, "0", false),
    length("rx", Width, "0", false),
    length("ry", Height, "0", false),
]);
pub const CIRCLE: Interface = interface("SVGCircleElement").extends("SVGGeometryElement").members(&[
    length("cx", Width, "0", true),
    length("cy", Height, "0", true),
    length("r", Both, "0", false),
]);
pub const ELLIPSE: Interface = interface("SVGEllipseElement").extends("SVGGeometryElement").members(&[
    length("cx", Width, "0", true),
    length("cy", Height, "0", true),
    length("rx", Width, "0", false),
    length("ry", Height, "0", false),
]);
pub const LINE: Interface = interface("SVGLineElement").extends("SVGGeometryElement").members(&[
    length("x1", Width, "0", true),
    length("y1", Height, "0", true),
    length("x2", Width, "0", true),
    length("y2", Height, "0", true),
]);
pub const POLYLINE: Interface =
    interface("SVGPolylineElement").extends("SVGGeometryElement").mixins(&[POINTS]);
pub const POLYGON: Interface = interface("SVGPolygonElement").extends("SVGGeometryElement").mixins(&[POINTS]);
pub const TEXT: Interface = interface("SVGTextElement").extends("SVGTextPositioningElement");
pub const TSPAN: Interface = interface("SVGTSpanElement").extends("SVGTextPositioningElement");
pub const TEXT_PATH: Interface = interface("SVGTextPathElement")
    .extends("SVGTextContentElement")
    .members(&[
        Const("TEXTPATH_METHODTYPE_UNKNOWN", 0.0),
        Const("TEXTPATH_METHODTYPE_ALIGN", 1.0),
        Const("TEXTPATH_METHODTYPE_STRETCH", 2.0),
        Const("TEXTPATH_SPACINGTYPE_UNKNOWN", 0.0),
        Const("TEXTPATH_SPACINGTYPE_AUTO", 1.0),
        Const("TEXTPATH_SPACINGTYPE_EXACT", 2.0),
        Const("TEXTPATH_SIDETYPE_UNKNOWN", 0.0),
        Const("TEXTPATH_SIDETYPE_LEFT", 1.0),
        Const("TEXTPATH_SIDETYPE_RIGHT", 2.0),
        length("startOffset", Both, "0", true),
        Animated("method", "method", Kind::Word(&["align", "stretch"], 1)),
        Animated("spacing", "spacing", Kind::Word(&["auto", "exact"], 2)),
        Animated("side", "side", Kind::Word(&["left", "right"], 1)),
    ])
    .mixins(&[HREF]);
pub const IMAGE: Interface = interface("SVGImageElement")
    .extends("SVGGraphicsElement")
    .members(&[
        length("x", Width, "0", true),
        length("y", Height, "0", true),
        length("width", Width, "0", false),
        length("height", Height, "0", false),
        RATIO,
        Reflect(
            "fetchPriority",
            "fetchpriority",
            crate::webidl::Reflect::Enum(&["high", "low", "auto"], "auto", "auto"),
        ),
        CROSS_ORIGIN,
        REFERRER_POLICY,
        Async("decode", 0, crate::html::loads::decode),
    ])
    .mixins(&[HREF]);
pub const FOREIGN_OBJECT: Interface =
    interface("SVGForeignObjectElement").extends("SVGGraphicsElement").members(&[
        length("x", Width, "0", true),
        length("y", Height, "0", true),
        length("width", Width, "0", false),
        length("height", Height, "0", false),
    ]);
pub const MARKER: Interface = interface("SVGMarkerElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_MARKERUNITS_UNKNOWN", 0.0),
        Const("SVG_MARKERUNITS_USERSPACEONUSE", 1.0),
        Const("SVG_MARKERUNITS_STROKEWIDTH", 2.0),
        Const("SVG_MARKER_ORIENT_UNKNOWN", 0.0),
        Const("SVG_MARKER_ORIENT_AUTO", 1.0),
        Const("SVG_MARKER_ORIENT_ANGLE", 2.0),
        Const("SVG_MARKER_ORIENT_AUTO_START_REVERSE", 3.0),
        length("refX", Width, "0", true),
        length("refY", Height, "0", true),
        Animated("markerUnits", "markerUnits", Kind::Word(&["userSpaceOnUse", "strokeWidth"], 2)),
        length("markerWidth", Width, "3", false),
        length("markerHeight", Height, "3", false),
        Animated("orientType", "orient", Kind::Orient),
        Animated("orientAngle", "orient", Kind::Angle),
        Reflect("orient", "orient", Str),
        Method("setOrientToAuto", 0, queries::orient_auto),
        Method("setOrientToAngle", 1, queries::orient_angle),
    ])
    .mixins(&[FIT]);
pub const LINEAR: Interface = interface("SVGLinearGradientElement").extends("SVGGradientElement").members(&[
    length("x1", Width, "0%", true),
    length("y1", Height, "0%", true),
    length("x2", Width, "100%", true),
    length("y2", Height, "0%", true),
]);
pub const RADIAL: Interface = interface("SVGRadialGradientElement").extends("SVGGradientElement").members(&[
    length("cx", Width, "50%", true),
    length("cy", Height, "50%", true),
    length("r", Both, "50%", false),
    length("fx", Width, "50%", true),
    length("fy", Height, "50%", true),
    length("fr", Both, "0%", false),
]);
pub const STOP: Interface =
    interface("SVGStopElement").extends("SVGElement").members(&[Animated("offset", "offset", Kind::Offset)]);
pub const PATTERN: Interface = interface("SVGPatternElement")
    .extends("SVGElement")
    .members(&[
        Animated("patternUnits", "patternUnits", Kind::Word(UNITS, 2)),
        Animated("patternContentUnits", "patternContentUnits", Kind::Word(UNITS, 1)),
        Animated("patternTransform", "patternTransform", Kind::List(ListKind::Transforms)),
        length("x", Width, "0", true),
        length("y", Height, "0", true),
        length("width", Width, "0", false),
        length("height", Height, "0", false),
    ])
    .mixins(&[FIT, HREF]);
pub const VIEW: Interface = interface("SVGViewElement").extends("SVGElement").mixins(&[FIT]);
pub const CLIP_PATH: Interface = interface("SVGClipPathElement").extends("SVGElement").members(&[
    Animated("clipPathUnits", "clipPathUnits", Kind::Word(UNITS, 1)),
    Animated("transform", "transform", Kind::List(ListKind::Transforms)),
]);
pub const MASK: Interface = interface("SVGMaskElement").extends("SVGElement").members(&[
    Animated("maskUnits", "maskUnits", Kind::Word(UNITS, 2)),
    Animated("maskContentUnits", "maskContentUnits", Kind::Word(UNITS, 1)),
    length("x", Width, "-10%", true),
    length("y", Height, "-10%", true),
    length("width", Width, "120%", false),
    length("height", Height, "120%", false),
]);

/// All interfaces of SVG but those of filters, parents first.
pub const ALL: &[&Interface] = &[
    &values::NUMBER,
    &values::LENGTH,
    &values::ANGLE,
    &values::RATIO,
    &values::TRANSFORM,
    &list::NUMBER_LIST,
    &list::LENGTH_LIST,
    &list::POINT_LIST,
    &list::STRING_LIST,
    &list::TRANSFORM_LIST,
    &animated::STRING,
    &animated::BOOLEAN,
    &animated::ENUMERATION,
    &animated::INTEGER,
    &animated::NUMBER,
    &animated::LENGTH,
    &animated::ANGLE,
    &animated::RECT,
    &animated::RATIO,
    &animated::NUMBER_LIST,
    &animated::LENGTH_LIST,
    &animated::TRANSFORM_LIST,
    &UNIT_TYPES,
    &ELEMENT,
    &GRAPHICS,
    &GEOMETRY,
    &SVG,
    &smil::TIME_EVENT,
    &ANIMATION,
    &ANIMATE,
    &SET,
    &ANIMATE_MOTION,
    &ANIMATE_TRANSFORM,
    &MOTION_PATH,
    &A,
    &STYLE,
    &SCRIPT,
    &TEXT_CONTENT,
    &TEXT_POSITIONING,
    &GRADIENT,
    &G,
    &DEFS,
    &DESC,
    &METADATA,
    &TITLE,
    &SYMBOL,
    &USE,
    &SWITCH,
    &PATH,
    &RECTANGLE,
    &CIRCLE,
    &ELLIPSE,
    &LINE,
    &POLYLINE,
    &POLYGON,
    &TEXT,
    &TSPAN,
    &TEXT_PATH,
    &IMAGE,
    &FOREIGN_OBJECT,
    &MARKER,
    &LINEAR,
    &RADIAL,
    &STOP,
    &PATTERN,
    &VIEW,
    &CLIP_PATH,
    &MASK,
];
