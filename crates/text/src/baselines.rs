//! The lines that a font has besides the baseline:
//! <https://learn.microsoft.com/en-us/typography/opentype/spec/baselinetags>

use crate::FontMetrics;
use skrifa::Font;
use skrifa::raw::TableProvider;
use skrifa::raw::tables::base::{BaseAxis, BaseInstance, baseline_tags as tags};
use skrifa::raw::types::Tag;

/// How far lines in a font are above the baseline that text is placed at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Baselines {
    pub alphabetic: f32,
    pub middle: f32,
    pub central: f32,
    pub mathematical: f32,
    pub hanging: f32,
    /// The top and the bottom of the room for an ideograph, and of its ink.
    pub ideographic: [f32; 2],
    pub ink: [f32; 2],
}

impl Baselines {
    /// What the lines would be in a font that does not say it.
    pub fn new(metrics: &FontMetrics) -> Self {
        let FontMetrics { ascent, descent, x_height, sunk, .. } = *metrics;
        Self {
            alphabetic: -sunk,
            middle: x_height / 2.0 - sunk,
            central: (ascent - descent) / 2.0,
            mathematical: (ascent + sunk) / 2.0 - sunk,
            hanging: (ascent + sunk) * 0.8 - sunk,
            ideographic: [ascent, -descent],
            ink: [ascent, -descent],
        }
    }

    /// Takes what the font says instead. `scale` is the size of its units.
    pub(crate) fn read(&mut self, font: &Font, scale: f32, sunk: f32) {
        let Ok(table) = font.tables().base() else { return };
        let table = BaseInstance::new(table);
        let line = |tag| {
            let at = table.baseline(tag, BaseAxis::Horizontal, Tag::new(b"latn"))?;
            Some(at.to_f64() as f32 * scale - sunk)
        };
        let take = |own: &mut f32, tag| *own = line(tag).unwrap_or(*own);
        take(&mut self.hanging, tags::HANGING);
        take(&mut self.mathematical, tags::MATH);
        let [top, bottom] = [tags::IDEO_EMBOX_TOP_OR_RIGHT, tags::IDEO_EMBOX_BOTTOM_OR_LEFT].map(line);
        if top.is_some() || bottom.is_some() {
            take(&mut self.ideographic[0], tags::IDEO_EMBOX_TOP_OR_RIGHT);
            take(&mut self.ideographic[1], tags::IDEO_EMBOX_BOTTOM_OR_LEFT);
            self.ink = self.ideographic;
            self.central = (self.ideographic[0] + self.ideographic[1]) / 2.0;
        }
        take(&mut self.ink[0], tags::IDEO_FACE_TOP_OR_RIGHT);
        take(&mut self.ink[1], tags::IDEO_FACE_BOTTOM_OR_LEFT);
        if let Some(alphabetic) = line(tags::ROMAN) {
            self.middle += (alphabetic - self.alphabetic) / 2.0;
            self.alphabetic = alphabetic;
        }
    }
}
