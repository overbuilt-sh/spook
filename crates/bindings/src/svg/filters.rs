//! The interfaces of filters: <https://drafts.csswg.org/filter-effects-1/#DOMInterfaces>

use super::Side::{Height, Width};
use super::animated::Kind;
use super::elements::{HREF, RATIO, UNITS, length};
use super::list::ListKind;
use super::queries;
use crate::webidl::Member::{self, Animated, Const, Method};
use crate::webidl::{Interface, interface};

/// <https://drafts.csswg.org/filter-effects-1/#InterfaceSVGFilterPrimitiveStandardAttributes>
const PRIMITIVE: &[Member] = &[
    length("x", Width, "0%", true),
    length("y", Height, "0%", true),
    length("width", Width, "100%", false),
    length("height", Height, "100%", false),
    Animated("result", "result", Kind::Text),
];
const EDGE_MODES: &[&str] = &["duplicate", "wrap", "none"];
const CHANNELS: &[&str] = &["R", "G", "B", "A"];

pub const FILTER: Interface = interface("SVGFilterElement").extends("SVGElement").members(&[
    Animated("filterUnits", "filterUnits", Kind::Word(UNITS, 2)),
    Animated("primitiveUnits", "primitiveUnits", Kind::Word(UNITS, 1)),
    length("x", Width, "-10%", true),
    length("y", Height, "-10%", true),
    length("width", Width, "120%", false),
    length("height", Height, "120%", false),
]);
pub const BLEND: Interface = interface("SVGFEBlendElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_FEBLEND_MODE_UNKNOWN", 0.0),
        Const("SVG_FEBLEND_MODE_NORMAL", 1.0),
        Const("SVG_FEBLEND_MODE_MULTIPLY", 2.0),
        Const("SVG_FEBLEND_MODE_SCREEN", 3.0),
        Const("SVG_FEBLEND_MODE_DARKEN", 4.0),
        Const("SVG_FEBLEND_MODE_LIGHTEN", 5.0),
        Const("SVG_FEBLEND_MODE_OVERLAY", 6.0),
        Const("SVG_FEBLEND_MODE_COLOR_DODGE", 7.0),
        Const("SVG_FEBLEND_MODE_COLOR_BURN", 8.0),
        Const("SVG_FEBLEND_MODE_HARD_LIGHT", 9.0),
        Const("SVG_FEBLEND_MODE_SOFT_LIGHT", 10.0),
        Const("SVG_FEBLEND_MODE_DIFFERENCE", 11.0),
        Const("SVG_FEBLEND_MODE_EXCLUSION", 12.0),
        Const("SVG_FEBLEND_MODE_HUE", 13.0),
        Const("SVG_FEBLEND_MODE_SATURATION", 14.0),
        Const("SVG_FEBLEND_MODE_COLOR", 15.0),
        Const("SVG_FEBLEND_MODE_LUMINOSITY", 16.0),
        Animated("in1", "in", Kind::Text),
        Animated("in2", "in2", Kind::Text),
        Animated(
            "mode",
            "mode",
            Kind::Word(
                &[
                    "normal",
                    "multiply",
                    "screen",
                    "darken",
                    "lighten",
                    "overlay",
                    "color-dodge",
                    "color-burn",
                    "hard-light",
                    "soft-light",
                    "difference",
                    "exclusion",
                    "hue",
                    "saturation",
                    "color",
                    "luminosity",
                ],
                1,
            ),
        ),
    ])
    .mixins(&[PRIMITIVE]);
pub const COLOR_MATRIX: Interface = interface("SVGFEColorMatrixElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_FECOLORMATRIX_TYPE_UNKNOWN", 0.0),
        Const("SVG_FECOLORMATRIX_TYPE_MATRIX", 1.0),
        Const("SVG_FECOLORMATRIX_TYPE_SATURATE", 2.0),
        Const("SVG_FECOLORMATRIX_TYPE_HUEROTATE", 3.0),
        Const("SVG_FECOLORMATRIX_TYPE_LUMINANCETOALPHA", 4.0),
        Animated("in1", "in", Kind::Text),
        Animated("type", "type", Kind::Word(&["matrix", "saturate", "hueRotate", "luminanceToAlpha"], 1)),
        Animated("values", "values", Kind::List(ListKind::Numbers)),
    ])
    .mixins(&[PRIMITIVE]);
pub const COMPONENT_TRANSFER: Interface = interface("SVGFEComponentTransferElement")
    .extends("SVGElement")
    .members(&[Animated("in1", "in", Kind::Text)])
    .mixins(&[PRIMITIVE]);
