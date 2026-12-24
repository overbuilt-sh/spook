//! Members that show an attribute, with and without what animates it:
//! <https://svgwg.org/svg2-draft/types.html#DOMInterfacesForReflectingSVGAttributes>

use super::list::{self, ListKind};
use super::values::{self, pair, plain};
use super::{Data, Home, Side, float, make, smil};
use crate::dom::mutation;
use crate::embedder::Rect;
use crate::html::trusted_types::{self, Kind::ScriptUrl};
use crate::webidl::Member::{Attr, Get};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::svg::numbers;
use spook_dom::{Attribute, Element, Namespace, NodeId};
use spook_js::{JsResult, Tracer, Value};

/// The type of an attribute.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Text,
    /// `href`, which has an older name too.
    Href,
    Bool,
    Number(f32),
    /// One of the two numbers of an attribute.
    Half(usize, f32),
    Integer(i32),
    HalfInteger(usize, i32),
    /// A number or a percentage.
    Offset,
    /// Words whose numbers start at 1, and the number of the first value.
    Word(&'static [&'static str], u16),
    /// The type of the `orient` attribute.
    Orient,
    Length {
        side: Side,
        initial: &'static str,
        /// Whether it can be negative.
        signed: bool,
    },
    Angle,
    Rect,
    Ratio,
    List(ListKind),
}

impl Kind {
    pub fn side(self) -> Side {
        match self {
            Self::Length { side, .. } => side,
            Self::List(list) => list.side(),
            _ => Side::Both,
        }
    }

    fn interface(self) -> &'static str {
        match self {
            Self::Text | Self::Href => "SVGAnimatedString",
            Self::Bool => "SVGAnimatedBoolean",
            Self::Number(_) | Self::Half(..) | Self::Offset => "SVGAnimatedNumber",
            Self::Integer(_) | Self::HalfInteger(..) => "SVGAnimatedInteger",
            Self::Word(..) | Self::Orient => "SVGAnimatedEnumeration",
            Self::Length { .. } => "SVGAnimatedLength",
            Self::Angle => "SVGAnimatedAngle",
            Self::Rect => "SVGAnimatedRect",
            Self::Ratio => "SVGAnimatedPreserveAspectRatio",
            Self::List(ListKind::Numbers) => "SVGAnimatedNumberList",
            Self::List(ListKind::Transforms) => "SVGAnimatedTransformList",
            Self::List(_) => "SVGAnimatedLengthList",
        }
    }
}

pub struct Animated {
    pub element: Value,
    pub kind: Kind,
    attribute: &'static str,
}

impl State for Animated {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
    }
}

/// What an attribute says, or what something that animates it says.
pub fn attribute_text(cx: &Cx, element: NodeId, attribute: &str, animated: bool) -> Option<String> {
    if animated {
        smil::refresh(&cx.world);
        let document = cx.world.document.borrow();
        let animated = document.element(element).filter(|element| element.animated().is_some());
        if let Some(element) = animated {
            return element.shown_attr(attribute).map(str::to_owned);
        }
    }
    mutation::attr(cx, element, attribute)
}

/// The member of an element that shows an attribute.
pub fn member(cx: &mut Cx, name: &'static str, attribute: &'static str, kind: Kind) -> JsResult {
    cx.cached(name, |cx| cx.create(kind.interface(), Animated { element: cx.this, kind, attribute }))
}

const ORIENTATIONS: [&str; 3] = ["auto", "0", "auto-start-reverse"];
pub const XLINK: &str = "http://www.w3.org/1999/xlink";

/// What an element refers to. SVG had another name for `href`.
pub fn address(cx: &Cx, element: NodeId) -> Option<String> {
    mutation::attribute(cx, element, None, "href").or_else(|| old_address(cx, element))
}

fn old_address(cx: &Cx, element: NodeId) -> Option<String> {
    let is_svg = {
        let document = cx.world.document.borrow();
        document.element(element).is_some_and(|e| e.namespace == Namespace::Svg)
    };
    is_svg.then(|| mutation::attribute(cx, element, Some(XLINK), "href")).flatten()
}

pub fn set_address(cx: &mut Cx, element: NodeId, address: &str) {
    if mutation::attribute(cx, element, None, "href").is_none() && old_address(cx, element).is_some() {
        let mut attribute = Attribute::new("href", address);
        attribute.namespace = Some(XLINK.into());
        mutation::set_attribute(cx, element, attribute);
    } else {
        mutation::set_attr(cx, element, "href", address);
    }
}

