//! CSSColorValue and the color function classes:
//! <https://drafts.css-houdini.org/css-typed-om-1/#csscolorvalue>

use super::numeric;
use super::style_value_text;
use super::value::{KeywordValue, new_keyword};
use crate::webidl::Member::{Attr, InWindows, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::{ColorChannel, ColorExpr, NumericType, parse_color};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ColorTag {
    Rgb,
    Hsl,
    Hwb,
    Lab,
    Lch,
    OkLab,
    OkLch,
}

impl ColorTag {
    fn interface(self) -> &'static str {
        match self {
            Self::Rgb => "CSSRGB",
            Self::Hsl => "CSSHSL",
            Self::Hwb => "CSSHWB",
            Self::Lab => "CSSLab",
            Self::Lch => "CSSLCH",
            Self::OkLab => "CSSOKLab",
            Self::OkLch => "CSSOKLCH",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Rgb => "rgb",
            Self::Hsl => "hsl",
            Self::Hwb => "hwb",
            Self::Lab => "lab",
            Self::Lch => "lch",
            Self::OkLab => "oklab",
            Self::OkLch => "oklch",
        }
    }
}

pub struct ColorValue {
    pub tag: ColorTag,
    pub channels: [Cell<Value>; 4],
}

pub struct NamedColor {
    pub color_space: Cell<Value>,
    pub channels: RefCell<Vec<Value>>,
    pub alpha: Cell<Value>,
}

impl State for NamedColor {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.color_space.get());
        let channels = self.channels.borrow();
        tracer.add_bytes(channels.capacity() * size_of::<Value>());
        for channel in channels.iter() {
            tracer.value(*channel);
        }
        tracer.value(self.alpha.get());
    }
}

impl State for ColorValue {
    fn trace(&self, tracer: &mut Tracer) {
        for channel in &self.channels {
            tracer.value(channel.get());
        }
    }
}

#[derive(Clone, Copy)]
enum Role {
    RgbComp,
    Percent,
    Number,
    Angle,
    /// The IDL type is CSSNumericValue, so a double is a TypeError.
    NumericAngle,
}

fn is_none(cx: &Cx, value: Value) -> bool {
    cx.state_of::<KeywordValue>(value).is_some_and(|state| state.value.borrow().eq_ignore_ascii_case("none"))
}

fn keyword_of(cx: &mut Cx, value: Value) -> JsResult<Value> {
    if value.is_object() && cx.is(value, "CSSKeywordValue") {
        return Ok(value);
    }
    let text = cx.text(value)?;
    new_keyword(cx, &text)
}

fn numeric_type(cx: &Cx, value: Value) -> Option<NumericType> {
    let numeric = numeric::numeric_of(cx, value)?;
    numeric::numeric_type(cx, &numeric)
}

fn accept_keyword(cx: &mut Cx, value: Value) -> JsResult<Value> {
    if is_none(cx, value) { Ok(value) } else { cx.throw("SyntaxError", "The keyword is not none") }
}

fn rectify(cx: &mut Cx, value: Value, role: Role) -> JsResult<Value> {
    if matches!(role, Role::NumericAngle) && !(value.is_object() && cx.is(value, "CSSNumericValue")) {
        return cx.type_error("The hue is not a CSSNumericValue");
    }
    if value.is_object() && cx.is(value, "CSSNumericValue") {
        let Some(kind) = numeric_type(cx, value) else {
            return cx.type_error("Illegal invocation");
        };
        let ok = match role {
            Role::RgbComp => kind.matches_number() || kind.matches_percentage(),
            Role::Percent => kind.matches_percentage(),
            Role::Number => kind.matches_number(),
            Role::Angle | Role::NumericAngle => kind.matches_angle(),
        };
        if !ok {
            return cx.throw("SyntaxError", "The channel has the wrong type");
        }
        return Ok(value);
    }
    if value.is_object() && cx.is(value, "CSSKeywordValue") {
        return accept_keyword(cx, value);
    }
    if let Some(number) = value.as_number() {
        if !number.is_finite() {
            return cx.type_error("Not a finite number");
        }
        return match role {
            Role::RgbComp | Role::Percent => numeric::new_unit(cx, number * 100.0, "percent"),
            Role::Number => numeric::new_unit(cx, number, "number"),
            Role::Angle | Role::NumericAngle => numeric::new_unit(cx, number, "deg"),
        };
    }
    let keyword = keyword_of(cx, value)?;
    accept_keyword(cx, keyword)
}