pub const TRANSFER_FUNCTION: Interface =
    interface("SVGComponentTransferFunctionElement").extends("SVGElement").members(&[
        Const("SVG_FECOMPONENTTRANSFER_TYPE_UNKNOWN", 0.0),
        Const("SVG_FECOMPONENTTRANSFER_TYPE_IDENTITY", 1.0),
        Const("SVG_FECOMPONENTTRANSFER_TYPE_TABLE", 2.0),
        Const("SVG_FECOMPONENTTRANSFER_TYPE_DISCRETE", 3.0),
        Const("SVG_FECOMPONENTTRANSFER_TYPE_LINEAR", 4.0),
        Const("SVG_FECOMPONENTTRANSFER_TYPE_GAMMA", 5.0),
        Animated("type", "type", Kind::Word(&["identity", "table", "discrete", "linear", "gamma"], 1)),
        Animated("tableValues", "tableValues", Kind::List(ListKind::Numbers)),
        Animated("slope", "slope", Kind::Number(1.0)),
        Animated("intercept", "intercept", Kind::Number(0.0)),
        Animated("amplitude", "amplitude", Kind::Number(1.0)),
        Animated("exponent", "exponent", Kind::Number(1.0)),
        Animated("offset", "offset", Kind::Number(0.0)),
    ]);
pub const FUNC_R: Interface = interface("SVGFEFuncRElement").extends("SVGComponentTransferFunctionElement");
pub const FUNC_G: Interface = interface("SVGFEFuncGElement").extends("SVGComponentTransferFunctionElement");
pub const FUNC_B: Interface = interface("SVGFEFuncBElement").extends("SVGComponentTransferFunctionElement");
pub const FUNC_A: Interface = interface("SVGFEFuncAElement").extends("SVGComponentTransferFunctionElement");
pub const COMPOSITE: Interface = interface("SVGFECompositeElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_FECOMPOSITE_OPERATOR_UNKNOWN", 0.0),
        Const("SVG_FECOMPOSITE_OPERATOR_OVER", 1.0),
        Const("SVG_FECOMPOSITE_OPERATOR_IN", 2.0),
        Const("SVG_FECOMPOSITE_OPERATOR_OUT", 3.0),
        Const("SVG_FECOMPOSITE_OPERATOR_ATOP", 4.0),
        Const("SVG_FECOMPOSITE_OPERATOR_XOR", 5.0),
        Const("SVG_FECOMPOSITE_OPERATOR_ARITHMETIC", 6.0),
        Animated("in1", "in", Kind::Text),
        Animated("in2", "in2", Kind::Text),
        Animated("operator", "operator", Kind::Word(&["over", "in", "out", "atop", "xor", "arithmetic"], 1)),
        Animated("k1", "k1", Kind::Number(0.0)),
        Animated("k2", "k2", Kind::Number(0.0)),
        Animated("k3", "k3", Kind::Number(0.0)),
        Animated("k4", "k4", Kind::Number(0.0)),
    ])
    .mixins(&[PRIMITIVE]);
pub const CONVOLVE_MATRIX: Interface = interface("SVGFEConvolveMatrixElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_EDGEMODE_UNKNOWN", 0.0),
        Const("SVG_EDGEMODE_DUPLICATE", 1.0),
        Const("SVG_EDGEMODE_WRAP", 2.0),
        Const("SVG_EDGEMODE_NONE", 3.0),
        Animated("in1", "in", Kind::Text),
        Animated("orderX", "order", Kind::HalfInteger(0, 3)),
        Animated("orderY", "order", Kind::HalfInteger(1, 3)),
        Animated("kernelMatrix", "kernelMatrix", Kind::List(ListKind::Numbers)),
        Animated("divisor", "divisor", Kind::Number(1.0)),
        Animated("bias", "bias", Kind::Number(0.0)),
        Animated("targetX", "targetX", Kind::Integer(0)),
        Animated("targetY", "targetY", Kind::Integer(0)),
        Animated("edgeMode", "edgeMode", Kind::Word(EDGE_MODES, 1)),
        Animated("kernelUnitLengthX", "kernelUnitLength", Kind::Half(0, 0.0)),
        Animated("kernelUnitLengthY", "kernelUnitLength", Kind::Half(1, 0.0)),
        Animated("preserveAlpha", "preserveAlpha", Kind::Bool),
    ])
    .mixins(&[PRIMITIVE]);
