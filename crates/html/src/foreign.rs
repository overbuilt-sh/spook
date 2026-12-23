//! SVG and MathML inside of HTML:
//! <https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inforeign>

use spook_dom::{Attribute, Element, Namespace};

pub fn is_mathml_text_point(element: &Element) -> bool {
    element.namespace == Namespace::MathMl
        && matches!(element.name.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext")
}

pub fn is_html_point(element: &Element) -> bool {
    match element.namespace {
        Namespace::Svg => matches!(element.name.as_str(), "foreignObject" | "desc" | "title"),
        Namespace::MathMl => {
            let encoding = element.attr("encoding").unwrap_or("");
            element.name == "annotation-xml"
                && ["text/html", "application/xhtml+xml"].iter().any(|t| encoding.eq_ignore_ascii_case(t))
        }
        _ => false,
    }
}

/// Whether a start tag is so clearly HTML that it ends the foreign content.
pub fn breaks_out(name: &str) -> bool {
    matches!(
        name,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    )
}

/// An element with the case of its names, and the namespaces of its
/// attributes, put right.
pub fn element(name: String, attributes: Vec<Attribute>, namespace: Namespace) -> Element {
    let is_svg = namespace == Namespace::Svg;
    let restore = |name: String, known: &[&str]| {
        known.iter().find(|k| k.eq_ignore_ascii_case(&name)).map_or(name, |k| (*k).to_owned())
    };
    let adjust = |mut attribute: Attribute| {
        attribute.namespace = match attribute.name.as_str() {
            "xlink:actuate" | "xlink:arcrole" | "xlink:href" | "xlink:role" | "xlink:show"
            | "xlink:title" | "xlink:type" => Some(Namespace::XLINK.into()),
            "xml:lang" | "xml:space" => Some(Namespace::XML.into()),
            "xmlns" | "xmlns:xlink" => Some(Namespace::XMLNS.into()),
            _ => None,
        };
        match namespace {
            Namespace::Svg => attribute.name = restore(attribute.name, &SVG_ATTRIBUTES),
            Namespace::MathMl if attribute.name == "definitionurl" => {
                "definitionURL".clone_into(&mut attribute.name)
            }
            _ => {}
        }
        attribute
    };
    let attributes = attributes.into_iter().map(adjust).collect();
    let name = if is_svg { restore(name, &SVG_ELEMENTS) } else { name };
    Element { namespace, ..Element::new(name, attributes) }
}

/// SVG elements that are not all lower case.
const SVG_ELEMENTS: [&str; 37] = [
    "altGlyph",
    "altGlyphDef",
    "altGlyphItem",
    "animateColor",
    "animateMotion",
    "animateTransform",
    "clipPath",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "foreignObject",
    "glyphRef",
    "linearGradient",
    "radialGradient",
    "textPath",
];

/// SVG attributes that are not all lower case.
const SVG_ATTRIBUTES: [&str; 58] = [
    "attributeName",
    "attributeType",
    "baseFrequency",
    "baseProfile",
    "calcMode",
    "clipPathUnits",
    "diffuseConstant",
    "edgeMode",
    "filterUnits",
    "glyphRef",
    "gradientTransform",
    "gradientUnits",
    "kernelMatrix",
    "kernelUnitLength",
    "keyPoints",
    "keySplines",
    "keyTimes",
    "lengthAdjust",
    "limitingConeAngle",
    "markerHeight",
    "markerUnits",
    "markerWidth",
    "maskContentUnits",
    "maskUnits",
    "numOctaves",
    "pathLength",
    "patternContentUnits",
    "patternTransform",
    "patternUnits",
    "pointsAtX",
    "pointsAtY",
    "pointsAtZ",
    "preserveAlpha",
    "preserveAspectRatio",
    "primitiveUnits",
    "refX",
    "refY",
    "repeatCount",
    "repeatDur",
    "requiredExtensions",
    "requiredFeatures",
    "specularConstant",
    "specularExponent",
    "spreadMethod",
    "startOffset",
    "stdDeviation",
    "stitchTiles",
    "surfaceScale",
    "systemLanguage",
    "tableValues",
    "targetX",
    "targetY",
    "textLength",
    "viewBox",
    "viewTarget",
    "xChannelSelector",
    "yChannelSelector",
    "zoomAndPan",
];