fn is_substituted(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("var(") || text.contains("env(")
}

impl Animated {
    fn text(&self, cx: &Cx, fixed: bool) -> Option<String> {
        let element = cx.node_of(self.element)?;
        if matches!(self.kind, Kind::Href) {
            let is_animated = |e: &Element| e.animated().is_some_and(|animated| animated.has("href"));
            if !fixed || !cx.world.document.borrow().element(element).is_some_and(is_animated) {
                return address(cx, element);
            }
        }
        attribute_text(cx, element, self.attribute, fixed)
    }

    /// What the attribute as a whole says, for those that are an object.
    pub fn data(&self, cx: &Cx, fixed: bool) -> Data {
        let text = self.text(cx, fixed);
        let text = text.as_deref();
        match self.kind {
            // Its value comes from the style.
            Kind::Length { .. } if text.is_some_and(is_substituted) => {
                Data::Unknown(text.unwrap_or_default().trim().into())
            }
            Kind::Length { initial, signed, .. } => text
                .and_then(values::length)
                .filter(|data| signed || matches!(data, Data::Length(number, _) if *number >= 0.0))
                .or_else(|| values::length(initial))
                .unwrap_or(Data::Length(0.0, 0)),
            Kind::Angle => text.and_then(values::angle).unwrap_or(Data::Angle(0.0, 0)),
            Kind::Rect => {
                let sides = text.and_then(numbers).and_then(|n| <[f32; 4]>::try_from(n).ok());
                let sides = sides.filter(|sides| sides[2] >= 0.0 && sides[3] >= 0.0);
                let [x, y, width, height] = sides.unwrap_or_default().map(f64::from);
                Data::Rect(Rect { x, y, width, height })
            }
            _ => values::ratio(text),
        }
    }

    pub fn save(&self, cx: &mut Cx, text: &str) {
        let Some(element) = cx.node_of(self.element) else { return };
        match self.kind {
            Kind::Href => set_address(cx, element, text),
            _ => mutation::set_attr(cx, element, self.attribute, text),
        }
    }

    /// Both numbers of an attribute that can have one or two.
    fn halves(&self, cx: &Cx, fixed: bool, initial: f32) -> [f32; 2] {
        self.text(cx, fixed).as_deref().and_then(pair).unwrap_or([initial; 2])
    }

    fn whole_halves(&self, cx: &Cx, fixed: bool, initial: i32) -> [i32; 2] {
        let halves = self.text(cx, fixed).as_deref().and_then(pair);
        let halves = halves.filter(|halves| halves.iter().all(|half| half.fract() == 0.0));
        halves.map_or([initial; 2], |halves| halves.map(|half| half as i32))
    }

    fn get(&self, cx: &mut Cx, fixed: bool) -> JsResult {
        let text = |cx: &Cx| self.text(cx, fixed);
        let number = |text: String| match numbers(&text)?[..] {
            [number] if number.is_finite() => Some(number),
            _ => None,
        };
        Ok(match self.kind {
            Kind::Text | Kind::Href => {
                let text = text(cx).unwrap_or_default();
                return cx.new_string(&text);
            }
            Kind::Bool => (text(cx).as_deref() == Some("true")).into(),
            Kind::Number(initial) => f64::from(text(cx).and_then(number).unwrap_or(initial)).into(),
            Kind::Half(half, initial) => f64::from(self.halves(cx, fixed, initial)[half]).into(),
            Kind::Integer(initial) => {
                let number = text(cx).and_then(number).filter(|number| number.fract() == 0.0);
                f64::from(number.map_or(initial, |number| number as i32)).into()
            }
            Kind::HalfInteger(half, initial) => f64::from(self.whole_halves(cx, fixed, initial)[half]).into(),
            Kind::Offset => {
                let text = text(cx).unwrap_or_default();
                let number = match text.trim_ascii().strip_suffix('%') {
                    Some(rest) if rest.trim_ascii_end() != rest => None,
                    Some(rest) => number(rest.to_owned()).map(|number| number / 100.0),
                    None => number(text),
                };
                f64::from(number.unwrap_or(0.0)).into()
            }
            Kind::Word(words, initial) => {
                let text = text(cx);
                let index = words.iter().position(|word| text.as_deref() == Some(word));
                f64::from(index.map_or(initial, |index| index as u16 + 1)).into()
            }
            Kind::Orient => match text(cx).as_deref().map(str::trim) {
                Some("auto") => 1.0,
                Some("auto-start-reverse") => 3.0,
                _ => 2.0,
            }
            .into(),
            Kind::Length { .. } | Kind::Angle | Kind::Rect | Kind::Ratio => {
                return cx.cached(if fixed { "animVal" } else { "baseVal" }, |cx| {
                    let data = self.data(cx, fixed);
                    make(cx, data, Home { owner: cx.this, fixed })
                });
            }
            Kind::List(kind) => {
                return cx.cached(if fixed { "animVal" } else { "baseVal" }, |cx| {
                    list::create(cx, self.element, self.attribute, kind, fixed)
                });
            }
        })
    }