pub const DIFFUSE_LIGHTING: Interface = interface("SVGFEDiffuseLightingElement")
    .extends("SVGElement")
    .members(&[
        Animated("in1", "in", Kind::Text),
        Animated("surfaceScale", "surfaceScale", Kind::Number(1.0)),
        Animated("diffuseConstant", "diffuseConstant", Kind::Number(1.0)),
        Animated("kernelUnitLengthX", "kernelUnitLength", Kind::Half(0, 0.0)),
        Animated("kernelUnitLengthY", "kernelUnitLength", Kind::Half(1, 0.0)),
    ])
    .mixins(&[PRIMITIVE]);
pub const DISTANT_LIGHT: Interface = interface("SVGFEDistantLightElement").extends("SVGElement").members(&[
    Animated("azimuth", "azimuth", Kind::Number(0.0)),
    Animated("elevation", "elevation", Kind::Number(0.0)),
]);
pub const POINT_LIGHT: Interface = interface("SVGFEPointLightElement").extends("SVGElement").members(&[
    Animated("x", "x", Kind::Number(0.0)),
    Animated("y", "y", Kind::Number(0.0)),
    Animated("z", "z", Kind::Number(0.0)),
]);
pub const SPOT_LIGHT: Interface = interface("SVGFESpotLightElement").extends("SVGElement").members(&[
    Animated("x", "x", Kind::Number(0.0)),
    Animated("y", "y", Kind::Number(0.0)),
    Animated("z", "z", Kind::Number(0.0)),
    Animated("pointsAtX", "pointsAtX", Kind::Number(0.0)),
    Animated("pointsAtY", "pointsAtY", Kind::Number(0.0)),
    Animated("pointsAtZ", "pointsAtZ", Kind::Number(0.0)),
    Animated("specularExponent", "specularExponent", Kind::Number(1.0)),
    Animated("limitingConeAngle", "limitingConeAngle", Kind::Number(0.0)),
]);
pub const DISPLACEMENT_MAP: Interface = interface("SVGFEDisplacementMapElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_CHANNEL_UNKNOWN", 0.0),
        Const("SVG_CHANNEL_R", 1.0),
        Const("SVG_CHANNEL_G", 2.0),
        Const("SVG_CHANNEL_B", 3.0),
        Const("SVG_CHANNEL_A", 4.0),
        Animated("in1", "in", Kind::Text),
        Animated("in2", "in2", Kind::Text),
        Animated("scale", "scale", Kind::Number(0.0)),
        Animated("xChannelSelector", "xChannelSelector", Kind::Word(CHANNELS, 4)),
        Animated("yChannelSelector", "yChannelSelector", Kind::Word(CHANNELS, 4)),
    ])
    .mixins(&[PRIMITIVE]);
pub const DROP_SHADOW: Interface = interface("SVGFEDropShadowElement")
    .extends("SVGElement")
    .members(&[
        Animated("in1", "in", Kind::Text),
        Animated("dx", "dx", Kind::Number(2.0)),
        Animated("dy", "dy", Kind::Number(2.0)),
        Animated("stdDeviationX", "stdDeviation", Kind::Half(0, 2.0)),
        Animated("stdDeviationY", "stdDeviation", Kind::Half(1, 2.0)),
        Method("setStdDeviation", 2, queries::set_deviation),
    ])
    .mixins(&[PRIMITIVE]);
pub const FLOOD: Interface = interface("SVGFEFloodElement").extends("SVGElement").mixins(&[PRIMITIVE]);
pub const GAUSSIAN_BLUR: Interface = interface("SVGFEGaussianBlurElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_EDGEMODE_UNKNOWN", 0.0),
        Const("SVG_EDGEMODE_DUPLICATE", 1.0),
        Const("SVG_EDGEMODE_WRAP", 2.0),
        Const("SVG_EDGEMODE_NONE", 3.0),
        Animated("in1", "in", Kind::Text),
        Animated("stdDeviationX", "stdDeviation", Kind::Half(0, 0.0)),
        Animated("stdDeviationY", "stdDeviation", Kind::Half(1, 0.0)),
        Animated("edgeMode", "edgeMode", Kind::Word(EDGE_MODES, 3)),
        Method("setStdDeviation", 2, queries::set_deviation),
    ])
    .mixins(&[PRIMITIVE]);
pub const FILTER_IMAGE: Interface = interface("SVGFEImageElement")
    .extends("SVGElement")
    .members(&[RATIO, Animated("crossOrigin", "crossorigin", Kind::Text)])
    .mixins(&[PRIMITIVE, HREF]);