fn state(cx: &mut Cx, tag: ColorTag) -> JsResult<Rc<ColorValue>> {
    let state = cx.state::<ColorValue>()?;
    if state.tag != tag {
        return cx.type_error("Illegal invocation");
    }
    Ok(state)
}

macro_rules! channel {
    ($get:ident, $set:ident, $tag:expr, $index:expr, $role:expr) => {
        fn $get(cx: &mut Cx) -> JsResult {
            Ok(state(cx, $tag)?.channels[$index].get())
        }
        fn $set(cx: &mut Cx) -> JsResult {
            let arg = cx.arg(0);
            let value = rectify(cx, arg, $role)?;
            state(cx, $tag)?.channels[$index].set(value);
            Ok(Value::Undefined)
        }
    };
}

channel!(get_rgb_r, set_rgb_r, ColorTag::Rgb, 0, Role::RgbComp);
channel!(get_rgb_g, set_rgb_g, ColorTag::Rgb, 1, Role::RgbComp);
channel!(get_rgb_b, set_rgb_b, ColorTag::Rgb, 2, Role::RgbComp);
channel!(get_rgb_alpha, set_rgb_alpha, ColorTag::Rgb, 3, Role::Percent);

channel!(get_hsl_h, set_hsl_h, ColorTag::Hsl, 0, Role::Angle);
channel!(get_hsl_s, set_hsl_s, ColorTag::Hsl, 1, Role::Percent);
channel!(get_hsl_l, set_hsl_l, ColorTag::Hsl, 2, Role::Percent);
channel!(get_hsl_alpha, set_hsl_alpha, ColorTag::Hsl, 3, Role::Percent);

channel!(get_hwb_h, set_hwb_h, ColorTag::Hwb, 0, Role::NumericAngle);
channel!(get_hwb_w, set_hwb_w, ColorTag::Hwb, 1, Role::Percent);
channel!(get_hwb_b, set_hwb_b, ColorTag::Hwb, 2, Role::Percent);
channel!(get_hwb_alpha, set_hwb_alpha, ColorTag::Hwb, 3, Role::Percent);

channel!(get_lab_l, set_lab_l, ColorTag::Lab, 0, Role::Percent);
channel!(get_lab_a, set_lab_a, ColorTag::Lab, 1, Role::Number);
channel!(get_lab_b, set_lab_b, ColorTag::Lab, 2, Role::Number);
channel!(get_lab_alpha, set_lab_alpha, ColorTag::Lab, 3, Role::Percent);

channel!(get_lch_l, set_lch_l, ColorTag::Lch, 0, Role::Percent);
channel!(get_lch_c, set_lch_c, ColorTag::Lch, 1, Role::Percent);
channel!(get_lch_h, set_lch_h, ColorTag::Lch, 2, Role::Angle);
channel!(get_lch_alpha, set_lch_alpha, ColorTag::Lch, 3, Role::Percent);

channel!(get_oklab_l, set_oklab_l, ColorTag::OkLab, 0, Role::Percent);
channel!(get_oklab_a, set_oklab_a, ColorTag::OkLab, 1, Role::Number);
channel!(get_oklab_b, set_oklab_b, ColorTag::OkLab, 2, Role::Number);
channel!(get_oklab_alpha, set_oklab_alpha, ColorTag::OkLab, 3, Role::Percent);

channel!(get_oklch_l, set_oklch_l, ColorTag::OkLch, 0, Role::Percent);
channel!(get_oklch_c, set_oklch_c, ColorTag::OkLch, 1, Role::Percent);
channel!(get_oklch_h, set_oklch_h, ColorTag::OkLch, 2, Role::Angle);
channel!(get_oklch_alpha, set_oklch_alpha, ColorTag::OkLch, 3, Role::Percent);

