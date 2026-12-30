//! Horizontal WebVTT text over the film, below the native controls. These
//! display items have no hit regions and are never part of the decoded frame.

use super::Area;
use spook_css::{Color, ComputedStyle, FontFamily, FontRequest, FontStyle};
use spook_graphics::{DisplayItem, Radii};
use spook_html::webvtt::{self, MAX_CAPTION_ROWS, Settings};
use spook_text::{Fonts, ShapedText, TextShaper};
use std::cell::RefCell;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Caption {
    pub cues: Vec<webvtt::Caption>,
    // Moving the controls or refreshing their clock needn't reshape the cue.
    layout: RefCell<Option<Lines>>,
}

struct Lines {
    font: FontRequest,
    width: f32,
    boxes: Vec<CueBox>,
}

struct CueBox {
    span: Span,
    rows: Vec<Arc<ShapedText>>,
}

/// Horizontal coordinates are relative to the video, even for RTL text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    left: f32,
    width: f32,
    align: f32,
}

impl Span {
    fn new(settings: &Settings, text: &str, width: f32) -> Self {
        let rtl = spook_dom::first_strong(text.chars()).unwrap_or(false);
        let align = match (settings.align, rtl) {
            ("left", _) | ("start", false) | ("end", true) => 0.0,
            ("right", _) | ("end", false) | ("start", true) => 1.0,
            _ => 0.5,
        };
        let auto = match settings.align {
            "left" => 0.0,
            "right" => 100.0,
            _ => 50.0,
        };
        let position = settings.position.unwrap_or(auto) as f32 / 100.0;
        let anchor = match settings.position_align {
            "line-left" => 0.0,
            "line-right" => 1.0,
            "center" => 0.5,
            _ => align,
        };
        let maximum = if anchor == 0.0 {
            1.0 - position
        } else if anchor == 1.0 {
            position
        } else {
            2.0 * position.min(1.0 - position)
        };
        let size = (settings.size as f32 / 100.0).min(maximum);
        Self { left: (position - size * anchor) * width, width: size * width, align }
    }

    /// Try a bounded number of line steps, or the nearest free edge for a
    /// percentage cue. Never walk from a script-supplied offscreen line.
    fn place(
        &self,
        s: &Settings,
        step: f32,
        height: f32,
        [viewport, available]: [f32; 2],
        used: &[Area],
    ) -> Option<Area> {
        let bottom = available - height;
        let overlaps = |&[x, _, w, _]: &Area| self.left < x + w && x < self.left + self.width;
        let fit = |top: f32| {
            let free = used.iter().all(|rect| {
                !overlaps(rect) || top + height <= rect[1] || rect[1] + rect[3] <= top
            });
            (top >= 0.0 && top <= bottom && free).then_some([self.left, top, self.width, height])
        };
        if s.snap_to_lines {
            let line = (s.line.unwrap_or(-1.0) + 0.5).floor() as f32;
            let from_end = line < 0.0;
            let top = if from_end { available + step * line } else { step * line };
            let top = top.clamp(0.0, bottom.max(0.0));
            let delta = if from_end { -step } else { step };
            return [delta, -delta].into_iter().find_map(|dy| {
                (0..=MAX_CAPTION_ROWS).find_map(|i| fit(top + dy * i as f32))
            });
        }
        let line = s.line.filter(|v| (0.0..=100.0).contains(v)).unwrap_or(100.0) as f32;
        let offset = match s.line_align {
            "center" => height * 0.5,
            "end" => height,
            _ => 0.0,
        };
        let top = (viewport * (line / 100.0) - offset).clamp(0.0, bottom.max(0.0));
        fit(top).or_else(|| {
            used.iter()
                .filter(|rect| overlaps(rect))
                .flat_map(|rect| [rect[1] - height, rect[1] + rect[3]])
                .filter_map(fit)
                .min_by(|a, b| (a[1] - top).abs().total_cmp(&(b[1] - top).abs()))
        })
    }
}

impl Lines {
    fn new(font: FontRequest, width: f32, fonts: &Fonts, cues: &[webvtt::Caption]) -> Self {
        let mut boxes = Vec::new();
        let mut remaining = MAX_CAPTION_ROWS;
        for cue in cues {
            if remaining == 0 {
                break;
            }
            let span = Span::new(&cue.settings, &cue.text, width);
            let rows = Self::wrap(&font, span.width, fonts, &cue.text, remaining);
            remaining -= rows.len();
            boxes.push(CueBox { span, rows });
        }
        Self { font, width, boxes }
    }

