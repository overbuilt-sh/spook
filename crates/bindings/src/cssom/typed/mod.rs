//! CSS Typed OM: <https://drafts.css-houdini.org/css-typed-om-1/>

mod color;
mod map;
mod numeric;
mod transform;
mod value;

pub use color::{CSSCOLOR, CSSCOLOR_VALUE, CSSHSL, CSSHWB, CSSLAB, CSSLCH, CSSOKLAB, CSSOKLCH, CSSRGB};
pub use map::{
    STYLE_PROPERTY_MAP, STYLE_PROPERTY_MAP_READ_ONLY, computed_style_map, inline_style_map, rule_style_map,
};
pub use numeric::{
    CSSMATH_CLAMP, CSSMATH_INVERT, CSSMATH_MAX, CSSMATH_MIN, CSSMATH_NEGATE, CSSMATH_PRODUCT, CSSMATH_SUM,
    CSSMATH_VALUE, CSSNUMERIC_ARRAY, CSSNUMERIC_VALUE, CSSUNIT_VALUE, install_factories,
};
pub use transform::{
    CSSMATRIX_COMPONENT, CSSPERSPECTIVE, CSSROTATE, CSSSCALE, CSSSKEW, CSSSKEW_X, CSSSKEW_Y,
    CSSTRANSFORM_COMPONENT, CSSTRANSFORM_VALUE, CSSTRANSLATE,
};
pub use value::{
    CSS_STYLE_VALUE, CSSIMAGE_VALUE, CSSKEYWORD_VALUE, CSSUNPARSED_VALUE, CSSVARIABLE_REFERENCE_VALUE,
};

use crate::webidl::Cx;
use spook_js::Value;

/// The parsed value text and associated property of a plain CSSStyleValue.
pub(crate) fn opaque_property(cx: &Cx, value: Value) -> Option<String> {
    cx.state_of::<value::Opaque>(value).and_then(|state| state.property.clone())
}

/// Serializes any CSSStyleValue object.
pub(crate) fn style_value_text(cx: &Cx, value: Value) -> Option<String> {
    if let Some(opaque) = cx.state_of::<value::Opaque>(value) {
        return Some(opaque.text.clone());
    }
    if let Some(image) = cx.state_of::<value::ImageValue>(value) {
        return Some(image.text.clone());
    }
    if let Some(keyword) = cx.state_of::<value::KeywordValue>(value) {
        return Some(crate::cssom::css::escaped(&keyword.value.borrow()));
    }
    if let Some(unparsed) = cx.state_of::<value::UnparsedValue>(value) {
        return Some(value::unparsed_text(cx, &unparsed));
    }
    if let Some(variable) = cx.state_of::<value::VariableReference>(value) {
        return Some(value::variable_text(cx, &variable));
    }
    if let Some(numeric) = numeric::numeric_of(cx, value) {
        return Some(numeric::numeric_text(cx, &numeric, false));
    }
    if let Some(transform) = cx.state_of::<transform::TransformValue>(value) {
        return Some(transform::transform_value_text(cx, &transform));
    }
    if let Some(color) = cx.state_of::<color::ColorValue>(value) {
        return Some(color::color_text(cx, &color));
    }
    None
}