fn construct(cx: &mut Cx, tag: ColorTag, roles: [Role; 4]) -> JsResult {
    let mut channels = [Value::Undefined; 4];
    for (index, role) in roles.iter().enumerate() {
        if index == 3 && (!cx.has(3) || cx.arg(3).is_undefined()) {
            channels[3] = numeric::new_unit(cx, 100.0, "percent")?;
            continue;
        }
        let arg = cx.arg(index);
        channels[index] = rectify(cx, arg, *role)?;
    }
    cx.construct(ColorValue { tag, channels: channels.map(Cell::new) })
}

macro_rules! constructor {
    ($name:ident, $tag:expr, $roles:expr) => {
        fn $name(cx: &mut Cx) -> JsResult {
            construct(cx, $tag, $roles)
        }
    };
}

constructor!(rgb_construct, ColorTag::Rgb, [Role::RgbComp, Role::RgbComp, Role::RgbComp, Role::Percent]);
constructor!(hsl_construct, ColorTag::Hsl, [Role::Angle, Role::Percent, Role::Percent, Role::Percent]);
constructor!(hwb_construct, ColorTag::Hwb, [Role::NumericAngle, Role::Percent, Role::Percent, Role::Percent]);
constructor!(lab_construct, ColorTag::Lab, [Role::Percent, Role::Number, Role::Number, Role::Percent]);
constructor!(lch_construct, ColorTag::Lch, [Role::Percent, Role::Percent, Role::Angle, Role::Percent]);
constructor!(oklab_construct, ColorTag::OkLab, [Role::Percent, Role::Number, Role::Number, Role::Percent]);
constructor!(oklch_construct, ColorTag::OkLch, [Role::Percent, Role::Percent, Role::Angle, Role::Percent]);

pub const CSSCOLOR_VALUE: Interface = interface("CSSColorValue")
    .everywhere()
    .extends("CSSStyleValue")
    .members(&[InWindows(&Static("parse", 1, color_parse))]);

pub const CSSRGB: Interface =
    interface("CSSRGB").everywhere().extends("CSSColorValue").constructor(3, rgb_construct).members(&[
        Attr("r", get_rgb_r, set_rgb_r),
        Attr("g", get_rgb_g, set_rgb_g),
        Attr("b", get_rgb_b, set_rgb_b),
        Attr("alpha", get_rgb_alpha, set_rgb_alpha),
    ]);

pub const CSSHSL: Interface =
    interface("CSSHSL").everywhere().extends("CSSColorValue").constructor(3, hsl_construct).members(&[
        Attr("h", get_hsl_h, set_hsl_h),
        Attr("s", get_hsl_s, set_hsl_s),
        Attr("l", get_hsl_l, set_hsl_l),
        Attr("alpha", get_hsl_alpha, set_hsl_alpha),
    ]);

pub const CSSHWB: Interface =
    interface("CSSHWB").everywhere().extends("CSSColorValue").constructor(3, hwb_construct).members(&[
        Attr("h", get_hwb_h, set_hwb_h),
        Attr("w", get_hwb_w, set_hwb_w),
        Attr("b", get_hwb_b, set_hwb_b),
        Attr("alpha", get_hwb_alpha, set_hwb_alpha),
    ]);

pub const CSSLAB: Interface =
    interface("CSSLab").everywhere().extends("CSSColorValue").constructor(3, lab_construct).members(&[
        Attr("l", get_lab_l, set_lab_l),
        Attr("a", get_lab_a, set_lab_a),
        Attr("b", get_lab_b, set_lab_b),
        Attr("alpha", get_lab_alpha, set_lab_alpha),
    ]);

pub const CSSLCH: Interface =
    interface("CSSLCH").everywhere().extends("CSSColorValue").constructor(3, lch_construct).members(&[
        Attr("l", get_lch_l, set_lch_l),
        Attr("c", get_lch_c, set_lch_c),
        Attr("h", get_lch_h, set_lch_h),
        Attr("alpha", get_lch_alpha, set_lch_alpha),
    ]);

