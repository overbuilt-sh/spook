//! Attributes of SVG elements that are properties:
//! <https://svgwg.org/svg2-draft/styling.html#PresentationAttributes>

use crate::hash::FastMap;
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::calc::is_calculated;
use crate::values::svg::{SvgProperty, path_attribute, transform_attribute};
use crate::values::transform::Transform;
use crate::values::{Declaration, Longhand, Unparsed, Value, longhands, parse_property};
use spook_dom::Element;
use std::cell::RefCell;
use std::rc::Rc;

/// Properties that are not only about SVG but have an attribute there.
const OTHERS: [&str; 37] = [
    "clip-path",
    "color",
    "cursor",
    "direction",
    "display",
    "filter",
    "font-family",
    "font-feature-settings",
    "font-kerning",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "glyph-orientation-vertical",
    "letter-spacing",
    "line-height",
    "mask",
    "opacity",
    "overflow",
    "pointer-events",
    "text-decoration",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-style",
    "text-orientation",
    "text-overflow",
    "transform-origin",
    "unicode-bidi",
    "alignment-baseline",
    "baseline-shift",
    "vertical-align",
    "visibility",
    "white-space",
    "word-spacing",
    "writing-mode",
];

/// Whether an attribute is a property on elements of this name.
fn applies(tag: &str, name: &str) -> bool {
    match name {
        "x" | "y" | "width" | "height" => {
            matches!(tag, "svg" | "rect" | "image" | "foreignObject" | "use" | "symbol")
        }
        "cx" | "cy" => matches!(tag, "circle" | "ellipse"),
        "r" => tag == "circle",
        "rx" | "ry" => matches!(tag, "rect" | "ellipse"),
        "d" => tag == "path",
        "path-length" | "accent-color" | "image-animation" => false,
        // How an animation ends, not what it paints with.
        "fill" => !matches!(tag, "animate" | "animateColor" | "animateMotion" | "animateTransform" | "set"),
        _ => SvgProperty::from_name(name).is_some() || OTHERS.contains(&name),
    }
}

/// Whether an attribute only sets the property with its name.
pub fn is_attribute(tag: &str, name: &str) -> bool {
    applies(tag, name)
}

/// What animations make of properties.
pub fn animated(element: &Element) -> Vec<Declaration> {
    let mut parsed = Vec::new();
    for (name, value) in element.animated().into_iter().flat_map(|animated| &animated.properties) {
        property(name, value, false, &mut parsed);
    }
    parsed
}

/// Values longer than this are rarely there twice.
const MAX_KNOWN_LENGTH: usize = 64;

/// How many values are known at most.
const MAX_KNOWN: usize = 2_000;

/// What the values of an attribute stand for.
type Values = FastMap<Box<str>, Rc<[Declaration]>>;

/// What attributes stand for, by their names and then by their values. The
/// shapes of a chart have the same few colors and widths again and again.
#[derive(Default)]
struct Known {
    names: FastMap<Box<str>, Values>,
    count: usize,
}

thread_local! {
    /// For pages in quirks mode and for others.
    static KNOWN: RefCell<[Known; 2]> = RefCell::default();
}

/// Adds what an attribute has for the property with its name.
fn known_property(name: &str, value: &str, quirks: bool, out: &mut Vec<Declaration>) {
    if value.len() > MAX_KNOWN_LENGTH {
        return property(name, value, quirks, out);
    }
    KNOWN.with_borrow_mut(|known| {
        let known = &mut known[usize::from(quirks)];
        if let Some(found) = known.names.get(name).and_then(|values| values.get(value)) {
            out.extend_from_slice(found);
            return;
        }
        let mut parsed = Vec::new();
        property(name, value, quirks, &mut parsed);
        out.extend_from_slice(&parsed);
        if known.count >= MAX_KNOWN {
            *known = Known::default();
        }
        known.count += 1;
        known.names.entry(name.into()).or_default().insert(value.into(), parsed.into());
    });
}

/// Reads the value that an attribute has for the property with its name.
pub fn property(name: &str, value: &str, quirks: bool, out: &mut Vec<Declaration>) {
    #[cfg(test)]
    tests::READ.set(tests::READ.get() + 1);
    let is_plain = takes_plain_numbers(name);
    let mut tokens = if is_plain { with_units(tokenize(value)) } else { tokenize(value) };
    if name == "filter" {
        // Lengths need no units in these, unlike in style sheets.
        let mut in_length = false;
        for token in &mut tokens {
            match token {
                Token::Function(name) => {
                    in_length = ["blur", "drop-shadow"].iter().any(|own| name.eq_ignore_ascii_case(own));
                }
                Token::Number(n) if in_length => *token = Token::Dimension(*n, "px".to_owned()),
                _ => {}
            }
        }
    }
    let start = out.len();
    parse_property(name, Cursor::new(&tokens), false, out);
    // Values of custom properties are as in style sheets, where only pages in
    // quirks mode can leave units out.
    let is_custom =
        |token: &Token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var"));
    if is_plain
        && let Some(Value::Unparsed(first)) = out.get(start).map(|first| &first.value)
        && (quirks || !tokens.iter().any(is_custom))
    {
        let unparsed = Rc::new(Unparsed { is_plain, ..(**first).clone() });
        out[start..].iter_mut().for_each(|d| d.value = Value::Unparsed(unparsed.clone()));
    }
}

