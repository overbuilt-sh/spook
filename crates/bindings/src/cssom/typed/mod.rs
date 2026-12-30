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

pub(crate) use numeric::{converted, from_math_expr, new_unit, numeric_of};

use crate::webidl::Cx;
use spook_css::typed::{MAX_COMPONENTS, MAX_TEXT_BYTES};
use spook_js::{JsResult, Value};

/// Apply Web IDL conversion while iterating so that a failing element stops
/// iteration, and check the bound before allocating another slot.
fn sequence<T>(
    cx: &mut Cx,
    index: usize,
    mut convert: impl FnMut(&mut Cx, Value) -> JsResult<T>,
) -> JsResult<Vec<T>> {
    let input = cx.arg(index);
    if !input.is_object() {
        return cx.type_error("Expected a sequence");
    }
    let world = cx.world.clone();
    let mut count = 0;
    cx.vm.convert_sequence(input, |vm, item| {
        if count == MAX_COMPONENTS {
            return vm.throw_range("Too many CSS values");
        }
        count += 1;
        convert(&mut Cx::new(vm, &world), item)
    })
}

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
        let value = keyword.value.borrow();
        if value.len() > MAX_TEXT_BYTES {
            return None;
        }
        let text = crate::cssom::css::escaped(&value);
        return (text.len() <= MAX_TEXT_BYTES).then_some(text);
    }
    if cx.is(value, "CSSUnparsedValue") {
        return value::unparsed_text(cx, value);
    }
    if let Some(numeric) = numeric::numeric_of(cx, value) {
        let text = numeric::numeric_text(cx, &numeric, false);
        return (text.len() <= MAX_TEXT_BYTES).then_some(text);
    }
    if let Some(transform) = cx.state_of::<transform::TransformValue>(value) {
        return transform::transform_value_text(cx, &transform);
    }
    if let Some(color) = cx.state_of::<color::ColorValue>(value) {
        return color::color_text(cx, &color);
    }
    if let Some(color) = cx.state_of::<color::NamedColor>(value) {
        return color::named_text(cx, &color);
    }
    None
}
