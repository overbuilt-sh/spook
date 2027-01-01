//! The properties that are not shorthands, by name.

use super::background::LayerPart;
use super::{Longhand, longhands};
use crate::hash::FastMap;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

pub const LONGHANDS: &[&str] = &[
    "-webkit-font-smoothing",
    "-webkit-text-fill-color",
    "-webkit-text-stroke-color",
    "-webkit-text-stroke-width",
    "accent-color",
    "align-content",
    "align-items",
    "align-self",
    "alignment-baseline",
    "animation-composition",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-range-end",
    "animation-range-start",
    "animation-timeline",
    "animation-timing-function",
    "appearance",
    "aspect-ratio",
    "backdrop-filter",
    "backface-visibility",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position-x",
    "background-position-y",
    "background-repeat",
    "background-size",
    "baseline-shift",
    "baseline-source",
    "block-ellipsis",
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "bottom",
    "box-decoration-break",
    "box-shadow",
    "box-sizing",
    "break-after",
    "break-before",
    "break-inside",
    "caption-side",
    "caret-color",
    "clear",
    "clip",
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "color-scheme",
    "column-count",
    "column-fill",
    "column-gap",
    "column-height",
    "column-rule-break",
    "column-rule-color",
    "column-rule-inset-cap-end",
    "column-rule-inset-cap-start",
    "column-rule-inset-junction-end",
    "column-rule-inset-junction-start",
    "column-rule-style",
    "column-rule-visibility-items",
    "column-rule-width",
    "column-span",
    "column-width",
    "column-wrap",
    "contain",
    "contain-intrinsic-height",
    "contain-intrinsic-width",
    "container-name",
    "container-type",
    "content",
    "content-visibility",
    "continue",
    "corner-bottom-left-shape",
    "corner-bottom-right-shape",
    "corner-top-left-shape",
    "corner-top-right-shape",
    "counter-increment",
    "counter-reset",
    "counter-set",
    "cursor",
    "cx",
    "cy",
    "d",
    "direction",
    "display",
    "dominant-baseline",
    "empty-cells",
    "fill",
    "fill-opacity",
    "fill-rule",
    "field-sizing",
    "filter",
    "fit-tolerance",
    "flex-basis",
    "flex-direction",
    "flex-grow",
    "flex-line-count",
    "flex-shrink",
    "flex-wrap",
    "float",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-feature-settings",
    "font-kerning",
    "font-language-override",
    "font-optical-sizing",
    "font-palette",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-synthesis-small-caps",
    "font-synthesis-style",
    "font-synthesis-weight",
    "font-variant-alternates",
    "font-variant-caps",
    "font-variant-east-asian",
    "font-variant-ligatures",
    "font-variant-numeric",
    "font-variant-position",
    "font-variation-settings",
    "font-weight",
    "forced-color-adjust",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-auto-rows",
    "grid-column-end",
    "grid-column-start",
    "grid-lanes-direction",
    "grid-lanes-pack",
    "grid-row-end",
    "grid-row-start",
    "grid-template-areas",
    "grid-template-columns",
    "grid-template-rows",
    "height",
    "hyphenate-character",
    "hyphens",
    "image-animation",
    "image-orientation",
    "image-rendering",
    "initial-letter",
    "interactivity",
    "interpolate-size",
    "isolation",
    "justify-content",
    "justify-items",
    "justify-self",
    "left",
    "letter-spacing",
    "lighting-color",
    "line-break",
    "line-height",
    "link-parameters",
    "list-style-image",
    "list-style-position",
    "list-style-type",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "margin-trim",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask-clip",
    "mask-composite",
    "mask-image",
    "mask-mode",
    "mask-origin",
    "mask-repeat",
    "mask-size",
    "mask-type",
    "math-depth",
    "math-shift",
    "math-style",
    "max-height",
    "max-lines",
    "max-width",
    "min-height",
    "min-width",
    "mix-blend-mode",
    "object-fit",
    "object-position",
    "object-view-box",
    "offset-anchor",
    "offset-distance",
    "offset-path",
    "offset-position",
    "offset-rotate",
    "anchor-name",
    "anchor-scope",
    "position-anchor",
    "position-area",
    "position-try-fallbacks",
    "position-try-order",
    "position-visibility",
    "border-image-source",
    "border-image-slice",
    "border-image-width",
    "border-image-outset",
    "border-image-repeat",
    "opacity",
    "order",
    "orphans",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow-anchor",
    "overflow-clip-margin",
    "overflow-wrap",
    "overflow-x",
    "overflow-y",
    "overscroll-behavior-x",
    "overscroll-behavior-y",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "paint-order",
    "path-length",
    "perspective",
    "perspective-origin",
    "pointer-events",
    "position",
    "quotes",
    "r",
    "reading-flow",
    "reading-order",
    "resize",
    "right",
    "rotate",
    "row-gap",
    "row-rule-break",
    "row-rule-color",
    "row-rule-inset-cap-end",
    "row-rule-inset-cap-start",
    "row-rule-inset-junction-end",
    "row-rule-inset-junction-start",
    "row-rule-style",
    "row-rule-visibility-items",
    "row-rule-width",
    "ruby-align",
    "ruby-merge",
    "ruby-overhang",
    "ruby-position",
    "rule-overlap",
    "rx",
    "ry",
    "scale",
    "scroll-behavior",
    "scroll-margin-bottom",
    "scroll-margin-left",
    "scroll-margin-right",
    "scroll-margin-top",
    "scroll-marker-group",
    "scroll-padding-bottom",
    "scroll-padding-left",
    "scroll-padding-right",
    "scroll-padding-top",
    "scroll-snap-align",
    "scroll-snap-stop",
    "scroll-snap-type",
    "scroll-timeline-axis",
    "scroll-timeline-name",
    "scrollbar-color",
    "scrollbar-gutter",
    "scrollbar-width",
    "shape-image-threshold",
    "shape-margin",
    "shape-outside",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "tab-size",
    "table-layout",
    "text-align",
    "text-align-last",
    "text-autospace",
    "text-anchor",
    "text-box-edge",
    "text-box-trim",
    "text-combine-upright",
    "text-decoration-color",
    "text-decoration-inset",
    "text-decoration-line",
    "text-decoration-skip-ink",
    "text-decoration-style",
    "text-decoration-thickness",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-indent",
    "text-justify",
    "text-orientation",
    "text-overflow",
    "text-rendering",
    "text-shadow",
    "text-transform",
    "text-underline-offset",
    "text-underline-position",
    "text-wrap-mode",
    "text-wrap-style",
    "timeline-scope",
    "top",
    "touch-action",
    "transform",
    "transform-box",
    "transform-origin",
    "transform-style",
    "transition-behavior",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "translate",
    "unicode-bidi",
    "user-select",
    "vector-effect",
    "view-timeline-axis",
    "view-timeline-inset",
    "view-timeline-name",
    "view-transition-class",
    "view-transition-name",
    "visibility",
    "white-space-collapse",
    "white-space-trim",
    "widows",
    "width",
    "will-change",
    "word-break",
    "word-spacing",
    "writing-mode",
    "x",
    "y",
    "z-index",
    "zoom",
];