/// Makes plain numbers lengths. Those that are part of something to work out
/// or to replace stay what they are.
pub fn with_units(mut tokens: Vec<Token>) -> Vec<Token> {
    let mut depth = 0;
    for token in &mut tokens {
        match token {
            Token::Function(name) if depth > 0 || is_calculated(name) => depth += 1,
            Token::OpenParen if depth > 0 => depth += 1,
            Token::CloseParen if depth > 0 => depth -= 1,
            Token::Number(n) if depth == 0 => *token = Token::Dimension(*n, "px".to_owned()),
            _ => {}
        }
    }
    tokens
}

/// `quirks` is whether the page is in quirks mode.
pub fn attributes(element: &Element, quirks: bool) -> Vec<Declaration> {
    let mut out = Vec::new();
    let tag = element.name.as_str();
    let mut push =
        |property, value| out.push(Declaration { property, value, important: false, logical: false });
    let mut parsed = Vec::new();
    let added = element.animated().into_iter().flat_map(|animated| &animated.attributes);
    let added = added.filter(|(name, _)| name.to_ascii_lowercase().ends_with("transform"));
    let added = added.filter(|(name, _)| element.attr(name).is_none());
    let all = element.attributes.iter().map(|attribute| (attribute.name.as_str(), attribute.value.as_str()));
    for (name, value) in all.chain(added.map(|(name, value)| (name.as_str(), value.as_str()))) {
        match name {
            "id" | "class" | "style" => {}
            "transform" | "gradientTransform" | "patternTransform" => {
                let value = element.shown_attr(name).unwrap_or(value);
                let applies = match tag {
                    "linearGradient" | "radialGradient" => name == "gradientTransform",
                    "pattern" => name == "patternTransform",
                    _ => name == "transform",
                };
                if applies
                    && !value.trim().is_empty()
                    && let Some([a, b, c, d, e, f]) = transform_attribute(value)
                {
                    let matrix = [[a, b, 0.0, 0.0], [c, d, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [e, f, 0.0, 1.0]];
                    let list = [Transform::Matrix(matrix.into())];
                    push(Longhand::Transform, Value::Transforms(list.into()));
                }
            }
            "d" if tag == "path" => push(Longhand::Svg(SvgProperty::D), Value::Svg(path_attribute(value))),
            "xml:space" if value == "preserve" => {
                parse_property("white-space", Cursor::new(&tokenize("pre")), false, &mut parsed);
            }
            "xml:space" => {
                parse_property("white-space", Cursor::new(&tokenize("nowrap")), false, &mut parsed);
            }
            // What a page passes to its pictures.
            _ if name.starts_with("env(--") => {
                let tokens = Value::Tokens(tokenize(value).into());
                push(Longhand::Custom, Value::Custom(name.into(), tokens.into()));
            }
            _ if applies(tag, name) => {
                known_property(name, value, quirks, &mut parsed);
            }
            _ => {}
        }
    }
    out.extend(parsed);
    out
}

/// Whether plain numbers are lengths in the attribute, unlike in style sheets.
fn takes_plain_numbers(name: &str) -> bool {
    matches!(
        name,
        "width"
            | "height"
            | "font-size"
            | "letter-spacing"
            | "word-spacing"
            | "transform-origin"
            | "baseline-shift"
            | "clip-path"
    ) || matches!(longhands(name).as_deref(), Some([Longhand::Svg(property)]) if property.is_length())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_dom::Attribute;
    use std::cell::Cell;

    thread_local! {
        /// How many values were read.
        pub static READ: Cell<usize> = const { Cell::new(0) };
    }

    const VALUES: [(&str, &str); 12] = [
        ("stroke", "#1f77b4"),
        ("stroke", "var(--line, red)"),
        ("stroke", "nothing like it"),
        ("stroke-width", "1.5"),
        ("stroke-width", "1.5px"),
        ("font-size", "12"),
        ("width", "calc(1px + 2)"),
        ("width", "var(--w)"),
        ("height", ""),
        ("opacity", "0.5"),
        ("fill", "none"),
        ("fill", " NONE "),
    ];

    fn rect(name: &str, value: &str) -> Element {
        let mut element = Element::new("rect", vec![Attribute::new(name, value)]);
        element.namespace = spook_dom::Namespace::Svg;
        element
    }

    #[test]
    fn known_values_are_those_that_were_read() {
        for quirks in [false, true] {
            for (name, value) in VALUES.into_iter().chain(VALUES) {
                let mut read = Vec::new();
                property(name, value, quirks, &mut read);
                let known = attributes(&rect(name, value), quirks);
                assert_eq!(known, read, "{name}={value:?} {quirks}");
            }
        }
    }

    #[test]
    fn equal_values_are_read_once() {
        let all = || VALUES.iter().for_each(|(name, value)| _ = attributes(&rect(name, value), false));
        let count = |run: &dyn Fn()| {
            let before = READ.get();
            run();
            READ.get() - before
        };
        assert_eq!(count(&all), VALUES.len());
        assert_eq!(count(&all), 0);
        let long = "1".repeat(MAX_KNOWN_LENGTH + 1);
        assert_eq!(count(&|| _ = attributes(&rect("width", &long), false)), 1);
        assert_eq!(count(&|| _ = attributes(&rect("width", &long), false)), 1);
        // Values that never come again do not fill the memory.
        (0..3 * MAX_KNOWN).for_each(|at| _ = attributes(&rect("width", &at.to_string()), false));
        assert!(KNOWN.with_borrow(|known| known[0].count <= MAX_KNOWN));
        assert_eq!(count(&all), VALUES.len());
    }
}
