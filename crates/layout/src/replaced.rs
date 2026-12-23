//! Elements drawn as a picture, whose size does not come from their children:
//! <https://drafts.csswg.org/css2/visudet.html#inline-replaced-width>

use crate::block::content_size;
use spook_css::{ComputedStyle, Edges, Size};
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

    /// The width of the content area. `available` is `None` when measuring.
    pub fn used_width(
        &self,
        style: &ComputedStyle,
        basis: (Option<f32>, Option<f32>),
        inset: &Edges<f32>,
        available: Option<f32>,
    ) -> f32 {
        let across = |size: &Size| content_size(size, basis.0, inset.left + inset.right, style);
        let down = |size: &Size| content_size(size, basis.1, inset.top + inset.bottom, style);
        let mut least = across(&style.min_width).unwrap_or(0.0);
        let mut most = across(&style.max_width).unwrap_or(f32::INFINITY);
        let width = match (across(&style.width), down(&style.height), self.ratio) {
            (Some(width), ..) => width,
            (None, Some(height), Some(ratio)) => {
                let height = height.min(down(&style.max_height).unwrap_or(f32::INFINITY));
                height.max(down(&style.min_height).unwrap_or(0.0)) * ratio
            }
            (None, None, Some(ratio)) => {
                // Limits on the height hold back the width as well.
                let (low, high) = (down(&style.min_height), down(&style.max_height));
                let floor = low.map_or(0.0, |low| low * ratio).min(most);
                let ceiling = high.map_or(f32::INFINITY, |high| high * ratio).max(least);
                (least, most) = (least.max(floor), most.min(ceiling));
                self.width.or(self.height.map(|h| h * ratio)).or(available).unwrap_or(300.0)
            }
            _ => self.width.unwrap_or(300.0),
        };
        width.min(most).max(least)
    }

    /// The height of the content area if no property sets it.
    pub fn height_for(&self, width: f32) -> f32 {
        match self.ratio {
            Some(ratio) => width / ratio,
            None => self.height.unwrap_or(150.0),
        }
    }
}

/// The natural size of an `<svg>` element:
/// <https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS>
pub fn svg_size(element: &Element) -> Natural {
    let length = |name: &str| {
        let value = element.attr(name)?.trim();
        value.strip_suffix("px").unwrap_or(value).parse::<f32>().ok().filter(|n| *n >= 0.0 && n.is_finite())
    };
    let ratio = element.attr("viewbox").and_then(|v| {
        let mut size = v.split([' ', ',']).filter(|n| !n.is_empty()).skip(2).map(str::parse::<f32>);
        let (width, height) = (size.next()?.ok()?, size.next()?.ok()?);
        (width > 0.0 && height > 0.0).then_some(width / height)
    });
    match (length("width"), length("height")) {
        (Some(width), Some(height)) => Natural::exact(width, height),
        (width, height) => Natural { width, height, ratio },
    }
}

/// The size of elements that make room for content of their own.
pub fn embedded_size(element: &Element) -> Option<Natural> {
    let number = |name: &str| element.attr(name)?.trim().parse::<u16>().ok().map(f32::from);
    match element.name.as_str() {
        "svg" => Some(svg_size(element)),
        "iframe" => Some(Natural { width: Some(300.0), height: Some(150.0), ratio: None }),
        "video" | "canvas" => {
            Some(Natural::exact(number("width").unwrap_or(300.0), number("height").unwrap_or(150.0)))
        }
        _ => None,
    }
}