thread_local! {
    static KNOWN: (Vec<Longhand>, FastMap<Longhand, &'static str>) = {
        let single = |name: &&'static str| Some((*longhands(name)?.first()?, *name));
        // These two have the name of both together.
        let mask = [LayerPart::X, LayerPart::Y].map(|part| (Longhand::Mask(part), "mask-position"));
        let all: Vec<_> = LONGHANDS.iter().filter_map(single).chain(mask).collect();
        (all.iter().map(|(longhand, _)| *longhand).collect(), all.into_iter().collect())
    };
}

/// Stands for the name of a custom property. This way a [`Longhand`] has two
/// bytes, as styles are made by comparing lots of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CustomId(Bank, u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Bank {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
}

const BANKS: [Bank; 8] = [Bank::A, Bank::B, Bank::C, Bank::D, Bank::E, Bank::F, Bank::G, Bank::H];
const BANK: usize = 256;

/// Names by their numbers, and the other way around.
type CustomNames = (Vec<Rc<str>>, FastMap<Rc<str>, CustomId>);

thread_local! {
    /// Only those that something animates are here, so that there are few.
    static CUSTOM: RefCell<CustomNames> = RefCell::default();
}

impl CustomId {
    /// `None` once there are 2048 of them.
    fn new(name: &str) -> Option<Self> {
        CUSTOM.with_borrow_mut(|(names, numbers)| {
            if let Some(id) = numbers.get(name) {
                return Some(*id);
            }
            let id = Self(*BANKS.get(names.len() / BANK)?, (names.len() % BANK) as u8);
            let name: Rc<str> = name.into();
            names.push(name.clone());
            numbers.insert(name, id);
            Some(id)
        })
    }

    pub fn name(self) -> Option<Rc<str>> {
        CUSTOM.with_borrow(|(names, _)| names.get(self.0 as usize * BANK + usize::from(self.1)).cloned())
    }
}

impl Longhand {
    /// One custom property. `None` if pages animated too many others already.
    pub fn custom(name: &str) -> Option<Self> {
        CustomId::new(name).map(Self::Named)
    }

    /// The name of the property, which can be a custom one.
    pub fn full_name(self) -> Option<Cow<'static, str>> {
        match self {
            Self::Named(id) => id.name().map(|name| name.to_string().into()),
            property => property.name().map(Cow::Borrowed),
        }
    }

    /// The name of the property, if it has one that is always the same.
    pub fn name(self) -> Option<&'static str> {
        KNOWN.with(|(_, names)| names.get(&self).copied())
    }

    /// Calls `run` with all that have a name.
    pub fn with_all<T>(run: impl FnOnce(&[Self]) -> T) -> T {
        KNOWN.with(|(all, _)| run(all))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_names_have_numbers() {
        assert_eq!(size_of::<Longhand>(), 2);
        let name = |n: usize| format!("--{n}");
        let all: Vec<_> = (0..2049).map(|n| Longhand::custom(&name(n))).collect();
        for (n, property) in all.iter().enumerate().take(2048) {
            assert_eq!(property.and_then(Longhand::full_name).as_deref(), Some(&*name(n)));
            assert_eq!(*property, Longhand::custom(&name(n)));
        }
        assert_eq!(all[2048], None);
    }

    #[test]
    fn names_belong_to_one_property() {
        for name in LONGHANDS {
            let all = longhands(name).unwrap_or_default();
            assert_eq!(all.len(), 1, "{name}");
            assert_eq!(all[0].name(), Some(*name));
        }
    }
}
