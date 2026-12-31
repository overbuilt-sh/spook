//! Elements drawn as a picture, whose size does not come from their children:
//! <https://drafts.csswg.org/css2/visudet.html#inline-replaced-width>

use crate::block::{content_size, is_by_content};
use crate::fragment::Rect;
use spook_css::shape::BasicShape;
use spook_css::{AspectRatio, ComputedStyle, Edges, Size};
use spook_dom::Element;

/// What a picture says about its own size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Natural {
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Width over height.
    pub ratio: Option<f32>,
}

impl Natural {
    pub fn exact(width: f32, height: f32) -> Self {
        let ratio = (width > 0.0 && height > 0.0).then_some(width / height);
        Self { width: Some(width), height: Some(height), ratio }
    }

    /// The same with what it does not say taken from a square with this side:
    /// <https://drafts.csswg.org/css-images-3/#default-sizing>
    pub fn or_square(self, side: f32) -> Self {
        match self {
            Self { width: None, height: None, ratio: Some(ratio) } if ratio > 0.0 => {
                Self::exact(side * ratio.min(1.0), side / ratio.max(1.0))
            }
            Self { width, height, ratio: None } => Self::exact(width.unwrap_or(side), height.unwrap_or(side)),
            natural => natural,
        }
    }

    /// The same picture this many times as large.
    pub fn zoomed(self, by: f32) -> Self {
        let zoom = |side: Option<f32>| side.map(|side| side * by);
        Self { width: zoom(self.width), height: zoom(self.height), ratio: self.ratio }
    }

    /// The part of a picture of this size that `object-view-box` asks for. An
    /// empty one is the same as none:
    /// <https://drafts.csswg.org/css-images-5/#the-object-view-box>
    pub fn view(&self, style: &ComputedStyle) -> Option<Rect> {
        let shape = style.object_view_box.as_ref()?.shape.as_ref()?;
        let BasicShape::Inset { edges: [top, right, bottom, left], .. } = shape else { return None };
        let (width, height) = (self.width?, self.height?);
        let (x, y) = (left.resolve(width), top.resolve(height));
        let (width, height) = (width - x - right.resolve(width), height - y - bottom.resolve(height));
        (width > 0.0 && height > 0.0).then_some(Rect { x, y, width, height })
    }

    /// The size of only that part.
    pub fn viewed(self, style: &ComputedStyle) -> Self {
        self.view(style).map_or(self, |view| Self::exact(view.width, view.height))
    }

    /// The same picture on its side.
    pub fn turned(self) -> Self {
        Self { width: self.height, height: self.width, ratio: self.ratio.map(|ratio| 1.0 / ratio) }
    }

    /// The width of the content area. `available` is `None` when measuring.
    pub fn used_width(
        &self,
        style: &ComputedStyle,
        basis: (Option<f32>, Option<f32>),
        inset: &Edges<f32>,
        available: Option<f32>,
    ) -> f32 {
        let proportion = Proportion::new(style, Some(self), inset);
        let transferred = transferred(style, proportion, basis, inset);
        let own = transferred.width.unwrap_or_else(|| {
            let natural = self.width.or(self.height.zip(proportion).map(|(h, p)| p.across(h)));
            // What only has a ratio fills the room, and needs none of its own. As an
            // item, it asks for as much as without a ratio.
            let filling = match available {
                None if style.width != Size::Auto || style.is_item => None,
                available => proportion.map(|_| available.unwrap_or(0.0)),
            };
            let natural = natural.or(filling).unwrap_or(300.0 * style.scale);
            natural.min(transferred.max).max(transferred.min)
        });
        let across = |size: &Size| match size {
            Size::Stretch => available,
            size if is_by_content(size) => Some(own),
            size => content_size(size, basis.0, inset.left + inset.right, style),
        };
        across(&style.width)
            .unwrap_or(own)
            .min(across(&style.max_width).unwrap_or(f32::INFINITY))
            .max(across(&style.min_width).unwrap_or(0.0))
    }

    /// The height of the content area if no property sets it.
    pub fn height_for(&self, style: &ComputedStyle, width: f32, proportion: Option<Proportion>) -> f32 {
        proportion.map_or(self.height.unwrap_or(150.0 * style.scale), |proportion| proportion.down(width))
    }
}

/// The ratio between the width and the height of a box:
/// <https://drafts.csswg.org/css-sizing-4/#preferred-aspect-ratio>
#[derive(Clone, Copy, Debug)]
pub struct Proportion {
    ratio: f32,
    /// The part of the width and of the height that is not content, if the
    /// ratio counts it.
    around: [f32; 2],
}