pub const CSSOKLAB: Interface =
    interface("CSSOKLab").everywhere().extends("CSSColorValue").constructor(3, oklab_construct).members(&[
        Attr("l", get_oklab_l, set_oklab_l),
        Attr("a", get_oklab_a, set_oklab_a),
        Attr("b", get_oklab_b, set_oklab_b),
        Attr("alpha", get_oklab_alpha, set_oklab_alpha),
    ]);

pub const CSSOKLCH: Interface =
    interface("CSSOKLCH").everywhere().extends("CSSColorValue").constructor(3, oklch_construct).members(&[
        Attr("l", get_oklch_l, set_oklch_l),
        Attr("c", get_oklch_c, set_oklch_c),
        Attr("h", get_oklch_h, set_oklch_h),
        Attr("alpha", get_oklch_alpha, set_oklch_alpha),
    ]);

fn named_channels(cx: &mut Cx, index: usize) -> JsResult<Vec<Value>> {
    let channels = super::sequence(cx, index, |cx, item| rectify(cx, item, Role::RgbComp))?;
    cx.vm.add_external_bytes(channels.capacity() * size_of::<Value>());
    Ok(channels)
}

fn named_construct(cx: &mut Cx) -> JsResult {
    let color_space = keyword_of(cx, cx.arg(0))?;
    let channels = named_channels(cx, 1)?;
    let alpha = if cx.has(2) {
        let arg = cx.arg(2);
        rectify(cx, arg, Role::Percent)?
    } else {
        numeric::new_unit(cx, 100.0, "percent")?
    };
    cx.construct(NamedColor {
        color_space: Cell::new(color_space),
        channels: RefCell::new(channels),
        alpha: Cell::new(alpha),
    })
}

fn named_space_get(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<NamedColor>()?.color_space.get())
}

fn named_space_set(cx: &mut Cx) -> JsResult {
    let arg = cx.arg(0);
    let value = keyword_of(cx, arg)?;
    cx.state::<NamedColor>()?.color_space.set(value);
    Ok(Value::Undefined)
}

fn named_channels_get(cx: &mut Cx) -> JsResult {
    let channels = cx.state::<NamedColor>()?.channels.borrow().clone();
    Ok(cx.vm.new_array(channels).into())
}

fn named_channels_set(cx: &mut Cx) -> JsResult {
    let channels = named_channels(cx, 0)?;
    cx.state::<NamedColor>()?.channels.replace(channels);
    Ok(Value::Undefined)
}

fn named_alpha_get(cx: &mut Cx) -> JsResult {
    Ok(cx.state::<NamedColor>()?.alpha.get())
}

fn named_alpha_set(cx: &mut Cx) -> JsResult {
    let arg = cx.arg(0);
    let value = rectify(cx, arg, Role::Percent)?;
    cx.state::<NamedColor>()?.alpha.set(value);
    Ok(Value::Undefined)
}

pub const CSSCOLOR: Interface =
    interface("CSSColor").everywhere().extends("CSSColorValue").constructor(2, named_construct).members(&[
        Attr("colorSpace", named_space_get, named_space_set),
        Attr("channels", named_channels_get, named_channels_set),
        Attr("alpha", named_alpha_get, named_alpha_set),
    ]);

fn expression_channel(cx: &mut Cx, channel: &ColorChannel) -> JsResult<Value> {
    match channel {
        ColorChannel::Number(value) => numeric::new_unit(cx, *value, "number"),
        ColorChannel::Percent(value) => numeric::new_unit(cx, *value, "percent"),
        ColorChannel::Angle(value, unit) => numeric::new_unit(cx, *value, unit),
        ColorChannel::None => new_keyword(cx, "none"),
    }
}

