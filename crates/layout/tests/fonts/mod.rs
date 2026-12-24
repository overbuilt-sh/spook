//! A font for tests.

use spook_text::{FontMetrics, FontRequest, ShapedText, TextShaper};
use std::sync::Arc;

/// Every character is half an em wide; lines are exactly one em tall.
pub struct FixedFont;

impl TextShaper for FixedFont {
    fn metrics(&self, font: &FontRequest) -> FontMetrics {
        let size = font.size;
        FontMetrics {
            ascent: size * 0.75,
            descent: size * 0.25,
            line_gap: 0.0,
            x_height: size / 2.0,
            cap_height: size * 0.75,
            underline: [size * 0.1, 1.0],
            sunk: 0.0,
        }
    }
    fn shape_in(&self, font: &FontRequest, text: &str, _: Option<bool>) -> Arc<ShapedText> {
        Arc::new(ShapedText {
            width: text.chars().count() as f32 * (font.size / 2.0 + font.letter_spacing),
            ..ShapedText::default()
        })
    }
}