    fn wrap(
        font: &FontRequest,
        width: f32,
        fonts: &Fonts,
        text: &str,
        limit: usize,
    ) -> Vec<Arc<ShapedText>> {
        let mut rows = Vec::new();
        if width <= 0.0 {
            return rows;
        }
        for line in text.lines() {
            let mut rest = line.trim_ascii();
            while !rest.is_empty() && rows.len() < limit {
                // Prefer a space, falling back to a whole grapheme for long
                // words and scripts without spaces. Bound each shaping probe.
                let ends: Vec<_> = rest.grapheme_indices(true).take(256).map(|(i, g)| i + g.len()).collect();
                let last = *ends.last().unwrap();
                let full = fonts.shape(font, &rest[..last]);
                let end = if full.width <= width {
                    last
                } else {
                    let fits = ends.partition_point(|&end| fonts.shape(font, &rest[..end]).width <= width);
                    let limit = ends[fits.saturating_sub(1)];
                    if rest[limit..].starts_with(char::is_whitespace) {
                        limit
                    } else {
                        rest[..limit].rfind([' ', '\t']).unwrap_or(limit)
                    }
                };
                rows.push(if end == last { full } else { fonts.shape(font, &rest[..end]) });
                rest = rest[end..].trim_ascii_start();
            }
            if rows.len() == limit {
                break;
            }
        }
        rows
    }
}

impl Caption {
    pub(super) fn new(cues: Vec<webvtt::Caption>) -> Self {
        Self { cues, layout: RefCell::default() }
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
        let mut cache = self.layout.borrow_mut();
        if cache.as_ref().is_none_or(|lines| lines.width != width || lines.font != font) {
            *cache = Some(Lines::new(font, width, fonts, &self.cues));
        }
        let mut used = Vec::new();
        items.push(DisplayItem::PushClip { rect: area, radii });
        for (cue, layout) in self.cues.iter().zip(&cache.as_ref().unwrap().boxes) {
            let span = layout.span;
            let count = layout.rows.len().min((available / step).floor() as usize);
            if count == 0 {
                continue;
            }
            let h = step * count as f32;
            let Some(rect) = span.place(&cue.settings, step, h, [height, available], &used) else {
                continue;
            };
            used.push(rect);
            let mut top = y + rect[1];
            let clip = [x + span.left, top, span.width, h];
            items.push(DisplayItem::PushClip { rect: clip, radii: Radii::default() });
            for shaped in &layout.rows[..count] {
                let left = clip[0] + (span.width - shaped.width) * span.align;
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
        items.push(DisplayItem::Pop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_anchor_limits_size_independently_of_text_alignment() {
        let mut s = Settings { position: Some(25.0), align: "right", ..Settings::default() };
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 0.0, width: 50.0, align: 1.0 });
        s.position_align = "center";
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 0.0, width: 100.0, align: 1.0 });
        s.position_align = "line-left";
        s.size = 50.0;
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 50.0, width: 100.0, align: 1.0 });
        s.size = 0.0;
        assert_eq!(Span::new(&s, "A", 200.0).width, 0.0);
    }

    #[test]
    fn logical_alignment_uses_the_first_strong_character() {
        let mut s = Settings { align: "start", size: 25.0, ..Settings::default() };
        assert_eq!(Span::new(&s, "1. שלום", 100.0), Span { left: 25.0, width: 25.0, align: 1.0 });
        assert_eq!(Span::new(&s, "1. Hello", 100.0), Span { left: 50.0, width: 25.0, align: 0.0 });
        s.align = "end";
        assert_eq!(Span::new(&s, "مرحبا", 100.0).align, 0.0);
    }

    #[test]
    fn snapped_boxes_stack_only_where_their_horizontal_spans_intersect() {
        let mut s = Settings { size: 50.0, align: "left", ..Settings::default() };
        let span = Span::new(&s, "A", 100.0);
        let place = |span: Span, s: &Settings, used: &[Area]| span.place(s, 10.0, 10.0, [60.0, 30.0], used);
        let first = place(span, &s, &[]).unwrap();
        assert_eq!(first, [0.0, 20.0, 50.0, 10.0]);
        let second = place(span, &s, &[first]).unwrap();
        assert_eq!(second[1], 10.0);
        s.align = "right";
        assert_eq!(place(Span::new(&s, "B", 100.0), &s, &[first]).unwrap()[1], 20.0);
        s.line = Some(0.0);
        let third = place(span, &s, &[]).unwrap();
        assert_eq!(third[1], 0.0);
        s.line = Some(f64::MAX);
        assert_eq!(place(span, &s, &[first, second, third]), None);
        assert_eq!(place(span, &s, &[first, second]), Some(third));
    }

    #[test]
    fn percentage_lines_anchor_the_whole_box_and_respect_controls() {
        let mut s = Settings { snap_to_lines: false, line: Some(50.0), ..Settings::default() };
        let span = Span::new(&s, "A", 100.0);
        let place = |s: &Settings, used: &[Area]| span.place(s, 10.0, 20.0, [100.0, 80.0], used).unwrap();
        assert_eq!(place(&s, &[])[1], 50.0);
        s.line_align = "center";
        let middle = place(&s, &[]);
        assert_eq!(middle[1], 40.0);
        assert_eq!(place(&s, &[middle])[1], 20.0);
        s.line_align = "end";
        assert_eq!(place(&s, &[])[1], 30.0);
        s.line = Some(-3.0);
        assert_eq!(place(&s, &[])[1], 60.0);
    }
}