fn color_parse(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    let Some(expression) = parse_color(&text) else {
        return cx.throw("SyntaxError", "Not a color");
    };
    let (tag, parts): (ColorTag, [&ColorChannel; 4]) = match &expression {
        ColorExpr::Rgb { r, g, b, alpha } => (ColorTag::Rgb, [r, g, b, alpha]),
        ColorExpr::Hsl { h, s, l, alpha } => (ColorTag::Hsl, [h, s, l, alpha]),
        ColorExpr::Hwb { h, w, b, alpha } => (ColorTag::Hwb, [h, w, b, alpha]),
        ColorExpr::Lab { l, a, b, alpha } => (ColorTag::Lab, [l, a, b, alpha]),
        ColorExpr::Lch { l, c, h, alpha } => (ColorTag::Lch, [l, c, h, alpha]),
        ColorExpr::OkLab { l, a, b, alpha } => (ColorTag::OkLab, [l, a, b, alpha]),
        ColorExpr::OkLch { l, c, h, alpha } => (ColorTag::OkLch, [l, c, h, alpha]),
        ColorExpr::Color { space, channels, alpha } => {
            let color_space = new_keyword(cx, space)?;
            let channels = channels
                .iter()
                .map(|channel| expression_channel(cx, channel))
                .collect::<JsResult<Vec<_>>>()?;
            let alpha = expression_channel(cx, alpha)?;
            cx.vm.add_external_bytes(channels.capacity() * size_of::<Value>());
            return cx.create(
                "CSSColor",
                NamedColor {
                    color_space: Cell::new(color_space),
                    channels: RefCell::new(channels),
                    alpha: Cell::new(alpha),
                },
            );
        }
        ColorExpr::Keyword(name) => return new_keyword(cx, name),
    };
    let mut channels = [Value::Undefined; 4];
    for (index, part) in parts.iter().enumerate() {
        channels[index] = expression_channel(cx, part)?;
    }
    cx.create(tag.interface(), ColorValue { tag, channels: channels.map(Cell::new) })
}

fn alpha_is_full(cx: &Cx, value: Value) -> bool {
    if let Some(numeric::Numeric::Unit(unit)) = numeric::numeric_of(cx, value)
        && unit.unit == "percent"
    {
        return unit.value.get() == 100.0;
    }
    false
}

pub(super) fn named_text(cx: &Cx, color: &NamedColor) -> Option<String> {
    let space = style_value_text(cx, color.color_space.get())?;
    let mut text = format!("color({space}");
    for channel in color.channels.borrow().iter() {
        text.push(' ');
        text.push_str(&style_value_text(cx, *channel)?);
        if text.len() > super::MAX_TEXT_BYTES {
            return None;
        }
    }
    let alpha = color.alpha.get();
    if !alpha_is_full(cx, alpha) {
        text.push_str(" / ");
        text.push_str(&style_value_text(cx, alpha)?);
    }
    text.push(')');
    (text.len() <= super::MAX_TEXT_BYTES).then_some(text)
}

pub(super) fn color_text(cx: &Cx, color: &ColorValue) -> Option<String> {
    let name = color.tag.name();
    let [a, b, c, alpha] = color.channels.each_ref().map(Cell::get);
    let full = alpha_is_full(cx, alpha);
    // Comma syntax cannot represent missing channels, mixed RGB units, or
    // unitless saturation/lightness. Preserve those with modern syntax.
    let percent = |value| numeric_type(cx, value).is_some_and(|kind| kind.matches_percentage());
    let legacy = ![a, b, c, alpha].into_iter().any(|value| is_none(cx, value))
        && match color.tag {
            ColorTag::Rgb => percent(a) == percent(b) && percent(a) == percent(c),
            ColorTag::Hsl => percent(b) && percent(c),
            _ => false,
        };
    let mut text = name.to_owned();
    if legacy && !full {
        text.push('a');
    }
    text.push('(');
    for (index, channel) in [a, b, c].into_iter().enumerate() {
        if index != 0 {
            text.push_str(if legacy { ", " } else { " " });
        }
        text.push_str(&style_value_text(cx, channel)?);
        if text.len() > super::MAX_TEXT_BYTES {
            return None;
        }
    }
    if !full {
        text.push_str(if legacy { ", " } else { " / " });
        text.push_str(&style_value_text(cx, alpha)?);
    }
    text.push(')');
    (text.len() <= super::MAX_TEXT_BYTES).then_some(text)
}