pub const MERGE: Interface = interface("SVGFEMergeElement").extends("SVGElement").mixins(&[PRIMITIVE]);
pub const MERGE_NODE: Interface =
    interface("SVGFEMergeNodeElement").extends("SVGElement").members(&[Animated("in1", "in", Kind::Text)]);
pub const MORPHOLOGY: Interface = interface("SVGFEMorphologyElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_MORPHOLOGY_OPERATOR_UNKNOWN", 0.0),
        Const("SVG_MORPHOLOGY_OPERATOR_ERODE", 1.0),
        Const("SVG_MORPHOLOGY_OPERATOR_DILATE", 2.0),
        Animated("in1", "in", Kind::Text),
        Animated("operator", "operator", Kind::Word(&["erode", "dilate"], 1)),
        Animated("radiusX", "radius", Kind::Half(0, 0.0)),
        Animated("radiusY", "radius", Kind::Half(1, 0.0)),
    ])
    .mixins(&[PRIMITIVE]);
pub const OFFSET: Interface = interface("SVGFEOffsetElement")
    .extends("SVGElement")
    .members(&[
        Animated("in1", "in", Kind::Text),
        Animated("dx", "dx", Kind::Number(0.0)),
        Animated("dy", "dy", Kind::Number(0.0)),
    ])
    .mixins(&[PRIMITIVE]);
pub const SPECULAR_LIGHTING: Interface = interface("SVGFESpecularLightingElement")
    .extends("SVGElement")
    .members(&[
        Animated("in1", "in", Kind::Text),
        Animated("surfaceScale", "surfaceScale", Kind::Number(1.0)),
        Animated("specularConstant", "specularConstant", Kind::Number(1.0)),
        Animated("specularExponent", "specularExponent", Kind::Number(1.0)),
        Animated("kernelUnitLengthX", "kernelUnitLength", Kind::Half(0, 0.0)),
        Animated("kernelUnitLengthY", "kernelUnitLength", Kind::Half(1, 0.0)),
    ])
    .mixins(&[PRIMITIVE]);
pub const TILE: Interface = interface("SVGFETileElement")
    .extends("SVGElement")
    .members(&[Animated("in1", "in", Kind::Text)])
    .mixins(&[PRIMITIVE]);
pub const TURBULENCE: Interface = interface("SVGFETurbulenceElement")
    .extends("SVGElement")
    .members(&[
        Const("SVG_TURBULENCE_TYPE_UNKNOWN", 0.0),
        Const("SVG_TURBULENCE_TYPE_FRACTALNOISE", 1.0),
        Const("SVG_TURBULENCE_TYPE_TURBULENCE", 2.0),
        Const("SVG_STITCHTYPE_UNKNOWN", 0.0),
        Const("SVG_STITCHTYPE_STITCH", 1.0),
        Const("SVG_STITCHTYPE_NOSTITCH", 2.0),
        Animated("baseFrequencyX", "baseFrequency", Kind::Half(0, 0.0)),
        Animated("baseFrequencyY", "baseFrequency", Kind::Half(1, 0.0)),
        Animated("numOctaves", "numOctaves", Kind::Integer(1)),
        Animated("seed", "seed", Kind::Number(0.0)),
        Animated("stitchTiles", "stitchTiles", Kind::Word(&["stitch", "noStitch"], 2)),
        Animated("type", "type", Kind::Word(&["fractalNoise", "turbulence"], 2)),
    ])
    .mixins(&[PRIMITIVE]);

/// All of these, parents first.
pub const ALL: &[&Interface] = &[
    &FILTER,
    &BLEND,
    &COLOR_MATRIX,
    &COMPONENT_TRANSFER,
    &TRANSFER_FUNCTION,
    &FUNC_R,
    &FUNC_G,
    &FUNC_B,
    &FUNC_A,
    &COMPOSITE,
    &CONVOLVE_MATRIX,
    &DIFFUSE_LIGHTING,
    &DISTANT_LIGHT,
    &POINT_LIGHT,
    &SPOT_LIGHT,
    &DISPLACEMENT_MAP,
    &DROP_SHADOW,
    &FLOOD,
    &GAUSSIAN_BLUR,
    &FILTER_IMAGE,
    &MERGE,
    &MERGE_NODE,
    &MORPHOLOGY,
    &OFFSET,
    &SPECULAR_LIGHTING,
    &TILE,
    &TURBULENCE,
];