    /// Changes one of two numbers.
    fn set_half<T: PartialEq + Copy>(
        &self,
        cx: &mut Cx,
        mut halves: [T; 2],
        half: usize,
        value: T,
        write: impl Fn(T) -> String,
    ) {
        halves[half] = value;
        self.save(cx, &halves.map(write).join(" "));
    }

    fn set(&self, cx: &mut Cx) -> JsResult {
        match self.kind {
            Kind::Href => {
                let node = cx.node_of(self.element);
                let is_script = {
                    let document = cx.world.document.borrow();
                    node.and_then(|node| document.element(node)).is_some_and(|e| e.name == "script")
                };
                let text = match is_script {
                    true => trusted_types::argument(cx, node, ScriptUrl, 0, "SVGScriptElement href")?,
                    false => cx.string(0)?,
                };
                self.save(cx, &text);
            }
            Kind::Text => {
                let text = cx.string(0)?;
                self.save(cx, &text);
            }
            Kind::Bool => {
                let value = cx.bool(0);
                self.save(cx, if value { "true" } else { "false" });
            }
            Kind::Number(_) | Kind::Offset => {
                let number = float(cx, 0)?;
                self.save(cx, &plain(number));
            }
            Kind::Half(half, initial) => {
                let number = float(cx, 0)?;
                self.set_half(cx, self.halves(cx, false, initial), half, number, plain);
            }
            Kind::Integer(_) => {
                let number = cx.long(0)?;
                self.save(cx, &number.to_string());
            }
            Kind::HalfInteger(half, initial) => {
                let number = cx.long(0)?;
                let halves = self.whole_halves(cx, false, initial);
                self.set_half(cx, halves, half, number, |number| number.to_string());
            }
            Kind::Word(..) | Kind::Orient => {
                let words = if let Kind::Word(words, _) = self.kind { words } else { &ORIENTATIONS };
                let index = usize::from(cx.vm.to_uint32(cx.arg(0))? as u16);
                match index.checked_sub(1).and_then(|index| words.get(index)) {
                    Some(word) => self.save(cx, word),
                    None => return cx.type_error("There is no such value"),
                }
            }
            // These have no setter.
            Kind::Length { .. } | Kind::Angle | Kind::Rect | Kind::Ratio | Kind::List(_) => {}
        }
        Ok(Value::Undefined)
    }
}

fn base(cx: &mut Cx) -> JsResult {
    cx.state::<Animated>()?.get(cx, false)
}

fn animated(cx: &mut Cx) -> JsResult {
    cx.state::<Animated>()?.get(cx, true)
}

const fn simple(name: &'static str) -> Interface {
    interface(name)
        .members(&[Attr("baseVal", base, |cx| cx.state::<Animated>()?.set(cx)), Get("animVal", animated)])
}

const fn complex(name: &'static str) -> Interface {
    interface(name).members(&[Get("baseVal", base), Get("animVal", animated)])
}

pub const STRING: Interface = simple("SVGAnimatedString");
pub const BOOLEAN: Interface = simple("SVGAnimatedBoolean");
pub const ENUMERATION: Interface = simple("SVGAnimatedEnumeration");
pub const INTEGER: Interface = simple("SVGAnimatedInteger");
pub const NUMBER: Interface = simple("SVGAnimatedNumber");
pub const LENGTH: Interface = complex("SVGAnimatedLength");
pub const ANGLE: Interface = complex("SVGAnimatedAngle");
pub const RECT: Interface = complex("SVGAnimatedRect");
pub const RATIO: Interface = complex("SVGAnimatedPreserveAspectRatio");
pub const NUMBER_LIST: Interface = complex("SVGAnimatedNumberList");
pub const LENGTH_LIST: Interface = complex("SVGAnimatedLengthList");
pub const TRANSFORM_LIST: Interface = complex("SVGAnimatedTransformList");
