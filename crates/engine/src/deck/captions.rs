//! Horizontal WebVTT text over the film, below the native controls. These
//! display items have no hit regions and are never part of the decoded frame.

use super::Area;
use spook_css::{Color, ComputedStyle, FontFamily, FontRequest, FontStyle};
use spook_graphics::{DisplayItem, Radii};
use spook_text::{Fonts, ShapedText, TextShaper};
use std::cell::RefCell;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Caption {
    pub text: String,
    // Moving the controls or refreshing their clock needn't reshape the cue.
    layout: RefCell<Option<Lines>>,
}

struct Lines {
    font: FontRequest,
    width: f32,
    rows: Vec<Arc<ShapedText>>,
}

impl Lines {
    fn new(font: FontRequest, width: f32, fonts: &Fonts, text: &str) -> Self {
        let mut rows = Vec::new();
        for line in text.lines() {
            let mut rest = line.trim_ascii();
            while !rest.is_empty() && rows.len() < 16 {
                // Prefer a space, falling back to a whole grapheme for long
                // words and scripts without spaces. Bound each shaping probe.
                let ends: Vec<_> = rest.grapheme_indices(true).take(256).map(|(i, g)| i + g.len()).collect();
                let last = *ends.last().unwrap();
                let full = fonts.shape(&font, &rest[..last]);
                let end = if full.width <= width {
                    last
                } else {
                    let fits = ends.partition_point(|&end| fonts.shape(&font, &rest[..end]).width <= width);
                    let limit = ends[fits.saturating_sub(1)];
                    if rest[limit..].starts_with(char::is_whitespace) {
                        limit
                    } else {
                        rest[..limit].rfind([' ', '\t']).unwrap_or(limit)
                    }
                };
                rows.push(if end == last { full } else { fonts.shape(&font, &rest[..end]) });
                rest = rest[end..].trim_ascii_start();
            }
            if rows.len() == 16 {
                break;
            }
        }
        Self { font, width, rows }
    }
}

impl Caption {
    pub(super) fn new(text: String) -> Self {
        Self { text, layout: RefCell::default() }
    }

    pub(super) fn draw(
        &self,
        area: Area,
        radii: Radii,
        bar: f32,
        style: &ComputedStyle,
        fonts: &Fonts,
        items: &mut Vec<DisplayItem>,
    ) {
        let [x, y, width, height] = area;
        let available = height - bar;
        if width <= 0.0 || available <= 0.0 {
            return;
        }
        let size = (height * 0.05).max(12.0 * style.scale).min(available * 0.6);
        let font = FontRequest {
            families: [FontFamily::SystemUi, FontFamily::SansSerif].into(),
            weight: 400,
            style: FontStyle::Normal,
            stretch: 100,
            options: None,
            size,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            vertical: None,
            ..style.font()
        };
        let metrics = fonts.metrics(&font);
        let step = (metrics.ascent + metrics.descent).max(1.25 * size);
        let limit = width * 0.9;
        let mut cache = self.layout.borrow_mut();
        if cache.as_ref().is_none_or(|lines| lines.width != limit || lines.font != font) {
            *cache = Some(Lines::new(font, limit, fonts, &self.text));
        }
        let rows = &cache.as_ref().unwrap().rows;
        let count = rows.len().min((available * 0.95 / step).floor() as usize);
        if count == 0 {
            return;
        }
        let mut top = y + available * 0.95 - step * count as f32;
        items.push(DisplayItem::PushClip { rect: area, radii });
        for shaped in &rows[..count] {
            let left = x + (width - shaped.width) * 0.5;
            let rect = [left - size * 0.25, top, shaped.width + size * 0.5, step];
            let color = Color { r: 0, g: 0, b: 0, a: 204 };
            items.push(DisplayItem::Rect { rect, radii: Radii::default(), color });
            let baseline = top + (step + metrics.ascent - metrics.descent) * 0.5;
            items.push(DisplayItem::Text {
                shaped: shaped.clone(),
                origin: [left, baseline.round()],
                size,
                color: Color::WHITE,
                blur: None,
            });
            top += step;
        }
        items.push(DisplayItem::Pop);
    }
}