impl Proportion {
    pub fn new(style: &ComputedStyle, natural: Option<&Natural>, inset: &Edges<f32>) -> Option<Self> {
        let AspectRatio { auto, ratio, .. } = style.aspect_ratio;
        let auto = auto || ratio.is_none();
        let own = natural.and_then(|natural| natural.ratio).filter(|_| auto);
        if own.is_none() && (style.display.is_table() || style.display.is_table_part()) {
            return None;
        }
        let around = match style.border_box && !auto {
            true => [inset.left + inset.right, inset.top + inset.bottom],
            false => [0.0; 2],
        };
        Some(Self { ratio: own.or(ratio)?, around })
    }

    /// The width of the content that goes with a height.
    pub fn across(&self, height: f32) -> f32 {
        ((height + self.around[1]) * self.ratio - self.around[0]).max(0.0)
    }

    /// The height of the content that goes with a width.
    pub fn down(&self, width: f32) -> f32 {
        ((width + self.around[0]) / self.ratio - self.around[1]).max(0.0)
    }
}

/// What the height of a box says about its width.
pub struct Transferred {
    pub width: Option<f32>,
    pub min: f32,
    pub max: f32,
}

/// <https://drafts.csswg.org/css-sizing-4/#aspect-ratio-size-transfers>
pub fn transferred(
    style: &ComputedStyle,
    proportion: Option<Proportion>,
    basis: (Option<f32>, Option<f32>),
    inset: &Edges<f32>,
) -> Transferred {
    let none = Transferred { width: None, min: 0.0, max: f32::INFINITY };
    let Some(proportion) = proportion else { return none };
    let down = |size: &Size| match (size, basis.1) {
        (Size::Stretch, Some(height)) => {
            Some(stretched(style, basis.0.unwrap_or(0.0), height, inset, [false; 2]))
        }
        _ => content_size(size, basis.1, inset.top + inset.bottom, style),
    };
    let min = down(&style.min_height).unwrap_or(0.0);
    let max = down(&style.max_height).unwrap_or(f32::INFINITY);
    // A limit that the property for the width itself sets goes first.
    let limit = |size: &Size| content_size(size, basis.0, inset.left + inset.right, style);
    let most = limit(&style.max_width).unwrap_or(f32::INFINITY);
    let least = limit(&style.min_width).unwrap_or(0.0);
    let floor = if min > 0.0 { proportion.across(min).min(most) } else { 0.0 };
    let ceiling = if max.is_finite() { proportion.across(max).max(least) } else { max };
    let width = down(&style.height).map(|height| proportion.across(height.min(max).max(min)));
    Transferred { width, min: floor, max: ceiling }
}

/// The height of the content of a box whose margin box fills `height`. Margins
/// at [open](crate::block::Space::open) edges do not count.
pub fn stretched(style: &ComputedStyle, width: f32, height: f32, inset: &Edges<f32>, open: [bool; 2]) -> f32 {
    let margin = [(&style.margin.top, open[0]), (&style.margin.bottom, open[1])];
    let margin = margin.map(|(m, is_open)| if is_open { 0.0 } else { m.resolve(width).unwrap_or(0.0) });
    (height - margin[0] - margin[1] - inset.top - inset.bottom).max(0.0)
}

/// The natural size of an `<svg>` element:
/// <https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS>
pub fn svg_size(element: &Element) -> Natural {
    let length = |name: &str| {
        let value = element.attr(name)?.trim();
        value.strip_suffix("px").unwrap_or(value).parse::<f32>().ok().filter(|n| *n >= 0.0 && n.is_finite())
    };
    let ratio = element.attr("viewBox").and_then(|v| {
        let mut size = v.split([' ', ',']).filter(|n| !n.is_empty()).skip(2).map(str::parse::<f32>);
        let (width, height) = (size.next()?.ok()?, size.next()?.ok()?);
        (width > 0.0 && height > 0.0).then_some(width / height)
    });
    match (length("width"), length("height")) {
        (Some(width), Some(height)) if width > 0.0 && height > 0.0 => Natural::exact(width, height),
        (width, height) => Natural { width, height, ratio },
    }
}

/// The size of elements that make room for content of their own.
pub fn embedded_size(element: &Element) -> Option<Natural> {
    let number = |name: &str| element.attr(name)?.trim().parse::<u16>().ok().map(f32::from);
    match element.name.as_str() {
        "svg" => Some(svg_size(element)),
        "iframe" => Some(Natural { width: Some(300.0), height: Some(150.0), ratio: None }),
        "object" | "embed" if element.holds_document() => {
            Some(Natural { width: Some(300.0), height: Some(150.0), ratio: None })
        }
        // Only shows with controls.
        "audio" => Some(Natural { width: Some(300.0), height: Some(40.0), ratio: None }),
        "video" | "canvas" => {
            Some(Natural::exact(number("width").unwrap_or(300.0), number("height").unwrap_or(150.0)))
        }
        _ => None,
    }
}
