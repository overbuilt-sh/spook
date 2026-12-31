//! WebVTT text over the film, below the native controls. These
//! display items have no hit regions and are never part of the decoded frame.

use super::Area;
use spook_css::background::Shadow;
use spook_css::decoration::{LineStyle, TextDecoration, Thickness};
use spook_css::text::Spaces;
use spook_css::writing::Orientation;
use spook_css::{Color, ComputedStyle, CueClasses, CueStyle, FontFamily, FontRequest, FontStyle, Viewport};
use spook_css::{LineHeight, WhiteSpace};
use spook_graphics::{DisplayItem, Radii};
use spook_html::webvtt::{self, CaptionStyle, MAX_CAPTION_ROWS, Settings};
use spook_text::{FontMetrics, Fonts, ShapedText, TextShaper, words};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

pub(super) type TrackCue = (webvtt::Caption, CueClasses);

pub(super) struct Caption {
    cues: Vec<TrackCue>,
    // Moving the controls or refreshing their clock needn't reshape the cue.
    layout: RefCell<Option<Lines>>,
    previous: RefCell<Option<Previous>>,
    pending_controls: Cell<bool>,
}

/// A page may advance its timeline before the first paint. Keep at most one
/// preceding sample so surviving cues can inherit their original positions.
struct Previous {
    cues: Vec<TrackCue>,
    layout: Option<Lines>,
    controls: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    width: f32,
    height: f32,
    step: f32,
    bar: f32,
}

struct Lines {
    viewport: Viewport,
    font: FontRequest,
    classes: CueClasses,
    geometry: Geometry,
    boxes: Vec<CueBox>,
    paint_order: Vec<usize>,
}

struct CueBox {
    shadows: Option<Vec<Shadow>>,
    root: CueStyle,
    span: Span,
    rows: Vec<Row>,
    placed: Option<Area>,
    region_clip: Option<Area>,
}

impl CueBox {
    fn visible(&self) -> Option<Area> {
        let [x, top, width, height] = self.placed?;
        let Some([rx, y, w, h]) = self.region_clip else { return self.placed };
        let left = x.max(rx);
        let right = (x + width).min(rx + w);
        let start = top.max(y);
        let end = (top + height).min(y + h);
        (right > left && end > start).then_some([left, start, right - left, end - start])
    }
}

impl Geometry {
    fn region(self, region: webvtt::CaptionRegion) -> Area {
        // WebVTT §7.1 anchors the declared region (6vh per line), not
        // the shaped rows. Compute the bottom directly so even very large
        // line counts keep a 100% anchor exactly on the requested point.
        let [vx, vy] = region.viewport_anchor;
        let [rx, ry] = region.region_anchor;
        let w = f64::from(self.width) * region.width / 100.0;
        let h = f64::from(self.height) * 0.06 * f64::from(region.lines);
        let x = (f64::from(self.width) * vx - w * rx) / 100.0;
        let bottom = (f64::from(self.height) * vy + h * (100.0 - ry)) / 100.0;
        let mut end = bottom;
        if self.bar > 0.0 && bottom <= f64::from(self.height) {
            end = end.min(f64::from(self.height - self.bar));
        }
        // Only the bottom-aligned rows can paint. Bound their window after
        // anchoring, independently of the number of other regions.
        let slots = (region.lines as usize).min(MAX_CAPTION_ROWS);
        // Move both edges above the controls. Keeping the authored top while
        // raising only the bottom can erase a region shorter than the bar.
        let start = end - h.min(f64::from(self.step) * slots as f64);
        [x as f32, start as f32, w as f32, (end - start).max(0.0) as f32]
    }

    fn clip_region(self, [x, y, w, h]: Area) -> Area {
        let left = x.max(0.0);
        let top = y.max(0.0);
        let right = (x + w).min(self.width);
        let bottom = (y + h).min(self.height - self.bar);
        [left, top, (right - left).max(0.0), (bottom - top).max(0.0)]
    }
}

struct Run {
    x: f32,
    advance: f32,
    annotation: bool,
    shaped: Arc<ShapedText>,
    bytes: usize,
    style: CaptionStyle,
    scoped: CueStyle,
    underline: Option<[f32; 2]>,
}

struct Row {
    runs: Vec<Run>,
    width: f32,
    ruby: bool,
    rtl: bool,
}

fn styled_font(base: &FontRequest, style: CaptionStyle, scoped: CueStyle) -> FontRequest {
    FontRequest {
        weight: scoped.weight.unwrap_or_else(|| if style.bold { base.weight.max(700) } else { base.weight }),
        style: scoped.slant.unwrap_or(if style.italic { FontStyle::Italic } else { base.style }),
        ..base.clone()
    }
}

#[derive(Clone, Copy)]
struct Styled<'a> {
    cue: &'a webvtt::Caption,
    ruby: &'a [webvtt::CaptionRuby],
    base: CueStyle,
    spans: &'a [CueStyle],
}

#[derive(Clone, Copy)]
enum Pass {
    Background,
    Shadow(Shadow),
    Foreground,
}

struct Ink<'a> {
    shadows: &'a [Shadow],
    size: f32,
    color: Color,
    metrics: FontMetrics,
    decoration: Option<&'a TextDecoration>,
}

impl Ink<'_> {
    fn passes(&self) -> impl Iterator<Item = Pass> {
        std::iter::once(Pass::Background)
            .chain(self.shadows.iter().take(CueClasses::MAX_SHADOWS).rev().copied().map(Pass::Shadow))
            .chain(std::iter::once(Pass::Foreground))
    }

    /// Keep patterns continuous across inline style changes. The cue clip
    /// bounds the strokes, including the peaks of wavy lines.
    fn decorate(&self, [x, top, width, height]: Area, baseline: f32, items: &mut Vec<DisplayItem>) {
        let Some(d) = self.decoration else { return };
        let color = d.color.unwrap_or(self.color);
        if color.a == 0 || width <= 0.0 {
            return;
        }
        let thickness = match &d.thickness {
            Thickness::Auto => self.size / 16.0,
            Thickness::FromFont => self.metrics.underline[1],
            Thickness::Length(length) => length.resolve(self.size),
        };
        let double = d.style == LineStyle::Double;
        let thickness = thickness.floor().max(1.0).min(if double { height / 3.0 } else { height });
        let extent = if double { 3.0 * thickness } else { thickness };
        let mut line = |y: f32| {
            let y = y.round().max(top).min(top + height - extent);
            let rect = [x, y, width, thickness];
            match d.style {
                LineStyle::Solid | LineStyle::Double => {
                    items.push(DisplayItem::Rect { rect, radii: Radii::default(), color });
                    if double {
                        let rect = [x, y + 2.0 * thickness, width, thickness];
                        items.push(DisplayItem::Rect { rect, radii: Radii::default(), color });
                    }
                }
                style => items.push(DisplayItem::Line { rect, style, color, skip: None }),
            }
        };
        if d.lines.under {
            line(baseline + self.metrics.underline[0].max(1.0));
        }
        if d.lines.over {
            line(baseline - self.metrics.ascent - extent);
        }
        if d.lines.through {
            line(baseline - (self.metrics.x_height + extent) * 0.5);
        }
    }
}

impl Row {
    fn cost(rows: &[Self]) -> usize {
        rows.len() + rows.iter().filter(|row| row.ruby).count()
    }

    /// `start` is in the decoded cue; grapheme ends are relative to this row.
    /// Keep a cluster together using the style of its first code point.
    fn shape(
        fonts: &Fonts,
        base: &FontRequest,
        Styled { cue, spans, base: bare, ruby }: Styled<'_>,
        start: usize,
        ends: &[usize],
    ) -> Self {
        let len = *ends.last().unwrap();
        let text = &cue.text[start..start + len];
        let mut runs: Vec<Run> = Vec::new();
        let mut width = 0.0;
        let mut paired = false;
        let mut from = 0;
        let mut pairs = ruby.iter().filter(|p| p.start >= start && p.end <= start + len).peekable();
        let mut first = 0;
        let mut split = 0;
        let mut base_width = 0.0;
        let mut append = |to: usize, style: CaptionStyle, scoped: CueStyle| {
            while from < to {
                let pair = pairs.peek().copied();
                let at = start + from;
                let mut end = to;
                let mut annotation = false;
                if let Some(p) = pair {
                    if at == p.start {
                        first = runs.len();
                    }
                    if at == p.annotation {
                        split = runs.len();
                        base_width = width;
                        width = runs[first].x;
                    }
                    annotation = at >= p.annotation;
                    let next = if at < p.start {
                        p.start
                    } else if annotation {
                        p.end
                    } else {
                        p.annotation
                    };
                    end = end.min(next - start);
                }
                let mut font = styled_font(base, style, scoped);
                if annotation {
                    font.size *= 0.5;
                }
                let shaped = fonts.shape(&font, &text[from..end]);
                let under = scoped.underline.unwrap_or(style.underline);
                let underline = under.then(|| fonts.metrics(&font).underline);
                let advance = shaped.width;
                let bytes = end - from;
                runs.push(Run { x: width, advance, annotation, shaped, bytes, style, scoped, underline });
                width += advance;
                from = end;
                if pair.is_some_and(|p| start + end == p.end) {
                    // Center both sequences in one indivisible inline box.
                    // Only its last run advances a wrapping probe.
                    let right = width.max(base_width);
                    let advance = right - runs[first].x;
                    for run in &mut runs[first..split] {
                        run.x += (right - base_width) * 0.5;
                        run.advance = 0.0;
                    }
                    for run in &mut runs[split..] {
                        run.x += (right - width) * 0.5;
                        run.advance = 0.0;
                    }
                    runs.last_mut().unwrap().advance = advance;
                    width = right;
                    paired = true;
                    pairs.next();
                }
            }
        };
        let boundary = |at: usize| {
            if at <= start {
                return 0;
            }
            let i = ends.partition_point(|&end| end < at - start);
            ends.get(i).copied().unwrap_or(len)
        };
        let plain = CaptionStyle::default();
        for (span, &scoped) in cue.spans.iter().zip(spans) {
            if span.range.start >= start + len {
                break;
            }
            if span.range.end > start && (span.style != plain || scoped != bare) {
                append(boundary(span.range.start), plain, bare);
                append(boundary(span.range.end), span.style, scoped);
            }
        }
        append(len, plain, bare);
        Self { runs, width, ruby: paired, rtl: false }
    }

    /// Width probes reuse whole runs. Only the run cut by the proposed break
    /// needs shaping again, since its final glyphs can change at a line end.
    fn prefix_width(&self, fonts: &Fonts, base: &FontRequest, mut prefix: &str) -> f32 {
        let mut width = 0.0;
        for run in &self.runs {
            if prefix.is_empty() {
                break;
            }
            if prefix.len() < run.bytes {
                let font = styled_font(base, run.style, run.scoped);
                return width + fonts.shape(&font, prefix).width;
            }
            width += run.advance;
            prefix = &prefix[run.bytes..];
        }
        width
    }

    fn backgrounds(&self, [x, y, _, step]: Area, items: &mut Vec<DisplayItem>) {
        let visible = self.runs.iter().filter(|r| r.scoped.visible != Some(false));
        // A shaping break inside a span is not a painted edge. Join only
        // contiguous fragments of the same row and ruby level.
        let mut backgrounds = visible
            .filter_map(|run| {
                let color = run.scoped.background.filter(|c| c.a != 0)?;
                Some((run, color))
            })
            .peekable();
        while let Some((run, color)) = backgrounds.next() {
            let (top, height) = if run.annotation { (y - step * 0.5, step * 0.5) } else { (y, step) };
            let mut end = run.x + run.shaped.width;
            while let Some((next, _)) = backgrounds
                .next_if(|(next, fill)| *fill == color && next.annotation == run.annotation && next.x == end)
            {
                end = next.x + next.shaped.width;
            }
            let rect = [x + run.x, top, end - run.x, height];
            items.push(DisplayItem::Rect { rect, radii: Radii::default(), color });
        }
    }

    #[cfg(test)]
    fn draw(&self, area: Area, baseline: f32, ink: &Ink, items: &mut Vec<DisplayItem>) {
        for pass in ink.passes() {
            self.draw_pass(area, baseline, ink, pass, items);
        }
    }

    fn draw_pass(&self, area: Area, baseline: f32, ink: &Ink, pass: Pass, items: &mut Vec<DisplayItem>) {
        if matches!(pass, Pass::Background) {
            return self.backgrounds(area, items);
        }
        let [x, y, _, step] = area;
        let geometry = |run: &Run| {
            if run.annotation {
                let height = step * 0.5;
                let top = y - height;
                (top, height, (top + (baseline - y) * 0.5).round(), ink.size * 0.5)
            } else {
                (y, step, baseline, ink.size)
            }
        };
        let visible = self.runs.iter().filter(|r| r.scoped.visible != Some(false));
        if let Pass::Shadow(shadow) = pass {
            let [dx, dy] = shadow.offset;
            if !dx.is_finite() || !dy.is_finite() || !shadow.blur.is_finite() {
                return;
            }
            for run in visible {
                let color = shadow.color.or(run.scoped.color).unwrap_or(ink.color);
                if color.a == 0 {
                    continue;
                }
                let (_, _, base, size) = geometry(run);
                items.push(DisplayItem::Text {
                    shaped: run.shaped.clone(),
                    origin: [x + run.x + dx, base + dy],
                    size,
                    color,
                    blur: Some(shadow.blur.clamp(0.0, 16.0)),
                });
            }
            return;
        }
        let underlined = ink.decoration.is_some_and(|d| d.lines.under);
        let gaps = self.runs.iter().any(|r| !r.annotation && r.scoped.visible == Some(false));
        for run in visible {
            let left = x + run.x;
            if gaps && !run.annotation {
                ink.decorate([left, y, run.shaped.width, step], baseline, items);
            }
            let (top, height, baseline, size) = geometry(run);
            let bottom = top + height;
            let color = run.scoped.color.unwrap_or(ink.color);
            if color.a == 0 {
                continue;
            }
            items.push(DisplayItem::Text {
                shaped: run.shaped.clone(),
                origin: [left, baseline],
                size,
                color,
                blur: None,
            });
            if !underlined && let Some([offset, thickness]) = run.underline {
                let thickness = thickness.max(1.0);
                let y = (baseline + offset.max(1.0)).round().min(bottom - thickness);
                let rect = [left, y, run.shaped.width, thickness];
                items.push(DisplayItem::Rect { rect, radii: Radii::default(), color });
            }
        }
        if !gaps {
            ink.decorate(area, baseline, items);
        }
    }
}

/// Horizontal coordinates are relative to the video, even for RTL text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    left: f32,
    width: f32,
    align: &'static str,
}

impl Span {
    /// Work in inline/block coordinates, converting the bounded list of
    /// previously placed boxes from physical video coordinates. Only snapped
    /// rl lines count from the right; percentages always measure from left.
    fn place_columns(&self, s: &Settings, extent: f32, g: Geometry, used: &[Area]) -> Option<Area> {
        let reverse = s.snap_to_lines && s.vertical == "rl";
        let block = |x: f32, w: f32| if reverse { g.width - x - w } else { x };
        let obstacles: Vec<_> = used.iter().map(|&[x, y, w, h]| [y, block(x, w), h, w]).collect();
        let grid = Geometry { width: g.height - g.bar, height: g.width, step: g.step, bar: 0.0 };
        let [y, x, h, w] = self.place(s, extent, grid, &obstacles)?;
        Some([block(x, w), y, w, h])
    }

    fn alignment(align: &str, rtl: bool) -> f32 {
        match (align, rtl) {
            ("left", _) | ("start", false) | ("end", true) => 0.0,
            ("right", _) | ("end", false) | ("start", true) => 1.0,
            _ => 0.5,
        }
    }

    fn offset(self, row: &Row) -> f32 {
        (self.width - row.width) * Self::alignment(self.align, row.rtl)
    }

    #[cfg(test)]
    fn new(settings: &Settings, text: &str, width: f32) -> Self {
        let cue = webvtt::Caption::parse(text, Settings::default());
        Self::anchored(settings, cue.rtl[0], width)
    }

    fn position(settings: &Settings, rtl: bool) -> (f64, f64) {
        let align = settings.align;
        let auto = match settings.align {
            "left" => 0.0,
            "right" => 100.0,
            _ => 50.0,
        };
        let position = settings.position.unwrap_or(auto) / 100.0;
        let anchor = match settings.position_align {
            "line-left" => 0.0,
            "line-right" => 1.0,
            "center" => 0.5,
            _ => f64::from(Self::alignment(align, rtl)),
        };
        (position, anchor)
    }

    fn anchored(settings: &Settings, rtl: bool, width: f32) -> Self {
        let (position, anchor) = Self::position(settings, rtl);
        let maximum = if anchor == 0.0 {
            1.0 - position
        } else if anchor == 1.0 {
            position
        } else {
            2.0 * position.min(1.0 - position)
        };
        // Round only after applying the anchor, so e.g. 60% - 20% and
        // 40% produce the same edge for collision and distance comparisons.
        let size = (settings.size / 100.0).min(maximum);
        let left = ((position - size * anchor) * f64::from(width)) as f32;
        Self { left, width: (size * f64::from(width)) as f32, align: settings.align }
    }

    // WebVTT §7: region children stretch to the region width. Position
    // offsets that box after layout; only ordinary cues use maximum size.
    fn in_region(settings: &Settings, rtl: bool, [x, _, width, height]: Area) -> Self {
        let (position, anchor) = Self::position(settings, rtl);
        let left = x + ((position - anchor) * f64::from(width)) as f32;
        Self { left, width: if height > 0.0 { width } else { 0.0 }, align: settings.align }
    }

    /// Never walk from a script-supplied offscreen line.
    fn place(&self, s: &Settings, height: f32, geometry: Geometry, used: &[Area]) -> Option<Area> {
        let Geometry { width, height: viewport, step, bar } = geometry;
        let available = viewport - bar;
        let bottom = available - height;
        if bottom < 0.0 {
            return None;
        }
        if s.snap_to_lines {
            let line = (s.line.unwrap_or(-1.0) + 0.5).floor() as f32;
            let from_end = line < 0.0;
            // Controls obstruct the bottom of the full video grid. They do
            // not change the origin of negative lines or split a line step.
            let top = if from_end {
                // A ruby first line can be taller than subsequent lines.
                // Round the combined clearance once on that first-line grid.
                let mut first = ((height + bar) / step).floor();
                if viewport - first * step > bottom {
                    first += 1.0;
                }
                let last = (viewport / step).floor();
                if first > last {
                    return None;
                }
                viewport - (-line).clamp(first, last) * step
            } else {
                line.min((bottom / step).floor()) * step
            };
            let delta = if from_end { -step } else { step };
            // WebVTT §7.2 walks whole first-line steps, switching direction
            // only at the boundary. A multiline box can be blocked at more
            // grid points than there are rows. Jump past each obstruction
            // without skipping a possible fit or scanning the viewport.
            return [delta, -delta].into_iter().find_map(|dy| {
                let grid = |index: f64| (f64::from(top) + index * f64::from(dy)) as f32;
                let mut index = 0.0_f64;
                for _ in 0..=used.len() {
                    let y = grid(index);
                    if !(0.0..=bottom).contains(&y) {
                        return None;
                    }
                    let obstacle = used.iter().copied().find(|&[x, a, w, h]| {
                        self.left < x + w && self.left + self.width > x && y > a - height && y < a + h
                    });
                    let Some([_, a, _, h]) = obstacle else {
                        return Some([self.left, y, self.width, height]);
                    };
                    let edge = if dy > 0.0 { a + h } else { a - height };
                    let distance = (f64::from(edge) - f64::from(top)) / f64::from(dy);
                    // A fractional step can round onto the edge in display
                    // coordinates. Check that grid point before advancing.
                    index = distance.floor().max(index + 1.0);
                    let next = grid(index);
                    if (dy > 0.0 && next < edge) || (dy < 0.0 && next > edge) {
                        index += 1.0;
                    }
                }
                None
            });
        }
        let line = s.line.filter(|v| (0.0..=100.0).contains(v)).unwrap_or(100.0);
        let offset = match s.line_align {
            "center" => height * 0.5,
            "end" => height,
            _ => 0.0,
        };
        // Percentage anchors use the full video. Controls constrain the
        // available space without changing the authored point of reference.
        let target = (f64::from(viewport) * (line / 100.0) - f64::from(offset)) as f32;
        // Compare offsets from the same layout anchor before rounding any
        // obstacle edges to f32. Otherwise a fractional origin can make
        // equally distant moves appear shorter to the right or below.
        let (w, h) = (f64::from(self.width), f64::from(height));
        let (origin, target) = (f64::from(self.left), f64::from(target));
        let right = (f64::from(width) - w).max(0.0);
        let bottom = (f64::from(available) - h).max(0.0);
        let left = origin.clamp(0.0, right);
        let top = target.clamp(0.0, bottom);
        let placed = |x: f64, y: f64| [x as f32, y as f32, self.width, height];
        let free = |left: f64, top: f64| {
            used.iter().all(|r| {
                let [x, y, width, height] = r.map(f64::from);
                left <= x - w || left >= x + width || top <= y - h || top >= y + height
            })
        };
        if free(left, top) {
            return Some(placed(left, top));
        }

        // WebVTT §7.2: the closest free origin in each axis is either
        // the projected anchor or flush with an obstacle. Include corners
        // formed by different obstacles. At most (2 * MAX_CAPTION_ROWS + 1)²
        // candidates, independent of viewport dimensions.
        let xs = std::iter::once(left).chain(used.iter().flat_map(|r| {
            let x = f64::from(r[0]);
            [x - w, x + f64::from(r[2])]
        }));
        let ys = std::iter::once(top).chain(used.iter().flat_map(|r| {
            let y = f64::from(r[1]);
            [y - h, y + f64::from(r[3])]
        }));
        let mut best = None;
        for y in ys.filter(|y| (0.0..=bottom).contains(y)) {
            for x in xs.clone().filter(|x| (0.0..=right).contains(x)) {
                // Equal distances prefer the highest, then leftmost box.
                let distance = (x - origin).powi(2) + (y - target).powi(2);
                let score = if s.vertical.is_empty() { (distance, y, x) } else { (distance, x, y) };
                if best.is_none_or(|old| score < old) && free(x, y) {
                    best = Some(score);
                }
            }
        }
        // If no free position exists, keep the text visible above controls.
        Some(match best {
            None => placed(left, top),
            Some((_, y, x)) if s.vertical.is_empty() => placed(x, y),
            Some((_, y, x)) => placed(y, x),
        })
    }
}

fn whitespace(root: CueStyle) -> WhiteSpace {
    WhiteSpace { spaces: root.spaces.unwrap_or(Spaces::PreserveBreaks), wraps: root.wraps.unwrap_or(true) }
}

// Inline backgrounds stack rather than inherit. Flatten each fragment once,
// retaining alpha for the separate cue background and group opacity.
fn span_background(parent: Option<Color>, child: Option<Color>) -> Option<Color> {
    let (Some(back), Some(front)) = (parent, child) else { return child.or(parent) };
    if front.a == 0 {
        return Some(back);
    }
    if back.a == 255 {
        return Some(front.over(back));
    }
    let a = u32::from(front.a) * 255;
    let b = u32::from(back.a) * (255 - u32::from(front.a));
    let mix = |x, y| ((u32::from(x) * a + u32::from(y) * b + (a + b) / 2) / (a + b)) as u8;
    Some(Color {
        r: mix(front.r, back.r),
        g: mix(front.g, back.g),
        b: mix(front.b, back.b),
        a: ((a + b + 127) / 255) as u8,
    })
}

/// Transform decoded data only after the track and document cascade. Map
/// byte boundaries once so spans, timestamps and ruby stay on the same text.
fn formatted(cue: &webvtt::Caption, space: WhiteSpace) -> std::borrow::Cow<'_, webvtt::Caption> {
    use std::borrow::Cow;
    let collapse = space.collapses_spaces();
    let discard = space.spaces == Spaces::Discard;
    if !cue.text.contains('\t')
        && (space.preserves_newlines() || !cue.text.contains('\n'))
        && (!collapse || cue.ruby.is_empty() && !cue.text.contains("  "))
        && (!discard || !cue.text.contains(' '))
    {
        return Cow::Borrowed(cue);
    }
    let mut result = cue.clone();
    let mut offsets = vec![0; cue.text.len() + 1];
    // The reading is a separate inline context. Its padding must not
    // become a separator in the base text. Work on the original disjoint
    // ranges so the same byte map also fixes style and timestamp offsets.
    let mut skip = Vec::new();
    if collapse {
        for pair in &mut result.ruby {
            let base = &cue.text[pair.start..pair.annotation];
            let reading = &cue.text[pair.annotation..pair.end];
            let content = base.trim_matches([' ', '\t']);
            if content.is_empty() {
                continue;
            }
            pair.start = pair.annotation - base.trim_start_matches([' ', '\t']).len();
            let left = pair.start + content.len();
            let right = pair.end - reading.trim_start_matches([' ', '\t']).len();
            skip.push(left..right);
            let tail = pair.annotation + reading.trim_end_matches([' ', '\t']).len();
            skip.push(tail.max(right)..pair.end);
        }
    }
    let mut skip = skip.into_iter().peekable();
    let text = &mut result.text;
    text.clear();
    for (i, c) in cue.text.char_indices() {
        offsets[i] = text.len();
        while skip.peek().is_some_and(|range| range.end <= i) {
            skip.next();
        }
        if skip.peek().is_some_and(|range| range.contains(&i)) {
            continue;
        }
        match c {
            '\n' if space.preserves_newlines() => text.push('\n'),
            ' ' | '\t' | '\n' if discard || collapse && text.ends_with(' ') => {}
            ' ' | '\t' | '\n' => text.push(' '),
            _ => text.push(c),
        }
    }
    offsets[cue.text.len()] = text.len();
    result.spans.retain_mut(|span| {
        span.range = offsets[span.range.start]..offsets[span.range.end];
        !span.range.is_empty()
    });
    result.ruby.retain_mut(|pair| {
        pair.start = offsets[pair.start];
        pair.annotation = offsets[pair.annotation];
        pair.end = offsets[pair.end];
        pair.start < pair.annotation && pair.annotation < pair.end
    });
    if !space.preserves_newlines() {
        result.rtl[0] = cue.joined_rtl;
    }
    Cow::Owned(result)
}

impl Lines {
    fn new(
        font: FontRequest,
        geometry: Geometry,
        fonts: &Fonts,
        cues: &[TrackCue],
        classes: &CueClasses,
        viewport: Viewport,
        previous: Option<(&[TrackCue], &Lines)>,
    ) -> Self {
        let Geometry { width, height, step, bar } = geometry;
        let available = height - bar;
        let capacity = (available.max(0.0) / step).floor() as usize;
        // Reuse display state only in the same coordinate system. Exposing
        // controls can displace cues; removing controls leaves them in place.
        let previous = previous.filter(|(_, old)| {
            old.font == font
                && old.geometry.bar >= bar
                && old.geometry.width == width
                && old.geometry.height == height
                && old.geometry.step == step
        });
        let mut boxes = Vec::new();
        let mut used = Vec::new();
        let mut remaining = MAX_CAPTION_ROWS;
        for (cue, track) in cues {
            if remaining == 0 {
                break;
            }
            let rules = classes.with_track(&track.for_viewport(viewport));
            let root = rules.root_style();
            let raw = cue;
            let formatted = formatted(raw, whitespace(root));
            let cue = formatted.as_ref();
            let vertical = !cue.settings.vertical.is_empty();
            let region_clip = cue.region.map(|region| geometry.region(region));
            // Hiding controls exposes more inline space. Keep the previous
            // wrap width only for a surviving, successfully placed column box.
            let columns = previous.and_then(|(earlier, old)| {
                if !vertical || region_clip.is_some() || old.classes != *classes || old.viewport != viewport {
                    return None;
                }
                let index = earlier.iter().position(|(known, rules)| known == raw && rules == track)?;
                let prior = old.boxes.get(index)?;
                if Row::cost(&prior.rows) > remaining {
                    return None;
                }
                prior.placed.map(|rect| (prior.span, rect))
            });
            let span = match (region_clip, columns) {
                (Some(region), _) => Span::in_region(&cue.settings, cue.rtl[0], region),
                (_, Some((span, _))) => span,
                _ if vertical => {
                    let mut span = Span::anchored(&cue.settings, cue.rtl[0], height);
                    span.width = span.width.min(available.max(0.0));
                    span.left = span.left.min((available - span.width).max(0.0));
                    span
                }
                _ => Span::anchored(&cue.settings, cue.rtl[0], width),
            };
            let limit = if let Some(area) = region_clip {
                let [_, _, w, h] = geometry.clip_region(area);
                if w > 0.0 && h > 0.0 { remaining } else { 0 }
            } else if vertical {
                remaining.min((width / step).floor() as usize)
            } else {
                remaining.min(capacity)
            };
            let mut local_font;
            let face = if vertical || root.weight.is_some() || root.slant.is_some() {
                local_font = styled_font(&font, CaptionStyle::default(), root);
                if vertical {
                    local_font.vertical = Some(Orientation::Mixed);
                }
                &local_font
            } else {
                &font
            };
            let rows = Self::wrap(face, span.width, fonts, cue, limit, &rules);
            let cost = Row::cost(&rows);
            remaining -= cost;
            let placed = previous.filter(|_| region_clip.is_none()).and_then(|(earlier, old)| {
                if vertical {
                    let (_, rect) = columns?;
                    return (rect[2] == cost as f32 * step).then_some(rect);
                }
                // A timestamp can change ink without moving a surviving cue.
                // Recheck the row height below in case the font also changed.
                let index = earlier.iter().position(|(known, _)| {
                    known == raw
                        || cue.identity.is_some()
                            && known.region.is_none()
                            && known.identity == cue.identity
                            && known.settings == cue.settings
                            && known.rtl[0] == raw.rtl[0]
                            && known.text == raw.text
                })?;
                let prior = old.boxes.get(index)?;
                if whitespace(prior.root) != whitespace(root)
                    || prior.span != span
                    || (cue.settings.snap_to_lines
                        && prior.rows.first().map(|r| r.ruby) != rows.first().map(|r| r.ruby))
                {
                    return None;
                }
                let rect = prior.placed?;
                (rect[3] == cost as f32 * step).then_some(rect)
            });
            let shadows = rules.track_shadows(face.size);
            boxes.push(CueBox { root, shadows, span, rows, placed, region_clip });
        }
        // Fill each region from its bottom edge. Later cues occupy the
        // lowest rows; an overflowing older cue can remain partly visible.
        // Both the number of stacks and the total rows are bounded.
        let mut occupied = std::collections::HashMap::new();
        for (index, ((cue, _), layout)) in cues.iter().zip(&mut boxes).enumerate().rev() {
            let (Some(region), Some(area)) = (cue.region, layout.region_clip) else { continue };
            let [_, y, _, h] = area;
            // Clip after positioning: the viewport edge must not become
            // a new anchor for a partly offscreen stack.
            layout.region_clip = Some(geometry.clip_region(area));
            let (rows, first) = occupied.entry(region.identity).or_insert((0usize, index));
            *first = index;
            if *rows >= region.lines as usize || *rows as f32 * step >= h || layout.rows.is_empty() {
                continue;
            }
            let cost = Row::cost(&layout.rows);
            *rows += cost;
            let height = cost as f32 * step;
            let top = y + h - *rows as f32 * step;
            layout.placed = Some([layout.span.left, top, layout.span.width, height]);
            used.extend(layout.visible());
        }
        // A moved region can cover a surviving ordinary cue. Keep the old
        // placement only if it is still free, before placing new arrivals.
        for layout in &mut boxes {
            if layout.region_clip.is_none()
                && let Some([x, y, w, h]) = layout.placed
            {
                if used.iter().any(|&[a, b, c, d]| x < a + c && a < x + w && y < b + d && b < y + h) {
                    layout.placed = None;
                } else {
                    used.push([x, y, w, h]);
                }
            }
        }
        for ((cue, _), layout) in cues.iter().zip(&mut boxes) {
            if layout.region_clip.is_none() && layout.placed.is_none() && !layout.rows.is_empty() {
                let h = Row::cost(&layout.rows) as f32 * step;
                let first = if layout.rows[0].ruby { 2.0 * step } else { step };
                let grid = Geometry { step: first, ..geometry };
                layout.placed = if cue.settings.vertical.is_empty() {
                    layout.span.place(&cue.settings, h, grid, &used)
                } else {
                    layout.span.place_columns(&cue.settings, h, grid, &used)
                };
                used.extend(layout.placed);
            }
        }
        // Keep boxes indexed by cue for display-state reuse. Paint each
        // region as one subtree, even when its children interleave with
        // another region in the active cue list.
        let mut paint_order: Vec<_> = (0..boxes.len()).collect();
        paint_order.sort_by_key(|&i| cues[i].0.region.map_or(usize::MAX, |r| occupied[&r.identity].1));
        Self { viewport, font, geometry, classes: classes.clone(), boxes, paint_order }
    }

    /// Only complete boxes may enter placement. A rejected cue leaves the
    /// shared row allowance available for later cues.
    fn wrap(
        font: &FontRequest,
        width: f32,
        fonts: &Fonts,
        cue: &webvtt::Caption,
        limit: usize,
        classes: &CueClasses,
    ) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        if width <= 0.0 || limit == 0 {
            return rows;
        }
        // Resolve each bounded span once, outside width probes and balancing.
        let root = classes.root_style();
        let space = whitespace(root);
        let collapse = space.collapses_spaces();
        let inherited = CueStyle {
            visible: root.visible,
            underline: root.underline.filter(|&under| under && root.visible != Some(false)),
            ..CueStyle::default()
        };
        let base = classes.apply(inherited, &cue.language, &[]);
        let resolve = |span: &webvtt::CaptionSpan| {
            let mut language = cue.language.as_str();
            if span.scopes.is_empty() {
                return classes.apply_timed(inherited, language, &[], None, span.past);
            }
            let mut style = base;
            for (index, scope) in span.scopes.iter().enumerate() {
                language = scope.language.as_deref().unwrap_or(language);
                // Markup acts on inherited values before declarations on this
                // node. Leave absent values to styled_font and the inline flags
                // so they still use the actual cue face, including track rules.
                match scope.tag {
                    "b" => style.weight = style.weight.map(|weight| weight.max(700)),
                    "i" => style.slant = style.slant.map(|_| FontStyle::Italic),
                    "u" => style.underline = style.underline.map(|_| true),
                    _ => {}
                }
                let past = if index + 1 == span.scopes.len() { span.past } else { None };
                let voice = scope.voice.as_deref();
                // A visible child cannot resurrect a hidden ancestor's background.
                let parent = style.background.take().filter(|_| style.visible != Some(false));
                style = classes.apply_tag(style, scope.tag, language, &scope.classes, voice, past);
                style.background = span_background(parent, style.background);
            }
            style
        };
        let spans: Vec<_> = cue.spans.iter().map(resolve).collect();
        // Never split a grapheme or extend a shaping probe to fit ruby.
        // Unsupported pairs keep their ordinary inline text.
        let mut ruby = Vec::new();
        if cue.settings.vertical.is_empty() && !cue.ruby.is_empty() {
            let mut boundaries: Vec<_> = cue.text.grapheme_indices(true).map(|(i, _)| i).collect();
            boundaries.push(cue.text.len());
            for pair in &cue.ruby {
                if pair.start < pair.annotation
                    && pair.annotation < pair.end
                    && let Ok(start) = boundaries.binary_search(&pair.start)
                    && let Ok(end) = boundaries.binary_search(&pair.end)
                    && end - start <= 256
                    && boundaries.binary_search(&pair.annotation).is_ok()
                    && (!collapse || !cue.text[pair.start..pair.end].starts_with(' '))
                    && (!collapse || !cue.text[pair.start..pair.end].ends_with(' '))
                {
                    ruby.push(*pair);
                }
            }
        }
        let styled = Styled { cue, base, spans: &spans, ruby: &ruby };
        let mut remaining = limit.min(MAX_CAPTION_ROWS);
        let mut offset = 0;
        for (index, line) in cue.text.split_inclusive('\n').enumerate() {
            let start = offset;
            offset += line.len();
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = if collapse { line.trim_end_matches(' ') } else { line };
            let line_end = start + line.len();
            let line = if collapse { line.trim_start_matches(' ') } else { line };
            if line.is_empty() && offset == cue.text.len() && !cue.text.ends_with('\n') {
                break;
            }
            if line.is_empty() {
                if remaining == 0 {
                    return Vec::new();
                }
                remaining -= 1;
                rows.push(Row { runs: Vec::new(), width: 0.0, ruby: false, rtl: false });
                continue;
            }
            let first = rows.len();
            let mut breaks = Vec::new();
            let mut rest = line;
            while !rest.is_empty() {
                if remaining == 0 && (space.wraps || rows.len() == first) {
                    return Vec::new();
                }
                // Prefer a Unicode line break, then a grapheme boundary for
                // overflow-wrap: break-word. Bound each shaping probe.
                let start = line_end - rest.len();
                let mut ends: Vec<_> =
                    rest.grapheme_indices(true).take(256).map(|(i, g)| i + g.len()).collect();
                let legal = |end: usize| !ruby.iter().any(|p| p.start < start + end && start + end < p.end);
                while ends.last().is_some_and(|&end| !legal(end)) {
                    ends.pop();
                }
                let Some(&last) = ends.last() else { return Vec::new() };
                let full = Row::shape(fonts, font, styled, start, &ends);
                if !space.wraps {
                    // Keep the same 256-grapheme probes. Append subsequent
                    // chunks to one clipped row instead of soft wrapping.
                    if rows.len() == first {
                        let cost = 1 + usize::from(full.ruby);
                        if cost > remaining {
                            return Vec::new();
                        }
                        remaining -= cost;
                        rows.push(full);
                    } else {
                        let row = &mut rows[first];
                        if full.ruby && !row.ruby {
                            if remaining == 0 {
                                return Vec::new();
                            }
                            remaining -= 1;
                            row.ruby = true;
                        }
                        for mut run in full.runs {
                            run.x += row.width;
                            row.runs.push(run);
                        }
                        row.width += full.width;
                    }
                    rest = &rest[last..];
                    continue;
                }
                let end = if full.width <= width && last == rest.len() {
                    last
                } else {
                    let atomic;
                    let choices = if ruby.is_empty() {
                        &ends
                    } else {
                        atomic = ends.iter().copied().filter(|&i| legal(i)).collect::<Vec<_>>();
                        &atomic
                    };
                    let fits =
                        choices.partition_point(|&end| full.prefix_width(fonts, font, &rest[..end]) <= width);
                    // break-word cannot split a grapheme or ruby pair.
                    // Let one indivisible unit overflow the existing clip
                    // instead of dropping this cue and all its later lines.
                    let fits = fits.max(1);
                    // Most captions fit a single line. Only segment a paragraph
                    // when it actually needs a break, and reuse its offsets.
                    if breaks.is_empty() {
                        breaks.extend(linebreaks(line).map(|(at, _)| {
                            if collapse { line[..at].trim_end_matches(' ').len() } else { at }
                        }));
                        let words = words::breaks(line);
                        if !words.is_empty() {
                            breaks.extend(words);
                            breaks.sort_unstable();
                        }
                    }
                    let consumed = line.len() - rest.len();
                    choices[..fits]
                        .iter()
                        .rev()
                        .copied()
                        .find(|&i| breaks.binary_search(&(consumed + i)).is_ok())
                        .unwrap_or(choices[fits - 1])
                };
                let row = if end == last {
                    full
                } else {
                    let count = ends.partition_point(|&boundary| boundary <= end);
                    Row::shape(fonts, font, styled, start, &ends[..count])
                };
                let cost = 1 + usize::from(row.ruby);
                if cost > remaining {
                    return Vec::new();
                }
                remaining -= cost;
                rows.push(row);
                rest = &rest[end..];
                if collapse {
                    rest = rest.trim_start_matches(' ');
                }
            }
            let paragraph = &mut rows[first..];
            if collapse && paragraph.len() == 2 && line.len() <= 256 && !paragraph.iter().any(|row| row.ruby)
            {
                let start = line_end - line.len();
                Self::balance(font, fonts, styled, start, line, &breaks, paragraph);
            }
            // CSS plaintext resolves hard lines independently. Soft wraps
            // share the paragraph direction, even if they start with digits.
            for row in paragraph {
                row.rtl = cue.rtl[index];
                if row.rtl && row.runs.len() > 1 {
                    for run in &mut row.runs {
                        run.x = row.width - (run.x + run.shaped.width);
                    }
                    row.runs.reverse();
                }
            }
        }
        rows
    }

    /// For short two-line captions try the legal breaks bracketing the
    /// midpoint. Keep the greedy result unless the widest row gets shorter.
    fn balance(
        font: &FontRequest,
        fonts: &Fonts,
        cue: Styled<'_>,
        start: usize,
        line: &str,
        breaks: &[usize],
        rows: &mut [Row],
    ) {
        let widest = rows[0].width;
        if widest <= rows[1].width {
            return;
        }
        let split: usize = rows[0].runs.iter().map(|run| run.bytes).sum();
        let ends: Vec<_> = line.grapheme_indices(true).map(|(i, g)| i + g.len()).collect();
        let choices: Vec<_> = breaks
            .iter()
            .copied()
            .filter(|&i| i > 0 && i < split && ends.binary_search(&i).is_ok())
            .collect();
        let target = (widest + rows[1].width) * 0.5;
        let mid = choices.partition_point(|&i| rows[0].prefix_width(fonts, font, &line[..i]) < target);
        let mut best = widest;
        for &at in choices.iter().skip(mid.saturating_sub(1)).take(2) {
            let tail = line[at..].trim_start_matches(' ');
            let right_ends: Vec<_> = tail.grapheme_indices(true).map(|(i, g)| i + g.len()).collect();
            let right = Row::shape(fonts, font, cue, start + line.len() - tail.len(), &right_ends);
            let count = ends.partition_point(|&end| end <= at);
            let left = Row::shape(fonts, font, cue, start, &ends[..count]);
            let width = left.width.max(right.width);
            if width < best {
                best = width;
                rows[0] = left;
                rows[1] = right;
            }
        }
    }
}

impl Caption {
    pub(super) fn new(cues: Vec<TrackCue>) -> Self {
        Self {
            cues,
            layout: RefCell::default(),
            previous: RefCell::default(),
            pending_controls: Cell::new(false),
        }
    }

    pub(super) fn update(&mut self, cues: Vec<TrackCue>, controls: bool) -> bool {
        if self.cues == cues {
            return false;
        }
        let old = std::mem::replace(&mut self.cues, cues);
        let layout = self.layout.take();
        let controls = self.pending_controls.take() || controls;
        let survives = self.cues.iter().any(|cue| old.contains(cue));
        self.previous.replace(survives.then_some(Previous { cues: old, layout, controls }));
        true
    }

    pub(super) fn controls_hidden(&self) {
        self.pending_controls.set(true);
    }

    #[cfg(test)]
    fn draw(
        &self,
        area: Area,
        film: (Radii, Viewport),
        bar: f32,
        style: &ComputedStyle,
        fonts: &Fonts,
        items: &mut Vec<DisplayItem>,
    ) {
        self.draw_fitted(area, film, (bar, super::HEIGHT * style.scale), style, fonts, items);
    }

    pub(super) fn draw_fitted(
        &self,
        area: Area,
        (radii, viewport): (Radii, Viewport),
        (bar, overlap): (f32, f32),
        style: &ComputedStyle,
        fonts: &Fonts,
        items: &mut Vec<DisplayItem>,
    ) {
        let [x, y, width, height] = area;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        // The font is `5vh sans-serif` and nothing else, where 100vh are the
        // height of the film: https://w3c.github.io/webvtt/#applying-css-properties
        let default = height * 0.05;
        let parts = style.parts.as_deref();
        let cue = parts.and_then(|p| p.cue.as_deref());
        let classes = parts.map(|p| p.cue_classes.clone()).unwrap_or_default();
        let size = parts.filter(|p| p.cue_sized).and(cue).map_or(default, |c| c.font_size);
        if size <= 0.0 || size > height {
            self.layout.take();
            self.previous.take();
            self.pending_controls.set(false);
            return;
        }
        let font = FontRequest {
            families: parts
                .filter(|p| p.cue_family)
                .and(cue)
                .map_or_else(|| [FontFamily::SansSerif].into(), |c| c.font_family.clone()),
            weight: cue.map_or(400, |c| c.font_weight as u16),
            style: cue.map_or(FontStyle::Normal, |c| c.font_style),
            stretch: 100,
            options: None,
            size,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            vertical: None,
            ..style.font()
        };
        let metrics = fonts.metrics(&font);
        // Paint-only changes leave the shaped rows and placement intact.
        let ink = Ink {
            shadows: cue.and_then(|c| c.text_shadows.as_deref()).unwrap_or_default(),
            size,
            color: cue.map_or(Color::WHITE, |c| c.color),
            metrics,
            decoration: cue.and_then(ComputedStyle::own_decoration),
        };
        let background = cue.map_or(Color { r: 0, g: 0, b: 0, a: 204 }, |c| c.background_color);
        let step = match parts.filter(|p| p.cue_line_height).and(cue).map(|c| c.line_height) {
            Some(LineHeight::Px(px)) => px,
            Some(LineHeight::Number(n)) => n * size,
            Some(LineHeight::Normal) | None => metrics.ascent + metrics.descent + metrics.line_gap,
        };
        // Placement divides by the row advance and must always make progress.
        if !step.is_finite() || step <= 0.0 || !(height / step).is_finite() {
            self.layout.take();
            self.previous.take();
            self.pending_controls.set(false);
            return;
        }
        let geometry = Geometry { width, height, step, bar };
        let mut cache = self.layout.borrow_mut();
        let hidden = self.pending_controls.take();
        if cache.as_ref().is_none_or(|l| {
            l.viewport != viewport || l.geometry != geometry || l.font != font || l.classes != classes
        }) {
            let previous = self.previous.take();
            let prior = previous.as_ref().map_or(self.cues.as_slice(), |old| old.cues.as_slice());
            let saved = previous.as_ref().and_then(|old| old.layout.as_ref()).or(cache.as_ref());
            let reconstructed;
            let old = if saved.is_none() && (previous.is_some() || hidden) {
                let controls = hidden || previous.as_ref().is_some_and(|old| old.controls);
                let bar = if controls { overlap } else { 0.0 };
                let old_area = Geometry { bar, ..geometry };
                reconstructed = Lines::new(font.clone(), old_area, fonts, prior, &classes, viewport, None);
                Some(&reconstructed)
            } else {
                saved
            };
            let saved = old.map(|lines| (prior, lines));
            let lines = Lines::new(font, geometry, fonts, &self.cues, &classes, viewport, saved);
            *cache = Some(lines);
        }
        let mut clipped = false;
        let lines = cache.as_ref().unwrap();
        for &index in &lines.paint_order {
            let layout = &lines.boxes[index];
            let direction = self.cues[index].0.settings.vertical;
            let vertical = !direction.is_empty();
            let span = layout.span;
            let Some(rect) = layout.placed else { continue };
            let Some([left, visible_top, w, h]) = layout.visible() else { continue };
            let opacity = layout.root.opacity.unwrap_or_else(|| cue.map_or(1.0, |c| c.opacity));
            let visible = layout.root.visible != Some(false);
            if opacity <= 0.0
                || !visible
                    && !layout.rows.iter().flat_map(|row| &row.runs).any(|r| r.scoped.visible == Some(true))
            {
                continue;
            }
            let background = layout.root.background.unwrap_or(background);
            let mut metrics = ink.metrics;
            if vertical {
                let mut face = lines.font.clone();
                face.vertical = Some(Orientation::Mixed);
                metrics = fonts.metrics(&face);
            }
            let ink = Ink {
                metrics,
                shadows: layout.shadows.as_deref().unwrap_or(ink.shadows),
                color: layout.root.color.unwrap_or(ink.color),
                decoration: ink.decoration.filter(|_| visible && layout.root.underline.is_none()),
                ..ink
            };
            if !clipped {
                items.push(DisplayItem::PushClip { rect: area, radii });
                clipped = true;
            }
            let clip = [x + left, y + visible_top, w, h];
            items.push(DisplayItem::PushClip { rect: clip, radii: Radii::default() });
            // Composite text and its background together, including overlaps.
            if opacity < 1.0 {
                items.push(DisplayItem::PushOpacity(opacity));
            }
            // Shape in the same mixed orientation as vertical CSS text.
            // The clip stays in video coordinates; local x advances down.
            let (start, first) = if vertical {
                let turn = [0.0, 1.0, -1.0, 0.0, x + rect[0] + rect[2], y + rect[1]];
                items.push(DisplayItem::PushTransform(turn));
                (0.0, if direction == "lr" { rect[2] - step } else { 0.0 })
            } else {
                (x + rect[0], y + rect[1])
            };
            // Shadows can cross a line boundary. Finish each layer for the
            // entire cue inside the same clip and opacity group.
            for pass in ink.passes() {
                let mut pass = pass;
                if vertical && let Pass::Shadow(shadow) = &mut pass {
                    let [dx, dy] = shadow.offset;
                    shadow.offset = [dy, -dx];
                }
                let mut top = first;
                for row in &layout.rows {
                    let height = if row.ruby { step * 2.0 } else { step };
                    let row_top = top;
                    top += if direction == "lr" { -height } else { height };
                    if row.runs.is_empty() {
                        continue;
                    }
                    // Clipping a shifted region child must not realign its text.
                    let left = start + span.offset(row);
                    if matches!(pass, Pass::Background) && visible && background.a != 0 {
                        let rect = [left, row_top, row.width, height];
                        items.push(DisplayItem::Rect { rect, radii: Radii::default(), color: background });
                    }
                    let base = if row.ruby { row_top + step * 0.75 } else { row_top };
                    // Vertical runs share a central baseline. Rounding it in
                    // local coordinates shifts the column sideways after rotation.
                    let baseline = if vertical {
                        base + step * 0.5
                    } else {
                        (base + (step + metrics.ascent - metrics.descent) * 0.5).round()
                    };
                    row.draw_pass([left, base, row.width, step], baseline, &ink, pass, items);
                }
            }
            if vertical {
                items.push(DisplayItem::Pop);
            }
            if opacity < 1.0 {
                items.push(DisplayItem::Pop);
            }
            items.push(DisplayItem::Pop);
        }
        if clipped {
            items.push(DisplayItem::Pop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Viewport = Viewport::screen(800.0, 600.0);

    fn film() -> (Radii, Viewport) {
        (Radii::default(), VIEW)
    }

    fn unstyled(cue: webvtt::Caption) -> TrackCue {
        (cue, CueClasses::default())
    }

    /// As in `webvtt/rendering/cues-with-video/processing-model/`, for example
    /// `line_50_percent.html` and `evil/media_height_19.html`.
    #[test]
    fn cues_without_styles_have_the_font_of_the_standard() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let font = |size| FontRequest { families: [FontFamily::SansSerif].into(), size, ..style.font() };
        for height in [19.0, 180.0, 1000.0] {
            let caption = Caption::new(vec![unstyled(webvtt::Caption::parse("test", Settings::default()))]);
            let mut items = Vec::new();
            caption.draw([0.0, 0.0, 1600.0, height], film(), 0.0, &style, &fonts, &mut items);
            let metrics = fonts.metrics(&font(height * 0.05));
            let step = metrics.ascent + metrics.descent + metrics.line_gap;
            let rect = items.iter().find_map(|item| match item {
                DisplayItem::Rect { rect, .. } => Some(*rect),
                _ => None,
            });
            let text = items.iter().find_map(|item| match item {
                DisplayItem::Text { origin, size, shaped, .. } => Some((origin[1], *size, shaped.width)),
                _ => None,
            });
            let ([_, top, width, tall], (baseline, size, advance)) = (rect.unwrap(), text.unwrap());
            assert_eq!((size, width, tall), (height * 0.05, advance, step));
            assert_eq!(baseline, (top + metrics.line_gap * 0.5 + metrics.ascent).round());
            assert_eq!(advance, fonts.shape(&font(size), "test").width);
        }
    }

    #[test]
    fn viewport_changes_refresh_only_the_matching_tracks_styles() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = || webvtt::Caption::parse("<c.word>Hello</c>", Settings::default());
        let track = CueClasses::from_webvtt(&[
            "@media (max-height: 400px) { ::cue(.word) { font-weight: bold } }".into(),
        ]);
        let caption = Caption::new(vec![(cue(), track), unstyled(cue())]);
        let weights = |height| {
            let area = [0.0, 0.0, 320.0, 240.0];
            let film = (Radii::default(), Viewport::screen(800.0, height));
            caption.draw(area, film, 0.0, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let boxes = &cache.as_ref().unwrap().boxes;
            [0, 1].map(|i| boxes[i].rows[0].runs[0].scoped.weight)
        };
        assert_eq!(weights(500.0), [None, None]);
        assert_eq!(weights(300.0), [Some(700), None]);
        assert_eq!(weights(500.0), [None, None]);
    }

    #[test]
    fn changing_only_track_rules_invalidates_cached_runs() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = || webvtt::Caption::parse("<c.word>Hello</c>", Settings::default());
        let mut caption = Caption::new(vec![unstyled(cue())]);
        let draw = |caption: &Caption| {
            let area = [0.0, 0.0, 240.0, 120.0];
            caption.draw(area, film(), 0.0, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let layout = &cache.as_ref().unwrap().boxes[0];
            (layout.root.background, layout.rows[0].runs[0].scoped.weight)
        };
        assert_eq!(draw(&caption), (None, None));
        let rules = CueClasses::from_webvtt(&[
            "::cue { background-color: blue } ::cue(.word) { font-weight: bold }".into(),
        ]);
        assert!(caption.update(vec![(cue(), rules.clone())], false));
        assert_eq!(draw(&caption), (Some(Color::rgb(0, 0, 255)), Some(700)));
        assert!(!caption.update(vec![(cue(), rules)], false));
        assert!(caption.update(vec![unstyled(cue())], false));
        assert_eq!(draw(&caption), (None, None));
    }

    #[test]
    fn region_anchors_and_line_counts_bound_shared_stacks() {
        let geometry = Geometry { width: 400.0, height: 200.0, step: 20.0, bar: 0.0 };
        let region = webvtt::CaptionRegion {
            identity: 1,
            width: 50.0,
            lines: 2,
            region_anchor: [50.0, 100.0],
            viewport_anchor: [75.0, 50.0],
        };
        assert_eq!(geometry.region(region), [200.0, 76.0, 200.0, 24.0]);
        let make = |text: &str, identity| {
            let mut cue = webvtt::Caption::parse(text, Settings::default());
            cue.region = Some(webvtt::CaptionRegion { identity, ..region });
            unstyled(cue)
        };
        let cues = [make("A", 1), make("B\nC", 1), make("D", 2), make("E", 1)];
        let font = ComputedStyle::default().font();
        let lines = Lines::new(font, geometry, &Fonts::new(), &cues, &CueClasses::default(), VIEW, None);
        let boxes = &lines.boxes;
        assert_eq!(boxes[0].visible(), None);
        assert_eq!(boxes[1].placed, Some([200.0, 40.0, 200.0, 40.0]));
        assert_eq!(boxes[1].visible(), Some([200.0, 76.0, 200.0, 4.0]));
        assert_eq!(boxes[2].visible(), Some([200.0, 80.0, 200.0, 20.0]));
        assert_eq!(boxes[3].visible(), boxes[2].visible());
        assert_eq!(lines.paint_order, [0, 1, 3, 2]);
    }

    #[test]
    fn offscreen_region_edges_clip_without_shifting_the_stack_or_charging_empty_boxes() {
        let geometry = Geometry { width: 400.0, height: 300.0, step: 18.0, bar: 0.0 };
        let region = webvtt::CaptionRegion {
            identity: 1,
            width: 50.0,
            lines: 2,
            region_anchor: [50.0, 0.0],
            viewport_anchor: [0.0, 91.0],
        };
        let make = |region| {
            let mut cue = webvtt::Caption::parse("A", Settings::default());
            cue.region = Some(region);
            unstyled(cue)
        };
        let outside = webvtt::CaptionRegion { identity: 2, lines: u32::MAX, ..region };
        let cues = [make(outside), make(region), make(region)];
        let font = ComputedStyle::default().font();
        let lines = Lines::new(font, geometry, &Fonts::new(), &cues, &CueClasses::default(), VIEW, None);
        assert!(lines.boxes[0].rows.is_empty());
        assert_eq!(lines.boxes[1].visible(), Some([0.0, 273.0, 100.0, 18.0]));
        assert_eq!(lines.boxes[2].placed, Some([-100.0, 291.0, 200.0, 18.0]));
        assert_eq!(lines.boxes[2].visible(), Some([0.0, 291.0, 100.0, 9.0]));
    }

    #[test]
    fn region_capacity_is_independent_for_interleaved_tracks_after_removal() {
        let geometry = Geometry { width: 400.0, height: 500.0, step: 10.0, bar: 0.0 };
        let make = |identity, lines, text: &str| {
            let mut cue = webvtt::Caption::parse(text, Settings::default());
            cue.region = Some(webvtt::CaptionRegion {
                identity,
                width: 50.0,
                lines,
                region_anchor: [0.0, 50.0],
                viewport_anchor: [25.0, 50.0],
            });
            unstyled(cue)
        };
        let mut caption = Caption::new(vec![make(1, 1, "A\nB"), make(2, 2, "C\nD"), make(1, 1, "E")]);
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let classes = CueClasses::default();
        let old = Lines::new(font, geometry, &fonts, &caption.cues, &classes, VIEW, None);
        assert_eq!(old.paint_order, [0, 2, 1]);
        assert_eq!(old.boxes[0].visible(), None);
        assert_eq!(old.boxes[2].visible(), Some([100.0, 255.0, 200.0, 10.0]));
        assert_eq!(old.boxes[1].visible(), Some([100.0, 260.0, 200.0, 20.0]));
        caption.layout.replace(Some(old));
        assert!(caption.update(vec![make(1, 1, "A\nB")], false));
        let previous = caption.previous.take().unwrap();
        let old = previous.layout.as_ref().unwrap();
        let saved = Some((previous.cues.as_slice(), old));
        let next = Lines::new(old.font.clone(), geometry, &fonts, &caption.cues, &classes, VIEW, saved);
        assert_eq!(next.paint_order, [0]);
        assert_eq!(next.boxes[0].visible(), Some([100.0, 255.0, 200.0, 10.0]));
    }

    #[test]
    fn moving_a_region_rechecks_surviving_ordinary_cues() {
        let geometry = Geometry { width: 240.0, height: 120.0, step: 20.0, bar: 0.0 };
        let font = ComputedStyle::default().font();
        let fonts = Fonts::new();
        let classes = CueClasses::default();
        let sample = |y| {
            let plain = webvtt::Caption::parse("A", Settings::default());
            let mut anchored = webvtt::Caption::parse("B", Settings::default());
            anchored.region = Some(webvtt::CaptionRegion {
                identity: 1,
                width: 100.0,
                lines: 1,
                region_anchor: [0.0, 100.0],
                viewport_anchor: [0.0, y],
            });
            [plain, anchored].map(unstyled)
        };
        let cues = sample(50.0);
        let old = Lines::new(font.clone(), geometry, &fonts, &cues, &classes, VIEW, None);
        assert_eq!(old.boxes[0].visible().unwrap()[1], 100.0);
        let new = Lines::new(font, geometry, &fonts, &sample(100.0), &classes, VIEW, Some((&cues, &old)));
        assert_eq!(new.boxes[0].visible().unwrap()[1], 80.0);
        assert_eq!(new.boxes[1].placed.unwrap()[1], 100.0);
        assert!((new.boxes[1].visible().unwrap()[1] - 112.8).abs() < 0.001);
    }

    #[test]
    fn short_regions_keep_their_clip_and_move_ordinary_cues_clear_of_controls() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let mut region = webvtt::Caption::parse("A", Settings::default());
        region.region = Some(webvtt::CaptionRegion {
            identity: 1,
            width: 50.0,
            lines: 1,
            region_anchor: [50.0, 100.0],
            viewport_anchor: [0.0, 100.0],
        });
        let cues = [unstyled(region), unstyled(webvtt::Caption::parse("B", Settings::default()))];
        let classes = CueClasses::default();
        let mut prior = None;
        for bar in [0.0, 40.0, 0.0, 40.0] {
            let geometry = Geometry { width: 400.0, height: 300.0, step: 20.0, bar };
            let previous = prior.as_ref().map(|lines| (cues.as_slice(), lines));
            let lines = Lines::new(font.clone(), geometry, &fonts, &cues, &classes, VIEW, previous);
            let end = geometry.height - bar;
            assert_eq!(lines.boxes[0].visible(), Some([0.0, end - 18.0, 100.0, 18.0]));
            let [_, y, _, h] = lines.boxes[1].visible().unwrap();
            assert!(y >= 0.0 && y + h <= end - 18.0);
            prior = Some(lines);
        }
    }

    #[test]
    fn regions_respect_controls_zero_dimensions_and_the_global_row_limit() {
        let geometry = Geometry { width: 240.0, height: 400.0, step: 20.0, bar: 40.0 };
        let region = webvtt::CaptionRegion {
            identity: 1,
            width: 50.0,
            lines: u32::MAX,
            region_anchor: [100.0, 100.0],
            viewport_anchor: [100.0, 100.0],
        };
        let make = |region| {
            let mut cue = webvtt::Caption::parse("A", Settings::default());
            cue.region = Some(region);
            unstyled(cue)
        };
        let mut cues = vec![
            make(webvtt::CaptionRegion { width: 0.0, ..region }),
            make(webvtt::CaptionRegion { lines: 0, ..region }),
        ];
        cues.extend((0..32).map(|_| make(region)));
        let font = ComputedStyle::default().font();
        let lines = Lines::new(font, geometry, &Fonts::new(), &cues, &CueClasses::default(), VIEW, None);
        assert_eq!(lines.boxes[0].visible(), None);
        assert_eq!(lines.boxes[1].visible(), None);
        assert_eq!(lines.boxes.iter().map(|b| b.rows.len()).sum::<usize>(), MAX_CAPTION_ROWS);
        assert_eq!(lines.boxes.last().unwrap().visible(), Some([120.0, 340.0, 120.0, 20.0]));
    }

    #[test]
    fn responsive_tag_emphasis_uses_the_authored_face_and_row_advance() {
        let fonts = Fonts::new();
        let cue = webvtt::Caption::parse(
            "<lang en><b><i><u>A</u></i></b><b.flat>B</b>C</lang>",
            Settings::default(),
        );
        let rules = CueClasses::from_webvtt(&["@media (max-height: 400px) {
                ::cue(lang) { font-weight: normal; font-style: normal; text-decoration: none }
                ::cue(b.flat) { font-weight: normal }
            }"
        .into()]);
        let caption = Caption::new(vec![(cue, rules)]);
        let draw = |height, line_height| {
            let mut root = ComputedStyle::default();
            root.font_family = [FontFamily::Monospace].into();
            root.font_size = 14.0;
            root.line_height = line_height;
            let parts = spook_css::Parts {
                cue: Some(root.into()),
                cue_sized: true,
                cue_family: true,
                cue_line_height: true,
                ..Default::default()
            };
            let mut style = ComputedStyle::default();
            style.parts = Some(parts.into());
            let film = (Radii::default(), Viewport::screen(800.0, height));
            caption.draw([0.0, 0.0, 320.0, 240.0], film, 0.0, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let lines = cache.as_ref().unwrap();
            let step = match line_height {
                LineHeight::Normal => {
                    let metrics = fonts.metrics(&lines.font);
                    metrics.ascent + metrics.descent + metrics.line_gap
                }
                LineHeight::Number(n) => n * 14.0,
                LineHeight::Px(px) => px,
            };
            assert_eq!(lines.geometry.step, step);
            assert_eq!(lines.boxes[0].placed.unwrap()[3], step);
            let runs = &lines.boxes[0].rows[0].runs;
            let first = styled_font(&lines.font, runs[0].style, runs[0].scoped);
            assert_eq!(&*first.families, &[FontFamily::Monospace]);
            assert_eq!((first.size, first.weight, first.style), (14.0, 700, FontStyle::Italic));
            assert!(runs[0].underline.is_some());
            assert_eq!(runs[0].shaped.width, fonts.shape(&first, "A").width);
            styled_font(&lines.font, runs[1].style, runs[1].scoped).weight
        };
        assert_eq!(draw(500.0, LineHeight::Number(2.0)), 700);
        assert_eq!(draw(300.0, LineHeight::Number(2.0)), 400);
        assert_eq!(draw(300.0, LineHeight::Px(22.0)), 400);
        assert_eq!(draw(500.0, LineHeight::Px(22.0)), 700);
        assert_eq!(draw(500.0, LineHeight::Normal), 700);
    }

    #[test]
    fn cue_font_changes_refresh_layout_and_preserve_inline_emphasis() {
        let fonts = Fonts::new();
        let text = webvtt::Caption::parse("A<b>B</b><i>C</i>", Settings::default());
        let caption = Caption::new(vec![unstyled(text)]);
        let draw = |weight: u16, slant| {
            let mut cue = ComputedStyle::default();
            cue.font_weight = f32::from(weight);
            cue.font_style = slant;
            let parts = spook_css::Parts { cue: Some(cue.into()), ..Default::default() };
            let mut style = ComputedStyle::default();
            style.parts = Some(parts.into());
            let area = [0.0, 0.0, 240.0, 120.0];
            caption.draw(area, film(), 0.0, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let lines = cache.as_ref().unwrap();
            let runs = &lines.boxes[0].rows[0].runs;
            runs.iter()
                .map(|run| {
                    let font = styled_font(&lines.font, run.style, run.scoped);
                    (font.weight, font.style)
                })
                .collect::<Vec<_>>()
        };
        use FontStyle::{Italic, Normal};
        let plain = [(400, Normal), (700, Normal), (400, Italic)];
        assert_eq!(draw(400, Normal), plain);
        assert_eq!(draw(500, Italic), [(500, Italic), (700, Italic), (500, Italic)]);
        assert_eq!(draw(900, Normal), [(900, Normal), (900, Normal), (900, Italic)]);
        assert_eq!(draw(400, Normal), plain);
    }

    #[test]
    fn cue_lines_span_runs_once_and_stay_inside_the_row() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse("A<u>B</u>C", Settings::default());
        let rows = Lines::wrap(&font, 200.0, &fonts, &cue, 1, &CueClasses::default());
        let row = &rows[0];
        let area = [10.0, 5.0, row.width, 20.0];
        let mut d = TextDecoration::default();
        d.lines.under = true;
        d.lines.over = true;
        d.lines.through = true;
        d.color = Some(Color::WHITE);
        d.style = LineStyle::Double;
        let mut items = Vec::new();
        let ink = Ink {
            shadows: &[],
            size: font.size,
            color: Color::rgb(0, 255, 0),
            metrics: fonts.metrics(&font),
            decoration: Some(&d),
        };
        row.draw(area, 21.0, &ink, &mut items);
        assert_eq!(items.len(), 3 + 6);
        for item in &items[3..] {
            let DisplayItem::Rect { rect, color, .. } = item else { panic!("missing line") };
            assert_eq!((rect[0], rect[2], *color), (10.0, row.width, Color::WHITE));
            assert!(rect[1] >= 5.0 && rect[1] + rect[3] <= 25.0);
        }
    }

    #[test]
    fn mixed_fonts_measure_the_same_runs_that_receive_ink() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse("a<b><i><u>Hi</u></i></b>z", Settings::default());
        let emphasis = styled_font(&font, cue.spans[0].style, CueStyle::default());
        assert_eq!((emphasis.weight, emphasis.style), (700, FontStyle::Italic));
        let rows = Lines::wrap(&font, 1000.0, &fonts, &cue, MAX_CAPTION_ROWS, &CueClasses::default());
        let row = &rows[0];
        assert_eq!(row.runs.len(), 3);
        let start = fonts.shape(&font, "a").width;
        let middle = fonts.shape(&emphasis, "Hi").width;
        assert_eq!(row.width, start + middle + fonts.shape(&font, "z").width);
        assert_eq!(row.prefix_width(&fonts, &font, "aH"), start + fonts.shape(&emphasis, "H").width);
        let mut items = Vec::new();
        let ink = Color { r: 31, g: 63, b: 127, a: 100 };
        let metrics = fonts.metrics(&font);
        let paint = Ink { shadows: &[], size: font.size, color: ink, metrics, decoration: None };
        row.draw([0.0, 0.0, row.width, 25.0], 20.0, &paint, &mut items);
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[1], DisplayItem::Text { color, .. } if *color == ink));
        let DisplayItem::Rect { rect, color, .. } = &items[2] else { panic!("missing underline") };
        assert_eq!((rect[0], rect[2], *color), (start, middle, ink));
        assert!(rect[1] >= 20.0 && rect[1] + rect[3] <= 25.0);
    }

    #[test]
    fn ruby_centers_independent_runs_and_wraps_only_between_pairs() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let small = FontRequest { size: font.size * 0.5, ..font.clone() };
        let text = "<ruby>A<rt>reading</rt>Wide<rt>x</rt></ruby>";
        let cue = webvtt::Caption::parse(text, Settings::default());
        let rules = CueClasses::default();
        let wrap = |width, limit| Lines::wrap(&font, width, &fonts, &cue, limit, &rules);
        let a = fonts.shape(&font, "A").width.max(fonts.shape(&small, "reading").width);
        let b = fonts.shape(&font, "Wide").width.max(fonts.shape(&small, "x").width);
        let rows = wrap(a + b + 1.0, 2);
        let row = &rows[0];
        assert_eq!(rows.len(), 1);
        assert!((row.width - a - b).abs() < 0.001);
        assert_eq!(row.runs.len(), 4);
        for pair in row.runs.as_chunks::<2>().0 {
            assert!(!pair[0].annotation && pair[1].annotation);
            let center = |run: &Run| run.x + run.shaped.width * 0.5;
            assert!((center(&pair[0]) - center(&pair[1])).abs() < 0.001);
        }
        let metrics = fonts.metrics(&font);
        let ink = Ink { shadows: &[], size: font.size, color: Color::WHITE, metrics, decoration: None };
        let mut items = Vec::new();
        row.draw([0.0, 24.0, row.width, 32.0], 48.0, &ink, &mut items);
        let DisplayItem::Text { size, origin, .. } = &items[1] else { panic!("missing annotation") };
        assert_eq!(*size, small.size);
        assert!(origin[1] < 24.0);
        let width = a.max(b) + 0.1;
        let rows = wrap(width, 4);
        assert_eq!(rows.len(), 2);
        assert_eq!(&*rows[0].runs[1].shaped.text, "reading");
        assert_eq!(&*rows[1].runs[0].shaped.text, "Wide");
        assert!(wrap(width, 3).is_empty());
    }

    #[test]
    fn ruby_respects_graphemes_and_the_shaping_probe_boundary() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let wrap = |source: &str| {
            let cue = webvtt::Caption::parse(source, Settings::default());
            Lines::wrap(&font, 100_000.0, &fonts, &cue, MAX_CAPTION_ROWS, &CueClasses::default())
        };
        let rows = wrap(&format!("{}<ruby>A<rt>xy</ruby>", "a".repeat(255)));
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].ruby && rows[1].ruby);
        assert_eq!(&*rows[1].runs[1].shaped.text, "xy");
        let rows = wrap(&format!("<ruby>A<rt>{}</ruby>", "x".repeat(256)));
        assert!(rows.iter().all(|row| !row.ruby));
        assert_eq!(rows.iter().flat_map(|row| &row.runs).map(|run| run.bytes).sum::<usize>(), 257);
        let rows = wrap("<ruby>e<rt>&#x301;</ruby>");
        assert!(!rows[0].ruby);
        assert_eq!(&*rows[0].runs[0].shaped.text, "e\u{301}");
    }

    #[test]
    fn embedded_priority_background_matches_the_unpadded_inline_span() {
        let fonts = Fonts::new();
        let green = Color::rgb(0, 128, 0);
        for priority in ["", "!important"] {
            let rules = CueClasses::from_webvtt(&[
                format!("::cue {{ opacity: .5 }} ::cue {{ color: green {priority} }}"),
                "::cue { background: green }".into(),
            ]);
            let text = "<v Voice1>This <i>is</i> a <b>test</b> subtitle";
            let cue = webvtt::Caption::parse(text, Settings::default());
            let caption = Caption::new(vec![(cue, rules)]);
            let mut items = Vec::new();
            let area = [0.0, 0.0, 320.0, 180.0];
            caption.draw(area, film(), 0.0, &ComputedStyle::default(), &fonts, &mut items);
            let cache = caption.layout.borrow();
            let row = &cache.as_ref().unwrap().boxes[0].rows[0];
            let mut backgrounds = items.iter().filter_map(|item| match item {
                DisplayItem::Rect { rect, color, .. } if *color == green => Some(*rect),
                _ => None,
            });
            let [left, _, width, _] = backgrounds.next().unwrap();
            assert_eq!(width, row.width);
            assert_eq!(left, (320.0 - width) / 2.0);
            assert!(backgrounds.next().is_none());
            assert!(items.iter().any(|item| matches!(item, DisplayItem::PushOpacity(0.5))));
        }
    }

    #[test]
    fn cue_shadows_share_clips_opacity_and_visible_ruby_glyphs() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = webvtt::Caption::parse("<ruby>A<rt>x</ruby>", Settings::default());
        let sheet = "::cue { opacity: .5; background: transparent; text-shadow: 1px 0, 0 2px 99px red }
            ::cue(ruby) { visibility: hidden }
            ::cue(rt) { visibility: visible; color: lime }";
        let caption = Caption::new(vec![(cue, CueClasses::from_webvtt(&[sheet.into()]))]);
        let mut items = Vec::new();
        let film = (Radii::default(), VIEW);
        caption.draw([0.0, 0.0, 320.0, 160.0], film, 0.0, &style, &fonts, &mut items);
        assert_eq!(items.len(), 9);
        assert!(matches!(items[0], DisplayItem::PushClip { .. }));
        assert!(matches!(items[1], DisplayItem::PushClip { .. }));
        assert!(matches!(items[2], DisplayItem::PushOpacity(_)));
        let DisplayItem::Text { origin, shaped, blur: None, .. } = &items[5] else { panic!() };
        assert_eq!(&*shaped.text, "x");
        for (i, dx, dy, radius, expected) in
            [(3, 0.0, 2.0, 16.0, Color::rgb(255, 0, 0)), (4, 1.0, 0.0, 0.0, Color::rgb(0, 255, 0))]
        {
            let DisplayItem::Text { origin: at, color, blur, .. } = &items[i] else { panic!() };
            assert_eq!(*at, [origin[0] + dx, origin[1] + dy]);
            assert_eq!((*color, *blur), (expected, Some(radius)));
        }
        assert!(items[6..].iter().all(|item| matches!(item, DisplayItem::Pop)));
    }

    #[test]
    fn hidden_cue_keeps_ruby_slots_and_can_reveal_only_the_reading() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = webvtt::Caption::parse("X<ruby>A<rt>note</ruby>Y", Settings::default());
        let sheet = "::cue { visibility: hidden; opacity: .5; background: red }
            ::cue(ruby) { background: lime }
            @media (max-height: 400px) { ::cue(rt) { visibility: visible } }
            @media (max-height: 200px) { ::cue { visibility: visible } }";
        let rules = CueClasses::from_webvtt(&[sheet.into()]);
        assert!(Lines::wrap(&style.font(), 320.0, &fonts, &cue, 1, &rules).is_empty());
        let caption = Caption::new(vec![(cue, rules)]);
        let mut placement = None;
        for height in [500.0, 300.0, 100.0, 500.0] {
            let mut items = Vec::new();
            let film = (Radii::default(), Viewport::screen(800.0, height));
            caption.draw([0.0, 0.0, 320.0, 160.0], film, 0.0, &style, &fonts, &mut items);
            let cache = caption.layout.borrow();
            let layout = &cache.as_ref().unwrap().boxes[0];
            assert_eq!(Row::cost(&layout.rows), 2);
            let rect = layout.placed.unwrap();
            assert_eq!(*placement.get_or_insert(rect), rect);
            if height > 400.0 {
                assert!(items.is_empty());
            } else if height > 200.0 {
                assert!(matches!(items.as_slice(), [
                    DisplayItem::PushClip { .. },
                    DisplayItem::PushClip { .. },
                    DisplayItem::PushOpacity(_),
                    DisplayItem::Text { shaped, .. },
                    DisplayItem::Pop,
                    DisplayItem::Pop,
                    DisplayItem::Pop,
                ] if &*shaped.text == "note"));
            } else {
                assert!(items.iter().any(|item| matches!(item, DisplayItem::Rect { .. })));
                assert!(items.iter().any(|item| matches!(
                    item, DisplayItem::Text { shaped, .. } if &*shaped.text == "A"
                )));
            }
        }
    }

    #[test]
    fn hidden_scope_keeps_advance_but_paints_no_background_or_underline() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse("A<u>hidden</u>B", Settings::default());
        let sheet = "::cue(u) { visibility: collapse; background: red }";
        let rules = CueClasses::from_webvtt(&[sheet.into()]);
        let rows = Lines::wrap(&font, 400.0, &fonts, &cue, 1, &rules);
        let row = &rows[0];
        let mut items = Vec::new();
        let metrics = fonts.metrics(&font);
        let ink = Ink { shadows: &[], size: font.size, color: Color::WHITE, metrics, decoration: None };
        row.draw([0.0, 0.0, row.width, 25.0], 20.0, &ink, &mut items);
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[1], DisplayItem::Text { shaped, origin, .. }
            if &*shaped.text == "B" && origin[0] == row.runs[2].x && origin[0] > row.runs[0].advance));
    }

    #[test]
    fn ruby_reflows_inside_one_clipped_opacity_group() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let source = "<ruby>  A  <rt>  x  </rt></ruby>\nB";
        let (cue, _) = webvtt::Caption::for_display(source, Settings::default(), 0.0..5.0, 0.0);
        let sheet = "::cue { opacity: .5; white-space: pre; background: red }
            ::cue(rt) { color: lime }
            @media (max-height: 400px) { ::cue { white-space: normal } }
            @media (max-height: 200px) { ::cue { opacity: 0 } }";
        let caption = Caption::new(vec![(cue, CueClasses::from_webvtt(&[sheet.into()]))]);
        let draw = |height| {
            let mut items = Vec::new();
            let film = (Radii::default(), Viewport::screen(800.0, height));
            caption.draw([0.0, 0.0, 320.0, 160.0], film, 0.0, &style, &fonts, &mut items);
            items
        };
        for (height, reading, cost) in [(500.0, "  x  ", 3), (300.0, "x", 2), (500.0, "  x  ", 3)] {
            let items = draw(height);
            let cache = caption.layout.borrow();
            let lines = cache.as_ref().unwrap();
            let layout = &lines.boxes[0];
            assert_eq!(Row::cost(&layout.rows), cost);
            assert_eq!(layout.placed.unwrap()[3], cost as f32 * lines.geometry.step);
            assert!(matches!(items[0], DisplayItem::PushClip { .. }));
            assert!(matches!(items[1], DisplayItem::PushClip { .. }));
            assert!(matches!(&items[2], DisplayItem::PushOpacity(0.5)));
            let group = &items[3..items.len() - 3];
            assert!(matches!(group[0], DisplayItem::Rect { .. }));
            assert!(
                group
                    .iter()
                    .all(|item| { matches!(item, DisplayItem::Rect { .. } | DisplayItem::Text { .. }) })
            );
            assert!(group.iter().any(|item| matches!(
                item, DisplayItem::Text { shaped, color, size, .. }
                    if &*shaped.text == reading && *color == Color::rgb(0, 255, 0)
                        && *size == lines.font.size * 0.5
            )));
            assert!(items[items.len() - 3..].iter().all(|item| matches!(item, DisplayItem::Pop)));
        }
        assert!(draw(200.0).is_empty());
    }

    #[test]
    fn nowrap_ruby_after_a_full_probe_still_charges_the_second_slot() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let source = format!("{}<ruby>A<rt> x </ruby>", "a".repeat(256));
        let (cue, _) = webvtt::Caption::for_display(&source, Settings::default(), 0.0..1.0, 0.0);
        let rules = CueClasses::from_webvtt(&["::cue { white-space: nowrap; opacity: .5 }".into()]);
        let text = formatted(&cue, whitespace(rules.root_style()));
        let wrap = |limit| Lines::wrap(&font, 80.0, &fonts, &text, limit, &rules);
        assert!(wrap(1).is_empty());
        let rows = wrap(2);
        assert_eq!(rows.len(), 1);
        assert_eq!(Row::cost(&rows), 2);
        let runs = &rows[0].runs;
        assert_eq!(runs[0].bytes, 256);
        assert!(runs[2].annotation);
        assert_eq!(&*runs[2].shaped.text, "x");
        assert!(runs[2].x >= runs[0].advance);
    }

    fn ruby_region_layout(height: f32, region_lines: u32) -> Lines {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let geometry = Geometry { width: 240.0, height, step: 20.0, bar: 40.0 };
        let cues: Vec<_> = (0..MAX_CAPTION_ROWS)
            .map(|_| {
                let mut cue = webvtt::Caption::parse("<ruby>A<rt>a</ruby>", Settings::default());
                cue.region = Some(webvtt::CaptionRegion {
                    identity: 1,
                    width: 50.0,
                    lines: region_lines,
                    region_anchor: [0.0, 100.0],
                    viewport_anchor: [0.0, 100.0],
                });
                unstyled(cue)
            })
            .collect();
        Lines::new(font, geometry, &fonts, &cues, &CueClasses::default(), VIEW, None)
    }

    #[test]
    fn ruby_charges_both_rows_and_stays_inside_the_region_clip() {
        // WebVTT §7.1: two 6vh lines allow 30px. The 40px ruby stays
        // bottom-aligned above the controls, with its top 10px clipped.
        let lines = ruby_region_layout(250.0, 2);
        assert_eq!(lines.boxes.len(), MAX_CAPTION_ROWS / 2);
        let last = lines.boxes.last().unwrap();
        assert_eq!(last.placed, Some([0.0, 170.0, 120.0, 40.0]));
        assert_eq!(last.visible(), Some([0.0, 180.0, 120.0, 30.0]));
        assert!(lines.boxes[..lines.boxes.len() - 1].iter().all(|b| b.visible().is_none()));
    }

    #[test]
    fn ruby_remains_fully_visible_when_controls_raise_the_region() {
        let lines = ruby_region_layout(400.0, 3);
        assert_eq!(lines.boxes.len(), MAX_CAPTION_ROWS / 2);
        let last = lines.boxes.last().unwrap();
        assert_eq!(last.placed, Some([0.0, 320.0, 120.0, 40.0]));
        assert_eq!(last.visible(), last.placed);
        // One row remains for the older ruby, without overlapping the newest.
        let older = &lines.boxes[lines.boxes.len() - 2];
        assert_eq!(older.placed, Some([0.0, 280.0, 120.0, 40.0]));
        assert_eq!(older.visible(), Some([0.0, 300.0, 120.0, 20.0]));
        assert!(lines.boxes[0].visible().is_none());
    }

    #[test]
    fn tag_rules_follow_nested_cue_nodes_and_restore_parent_ink() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse(
            "<lang fr>A<b>B<i>C</i>D</b><u>E</u><ruby>字<rt>じ</ruby>F</lang>G",
            Settings::default(),
        );
        let rules = CueClasses::from_webvtt(&["::cue(lang) { color: green } ::cue(b) { color: red }
             ::cue(i) { color: blue } ::cue(u) { text-decoration: none }
             ::cue(ruby) { color: blue } ::cue(rt) { color: red }"
            .into()]);
        let rows = Lines::wrap(&font, 1000.0, &fonts, &cue, 2, &rules);
        let runs = &rows[0].runs;
        let green = Some(Color::rgb(0, 128, 0));
        let red = Some(Color::rgb(255, 0, 0));
        let blue = Some(Color::rgb(0, 0, 255));
        let colors: Vec<_> = runs.iter().map(|run| run.scoped.color).collect();
        assert_eq!(colors, [green, red, blue, red, green, blue, red, green, None]);
        assert!(runs[2].style.bold && runs[2].style.italic);
        assert!(runs[4].style.underline && runs[4].underline.is_none());
        assert_eq!(&*runs[6].shaped.text, "じ");
    }

    #[test]
    fn style_changes_inside_a_grapheme_and_across_lines_keep_row_offsets() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse("  <u>e</u>&#x301;X\r\n  <u>Y</u>", Settings::default());
        let widths = ["e\u{301}", "X", "Y"].map(|s| fonts.shape(&font, s).width);
        let width = widths.into_iter().fold(0.0, f32::max);
        let rows = Lines::wrap(&font, width, &fonts, &cue, 3, &CueClasses::default());
        assert_eq!(rows.len(), 3);
        assert_eq!(&*rows[0].runs[0].shaped.text, "e\u{301}");
        assert!(rows[0].runs[0].underline.is_some());
        assert!(rows[1].runs[0].underline.is_none());
        assert_eq!(&*rows[2].runs[0].shaped.text, "Y");
        assert!(rows[2].runs[0].underline.is_some());
    }

    #[test]
    fn white_space_reflows_decoded_spans_ruby_and_paragraph_direction() {
        let source = "1  \r\n<b>  שלום</b>\t<ruby>字<rt>じ</ruby>&nbsp;X";
        let (cue, _) = webvtt::Caption::for_display(source, Settings::default(), 0.0..2.0, 0.0);
        let normal = formatted(&cue, WhiteSpace::NORMAL);
        assert_eq!(normal.text, "1 שלום 字じ\u{a0}X");
        assert!(normal.rtl[0]);
        assert_eq!(&normal.text[normal.spans[0].range.clone()], "שלום");
        let pair = normal.ruby[0];
        assert_eq!(&normal.text[pair.start..pair.annotation], "字");
        assert_eq!(&normal.text[pair.annotation..pair.end], "じ");
        assert_eq!(cue.text, "1  \n  שלום\t字じ\u{a0}X");
        assert!(!cue.rtl[0] && cue.rtl[1]);
    }

    #[test]
    fn track_white_space_preserves_breaks_and_bounds_unwrapped_shaping() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let wrap = |source: &str, mode: &str, width| {
            let (cue, _) = webvtt::Caption::for_display(source, Settings::default(), 0.0..2.0, 0.0);
            let rules = CueClasses::from_webvtt(&[format!("::cue {{ white-space: {mode} }}")]);
            let text = formatted(&cue, whitespace(rules.root_style()));
            Lines::wrap(&font, width, &fonts, &text, MAX_CAPTION_ROWS, &rules)
        };
        let source = "  A  B \n\n  C  \n";
        let pre = wrap(source, "pre", 1.0);
        assert_eq!(pre.len(), 3);
        assert_eq!(&*pre[0].runs[0].shaped.text, "  A  B ");
        assert!(pre[1].runs.is_empty());
        assert_eq!(&*pre[2].runs[0].shaped.text, "  C  ");
        let collapsed = wrap(source, "pre-line", 1000.0);
        assert_eq!(collapsed.len(), 3);
        assert_eq!(&*collapsed[0].runs[0].shaped.text, "A B");
        assert_eq!(&*collapsed[2].runs[0].shaped.text, "C");
        let joined = wrap(source, "nowrap", 1.0);
        assert_eq!(joined.len(), 1);
        assert_eq!(&*joined[0].runs[0].shaped.text, "A B C");
        let width = fonts.shape(&font, "AA").width + 0.1;
        assert_eq!(wrap("AA AA", "normal", width).len(), 2);
        assert_eq!(wrap("AAAA", "pre-wrap", width).len(), 2);
        let long = "a".repeat(600);
        let rows = wrap(&long, "pre", width);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].runs.iter().map(|run| run.bytes).collect::<Vec<_>>(), [256, 256, 88]);
        assert!(wrap(&"A\n".repeat(MAX_CAPTION_ROWS + 1), "pre", width).is_empty());
    }

    #[test]
    fn wrapping_clips_indivisible_units_but_rejects_whole_cues_over_the_row_limit() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = |text: &str| webvtt::Caption::parse(text, Settings::default());
        let width = fonts.shape(&font, "WW").width;
        let classes = CueClasses::default();
        let wrap = |text: &str| Lines::wrap(&font, width, &fonts, &cue(text), MAX_CAPTION_ROWS, &classes);
        assert_eq!(wrap(&"W\n".repeat(MAX_CAPTION_ROWS)).len(), MAX_CAPTION_ROWS);
        assert!(wrap(&"W\n".repeat(MAX_CAPTION_ROWS + 1)).is_empty());
        assert!(wrap(&"W".repeat(300)).is_empty());
        let narrow = |text: &str, limit| Lines::wrap(&font, width / 4.0, &fonts, &cue(text), limit, &classes);
        let rows = narrow("W\u{301}W", 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(&*rows[0].runs[0].shaped.text, "W\u{301}");
        assert!(rows[0].width > width / 4.0);
        assert!(narrow("WW", 1).is_empty());
        let ruby = "<ruby>W<rt>wide</ruby>";
        assert!(narrow(ruby, 1).is_empty());
        assert_eq!(Row::cost(&narrow(ruby, 2)), 2);
        assert!(Lines::wrap(&font, 0.0, &fonts, &cue("W"), 1, &classes).is_empty());
        let spaced = wrap("W\n\nW");
        assert_eq!(spaced.len(), 3);
        assert!(spaced[1].runs.is_empty());
    }

    #[test]
    fn half_width_overflow_does_not_hide_a_later_fitting_cue() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let text = "caption caption caption caption";
        let width = fonts.shape(&font, text).width + 1.0;
        let half = Settings { size: 50.0, ..Settings::default() };
        let cues = [half, Settings::default()].map(|s| unstyled(webvtt::Caption::parse(text, s)));
        let geometry = Geometry { width, height: 20.0, step: 20.0, bar: 0.0 };
        let layout = Lines::new(font, geometry, &fonts, &cues, &CueClasses::default(), VIEW, None);
        assert!(layout.boxes[0].rows.is_empty());
        assert_eq!(layout.boxes[1].rows.len(), 1);
    }

    #[test]
    fn changing_clearance_rechecks_the_entire_cue_before_painting() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = webvtt::Caption::parse("first\nsecond\nthird", Settings::default());
        let caption = Caption::new(vec![unstyled(cue)]);
        let draws = |bar| {
            let mut items = Vec::new();
            caption.draw([0.0, 0.0, 180.0, 90.0], film(), bar, &style, &fonts, &mut items);
            items.iter().filter(|item| matches!(item, DisplayItem::Text { .. })).count()
        };
        assert_eq!(draws(0.0), 3);
        assert_eq!(draws(80.0), 0);
        assert_eq!(draws(0.0), 3);
    }

    #[test]
    fn wrapping_honors_unicode_breaks_and_balances_short_paragraphs() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let wrap = |text: &str, measure: &str| {
            let cue = webvtt::Caption::parse(text, Settings::default());
            let width = fonts.shape(&font, measure).width + 0.1;
            Lines::wrap(&font, width, &fonts, &cue, MAX_CAPTION_ROWS, &CueClasses::default())
        };
        let rows = wrap("go go go go", "go go go");
        assert_eq!(rows.len(), 2);
        assert_eq!(&*rows[0].runs[0].shaped.text, "go go");
        assert_eq!(&*rows[1].runs[0].shaped.text, "go go");
        let rows = wrap("AAA\u{200b}AAA", "AAAA");
        assert_eq!(&*rows[0].runs[0].shaped.text, "AAA\u{200b}");
        assert_eq!(&*rows[1].runs[0].shaped.text, "AAA");
    }

    #[test]
    fn automatic_size_clamps_at_both_edges_after_resolving_alignment() {
        for (position, anchor, align, rtl, left, width) in [
            (2.5, "auto", "center", false, 0.0, 20.0),
            (97.5, "auto", "center", false, 380.0, 20.0),
            (2.5, "auto", "start", true, 0.0, 10.0),
            (97.5, "auto", "end", true, 390.0, 10.0),
            (2.5, "line-left", "right", false, 10.0, 390.0),
            (97.5, "line-right", "left", false, 0.0, 390.0),
            (0.0, "center", "left", false, 0.0, 0.0),
            (100.0, "line-left", "right", false, 400.0, 0.0),
        ] {
            let s =
                Settings { position: Some(position), position_align: anchor, align, ..Default::default() };
            assert_eq!(Span::anchored(&s, rtl, 400.0), Span { left, width, align });
        }
    }

    #[test]
    fn shifted_region_children_keep_their_width_and_unclipped_text_origin() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        for (position, left, clip_left) in [(5.0, 10.0, 100.0), (95.0, 190.0, 190.0)] {
            let settings = Settings { position: Some(position), ..Default::default() };
            let mut cue = webvtt::Caption::parse("center", settings);
            cue.region = Some(webvtt::CaptionRegion {
                identity: 1,
                width: 50.0,
                lines: 1,
                region_anchor: [50.0, 100.0],
                viewport_anchor: [50.0, 100.0],
            });
            let caption = Caption::new(vec![unstyled(cue)]);
            let mut items = Vec::new();
            caption.draw([7.0, 0.0, 400.0, 200.0], film(), 0.0, &style, &fonts, &mut items);
            let cache = caption.layout.borrow();
            let layout = &cache.as_ref().unwrap().boxes[0];
            assert_eq!((layout.span.left, layout.span.width), (left, 200.0));
            let DisplayItem::PushClip { rect, .. } = &items[1] else { panic!() };
            assert_eq!((rect[0], rect[2]), (7.0 + clip_left, 110.0));
            let origin = items.iter().find_map(|item| match item {
                DisplayItem::Text { origin, .. } => Some(origin[0]),
                _ => None,
            });
            assert_eq!(origin, Some(7.0 + left + (200.0 - layout.rows[0].width) * 0.5));
        }
    }

    #[test]
    fn position_anchor_limits_size_independently_of_text_alignment() {
        let mut s = Settings { position: Some(25.0), align: "right", ..Settings::default() };
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 0.0, width: 50.0, align: "right" });
        s.position_align = "center";
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 0.0, width: 100.0, align: "right" });
        s.position_align = "line-left";
        s.size = 50.0;
        assert_eq!(Span::new(&s, "A", 200.0), Span { left: 50.0, width: 100.0, align: "right" });
        s.size = 0.0;
        assert_eq!(Span::new(&s, "A", 200.0).width, 0.0);
    }

    #[test]
    fn ruby_readings_do_not_anchor_the_box_or_reverse_logical_alignment() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let source = "<ruby>1<rt>abc</ruby>שלום\n<ruby>2<rt>שלום</ruby>abc";
        let cue = webvtt::Caption::parse(source, Settings::default());
        let rows = Lines::wrap(&font, 400.0, &fonts, &cue, 4, &CueClasses::default());
        assert_eq!(rows.len(), 2);
        assert!(rows[0].rtl && !rows[1].rtl);
        assert_eq!(&*rows[0].runs[0].shaped.text, "שלום");
        assert_eq!(&*rows[1].runs[0].shaped.text, "2");
        let mut s = Settings { size: 25.0, align: "start", ..Settings::default() };
        let start = Span::new(&s, source, 1600.0);
        assert_eq!(start.left, 400.0);
        assert_eq!(start.offset(&rows[0]), start.width - rows[0].width);
        assert_eq!(start.offset(&rows[1]), 0.0);
        s.align = "end";
        let end = Span::new(&s, source, 1600.0);
        assert_eq!(end.left, 800.0);
        assert_eq!(end.offset(&rows[0]), 0.0);
        assert_eq!(end.offset(&rows[1]), end.width - rows[1].width);
        s.position_align = "line-right";
        assert_eq!(Span::new(&s, source, 1600.0).left, 400.0);
        for align in ["left", "right", "center"] {
            s.align = align;
            let span = Span::new(&s, source, 1600.0);
            for row in &rows {
                assert_eq!(span.offset(row), (span.width - row.width) * Span::alignment(align, false));
            }
        }
    }

    #[test]
    fn moving_the_ruby_boundary_reanchors_an_otherwise_identical_cue() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let geometry = Geometry { width: 800.0, height: 200.0, step: 20.0, bar: 0.0 };
        let classes = CueClasses::default();
        let sample = |source| {
            let settings = Settings { size: 25.0, align: "start", ..Settings::default() };
            let mut cue = webvtt::Caption::parse(source, settings);
            cue.identity = Some((1, 0));
            [unstyled(cue)]
        };
        let before = sample("<ruby>1A<rt>B</ruby>א");
        let after = sample("<ruby>1<rt>AB</ruby>א");
        assert_eq!(before[0].0.text, after[0].0.text);
        let old = Lines::new(font.clone(), geometry, &fonts, &before, &classes, VIEW, None);
        let new = Lines::new(font, geometry, &fonts, &after, &classes, VIEW, Some((&before, &old)));
        assert_eq!(old.boxes[0].placed.unwrap()[0], 400.0);
        assert_eq!(new.boxes[0].placed.unwrap()[0], 200.0);
    }

    #[test]
    fn soft_wraps_keep_the_direction_of_their_hard_line() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let cue = webvtt::Caption::parse("א ABC\nA", Settings::default());
        let width = fonts.shape(&font, "ABC").width.max(fonts.shape(&font, "א").width) + 0.1;
        let rows = Lines::wrap(&font, width, &fonts, &cue, 5, &CueClasses::default());
        assert_eq!(rows.len(), 3);
        assert!(rows[0].rtl && rows[1].rtl && !rows[2].rtl);
        let settings = Settings { align: "start", size: 25.0, ..Settings::default() };
        assert_eq!(Span::new(&settings, "123\nשלום", 100.0).left, 50.0);
    }

    #[test]
    fn logical_alignment_uses_the_first_strong_character() {
        let mut s = Settings { align: "start", size: 25.0, ..Settings::default() };
        assert_eq!(Span::new(&s, "1. שלום", 100.0).left, 25.0);
        assert_eq!(Span::new(&s, "1. Hello", 100.0).left, 50.0);
        s.align = "end";
        assert_eq!(Span::new(&s, "مرحبا", 100.0).left, 50.0);
    }

    #[test]
    fn controls_displace_by_whole_lines_and_removal_preserves_the_box() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let caption = Caption::new(vec![unstyled(webvtt::Caption::parse("test", Settings::default()))]);
        let draw = |caption: &Caption, bar| {
            let area = [0.0, 0.0, 500.0, 300.0];
            caption.draw(area, film(), bar, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let lines = cache.as_ref().unwrap();
            (lines.boxes[0].placed.unwrap()[1], lines.geometry.step)
        };
        let (bottom, step) = draw(&caption, 0.0);
        let raised = draw(&caption, step * 0.6).0;
        assert!((raised - (bottom - step)).abs() < 0.001);
        let settings = Settings { line: Some(-2.0), ..Settings::default() };
        let reference = Caption::new(vec![unstyled(webvtt::Caption::parse("test", settings))]);
        assert_eq!(draw(&reference, 0.0).0, raised);
        assert_eq!(draw(&caption, 0.0).0, raised);
    }

    #[test]
    fn equal_text_survivor_keeps_its_line_until_edit_or_resize() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let cue = |id| {
            let mut cue = webvtt::Caption::parse("same", Settings::default());
            cue.identity = Some((id, 0));
            unstyled(cue)
        };
        let draw = |caption: &Caption, width| {
            let area = [0.0, 0.0, width, 200.0];
            caption.draw(area, film(), 0.0, &style, &fonts, &mut Vec::new());
            let cache = caption.layout.borrow();
            let lines = cache.as_ref().unwrap();
            lines.boxes.last().unwrap().placed.unwrap()[1]
        };
        for paint in [true, false] {
            let mut caption = Caption::new(vec![cue(1), cue(2)]);
            let top = paint.then(|| draw(&caption, 300.0));
            caption.update(vec![cue(2)], false);
            let retained = draw(&caption, 300.0);
            assert_eq!(top.unwrap_or(retained), retained);
            assert!(draw(&caption, 400.0) > retained);
        }
        let mut caption = Caption::new(vec![cue(1), cue(2)]);
        let raised = draw(&caption, 300.0);
        let mut second = cue(2);
        second.0.text = "edited".into();
        caption.update(vec![second], false);
        assert!(draw(&caption, 300.0) > raised);
    }

    #[test]
    fn multiline_snap_clears_staggered_percentage_cues_in_either_direction() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let geometry = Geometry { width: 320.0, height: 250.0, step: 10.0, bar: 0.0 };
        // Only nine rows of content, but the five-line cue intersects an
        // obstacle at each of the first twenty candidate grid positions.
        for (line, first, expected) in [(0.0, 18.0, 200.0), (-1.0, 22.0, 0.0)] {
            let mut cues = Vec::new();
            for i in 0..4 {
                let settings = Settings {
                    snap_to_lines: false,
                    line: Some(first + 20.0 * f64::from(i)),
                    line_align: "center",
                    ..Default::default()
                };
                cues.push(unstyled(webvtt::Caption::parse("x", settings)));
            }
            let settings = Settings { line: Some(line), line_align: "end", ..Default::default() };
            cues.push(unstyled(webvtt::Caption::parse("A\nB\nC\nD\nE", settings)));
            let classes = CueClasses::default();
            let layout = Lines::new(font.clone(), geometry, &fonts, &cues, &classes, VIEW, None);
            let placed = Some([0.0, expected, 320.0, 50.0]);
            assert_eq!(layout.boxes[4].placed, placed);
            // A departing obstacle must not move an already displayed cue.
            let old = Some((cues.as_slice(), &layout));
            let next = Lines::new(font.clone(), geometry, &fonts, &cues[4..], &classes, VIEW, old);
            assert_eq!(next.boxes[0].placed, placed);
        }
    }

    #[test]
    fn ruby_first_line_sets_snap_step_even_when_total_height_is_unchanged() {
        let fonts = Fonts::new();
        let font = ComputedStyle::default().font();
        let geometry = Geometry { width: 320.0, height: 100.0, step: 10.0, bar: 0.0 };
        let classes = CueClasses::default();
        let sample = |text: &str, line| {
            let settings = Settings { line: Some(line), ..Default::default() };
            let mut cue = webvtt::Caption::parse(text, settings);
            cue.identity = Some((1, 0));
            unstyled(cue)
        };
        let before = [sample("AB\n<ruby>C<rt>D</ruby>", 1.0)];
        let source = "<ruby>A<rt>B</ruby>\nCD";
        let after = [sample(source, 1.0)];
        assert_eq!(before[0].0.text, after[0].0.text);
        let old = Lines::new(font.clone(), geometry, &fonts, &before, &classes, VIEW, None);
        assert_eq!(old.boxes[0].placed, Some([0.0, 10.0, 320.0, 30.0]));
        let saved = Some((before.as_slice(), &old));
        let new = Lines::new(font.clone(), geometry, &fonts, &after, &classes, VIEW, saved);
        assert_eq!(new.boxes[0].placed, Some([0.0, 20.0, 320.0, 30.0]));
        let mut cues = [sample(source, -1.0), sample(source, -1.0)];
        cues[1].0.identity = Some((2, 0));
        let raised = Geometry { bar: 5.0, ..geometry };
        let lines = Lines::new(font, raised, &fonts, &cues, &classes, VIEW, None);
        assert_eq!(lines.boxes[0].placed, Some([0.0, 60.0, 320.0, 30.0]));
        assert_eq!(lines.boxes[1].placed, Some([0.0, 20.0, 320.0, 30.0]));
    }

    #[test]
    fn snapped_search_rounds_past_fractional_edges_and_reverses_from_the_anchor() {
        let geometry = Geometry { width: 100.0, height: 90.0, step: 7.5, bar: 0.0 };
        let settings = Settings { line: Some(6.0), ..Default::default() };
        let span = Span::new(&settings, "A", geometry.width);
        let place = |used: &[Area]| span.place(&settings, 15.0, geometry, used).unwrap()[1];
        let first = [0.0, 45.0, 100.0, 7.75];
        let last = [0.0, 60.0, 100.0, 30.0];
        // The next downward slot at 52.5 still overlaps. An upward slot
        // touching the obstacle at 45 is valid only after switching.
        assert_eq!(place(&[first]), 60.0);
        assert_eq!(place(&[first, last]), 30.0);
        assert_eq!(place(&[last, first]), 30.0);
    }

    #[test]
    fn snapped_boxes_stack_only_where_their_horizontal_spans_intersect() {
        let mut s = Settings { size: 50.0, align: "left", ..Settings::default() };
        let span = Span::new(&s, "A", 100.0);
        let geometry = Geometry { width: 100.0, height: 60.0, step: 10.0, bar: 30.0 };
        let place = |span: Span, s: &Settings, used: &[Area]| span.place(s, 10.0, geometry, used);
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
    fn vertical_columns_use_physical_line_edges_and_avoid_existing_boxes() {
        let g = Geometry { width: 200.0, height: 160.0, step: 20.0, bar: 40.0 };
        for (vertical, edge, next, opposite) in [("rl", 160.0, 120.0, 0.0), ("lr", 0.0, 40.0, 160.0)] {
            let mut s = Settings {
                vertical,
                line: Some(0.0),
                position: Some(25.0),
                position_align: "line-left",
                size: 50.0,
                ..Default::default()
            };
            let span = Span::anchored(&s, false, g.height);
            let first = span.place_columns(&s, 40.0, g, &[]).unwrap();
            assert_eq!(first, [edge, 40.0, 40.0, 80.0]);
            assert_eq!(span.place_columns(&s, 40.0, g, &[first]), Some([next, 40.0, 40.0, 80.0]));
            s.line = Some(-1.0);
            assert_eq!(span.place_columns(&s, 40.0, g, &[]), Some([opposite, 40.0, 40.0, 80.0]));
            s.snap_to_lines = false;
            s.line = Some(25.0);
            s.line_align = "center";
            assert_eq!(span.place_columns(&s, 40.0, g, &[]), Some([30.0, 40.0, 40.0, 80.0]));
        }
    }

    #[test]
    fn vertical_cues_shape_upright_and_sideways_runs_without_rotating_the_next_cue() {
        let fonts = Fonts::new();
        let settings = Settings { vertical: "rl", size: 50.0, line: Some(0.0), ..Default::default() };
        let caption = Caption::new(vec![
            unstyled(webvtt::Caption::parse("A字", settings)),
            unstyled(webvtt::Caption::parse("B", Settings::default())),
        ]);
        let mut items = Vec::new();
        let area = [7.0, 9.0, 320.0, 240.0];
        caption.draw(area, film(), 0.0, &ComputedStyle::default(), &fonts, &mut items);
        let mut depth = 0;
        let mut text = Vec::new();
        for item in &items {
            match item {
                DisplayItem::PushClip { .. } | DisplayItem::PushTransform(_) => depth += 1,
                DisplayItem::Pop => depth -= 1,
                DisplayItem::Text { shaped, .. } => {
                    text.push((depth, shaped.runs.iter().any(|run| run.upright)));
                }
                _ => {}
            }
        }
        assert_eq!(depth, 0);
        assert_eq!(text, [(3, true), (2, false)]);
    }

    #[test]
    fn mixed_vertical_runs_keep_column_centers_and_safe_clips_on_resize() {
        let fonts = Fonts::new();
        let mut root = ComputedStyle::default();
        root.font_size = 12.0;
        root.line_height = LineHeight::Px(17.5);
        let parts = spook_css::Parts {
            cue: Some(root.into()),
            cue_sized: true,
            cue_line_height: true,
            ..Default::default()
        };
        let mut style = ComputedStyle::default();
        style.parts = Some(parts.into());
        for vertical in ["rl", "lr"] {
            let settings = Settings { vertical, line: Some(0.0), ..Default::default() };
            let cue = webvtt::Caption::parse("A字、B\nC。D", settings);
            let caption = Caption::new(vec![unstyled(cue)]);
            for (width, height, bar) in [(240.0, 200.0, 0.0), (160.0, 144.0, 40.0), (240.0, 200.0, 0.0)] {
                let area = [7.0, 9.0, width, height];
                let mut items = Vec::new();
                caption.draw(area, film(), bar, &style, &fonts, &mut items);
                let left = if vertical == "rl" { 7.0 + width - 35.0 } else { 7.0 };
                let mut clips = Vec::new();
                let mut centers = Vec::new();
                let mut turns = Vec::new();
                for item in &items {
                    match item {
                        DisplayItem::PushClip { rect, .. } => clips.push(*rect),
                        DisplayItem::PushTransform(turn) => turns.push(*turn),
                        DisplayItem::Text { origin, shaped, .. } => {
                            centers.push(origin[1]);
                            let mut upright: Vec<_> = shaped.runs.iter().map(|r| r.upright).collect();
                            upright.dedup();
                            assert_eq!(upright, [false, true, false]);
                            assert!(origin[0] >= 0.0 && origin[0] + shaped.width <= height - bar);
                        }
                        _ => {}
                    }
                }
                assert_eq!(clips, [area, [left, 9.0, 35.0, height - bar]]);
                assert_eq!(turns, [[0.0, 1.0, -1.0, 0.0, left + 35.0, 9.0]]);
                assert_eq!(centers, if vertical == "rl" { [8.75, 26.25] } else { [26.25, 8.75] });
            }
        }
    }

    #[test]
    fn long_vertical_cues_retain_wrap_until_direction_or_geometry_changes() {
        let fonts = Fonts::new();
        let mut font = ComputedStyle::default().font();
        font.families = [FontFamily::Monospace].into();
        font.size = 16.0;
        let mut mixed = font.clone();
        mixed.vertical = Some(Orientation::Mixed);
        let advance = fonts.shape(&mixed, "M").width;
        assert!(advance > 0.0);
        let text = "M".repeat(320);
        let make = |vertical| {
            let settings = Settings { vertical, line: Some(0.0), ..Default::default() };
            vec![unstyled(webvtt::Caption::parse(&text, settings))]
        };
        let height = 32.5 * advance;
        let g = Geometry { width: 400.0, height, step: 20.0, bar: 12.0 * advance };
        let classes = CueClasses::default();
        let rl = make("rl");
        let lr = make("lr");
        let shown = Lines::new(font.clone(), g, &fonts, &rl, &classes, VIEW, None);
        let check = |lines: &Lines, count, rect| {
            let layout = &lines.boxes[0];
            assert_eq!(layout.visible(), Some(rect));
            assert_eq!(layout.rows.len(), count);
            assert!(layout.rows.iter().all(|row| row.width <= rect[3]));
            let bytes: usize = layout.rows.iter().flat_map(|row| &row.runs).map(|run| run.bytes).sum();
            assert_eq!(bytes, text.len());
        };
        let right = [80.0, 0.0, 320.0, height - g.bar];
        check(&shown, MAX_CAPTION_ROWS, right);
        let flipped = Lines::new(font.clone(), g, &fonts, &lr, &classes, VIEW, Some((&rl, &shown)));
        check(&flipped, MAX_CAPTION_ROWS, [0.0, 0.0, 320.0, height - g.bar]);
        let full = Geometry { bar: 0.0, ..g };
        let hidden = Lines::new(font.clone(), full, &fonts, &rl, &classes, VIEW, Some((&rl, &shown)));
        check(&hidden, MAX_CAPTION_ROWS, right);
        let changed = Lines::new(font.clone(), full, &fonts, &lr, &classes, VIEW, Some((&rl, &hidden)));
        check(&changed, 10, [0.0, 0.0, 200.0, height]);
        let back = Lines::new(font.clone(), g, &fonts, &lr, &classes, VIEW, Some((&lr, &changed)));
        check(&back, MAX_CAPTION_ROWS, [0.0, 0.0, 320.0, height - g.bar]);
        // One fewer column fits. Reject the entire cue without spending the
        // allowance needed by the following cue.
        let narrow = Geometry { width: 300.0, ..g };
        let mut cues = make("lr");
        cues.push(unstyled(webvtt::Caption::parse("B", Settings::default())));
        let overflow = Lines::new(font, narrow, &fonts, &cues, &classes, VIEW, Some((&lr, &back)));
        assert!(overflow.boxes[0].rows.is_empty());
        assert_eq!(overflow.boxes[0].visible(), None);
        assert!(overflow.boxes[1].visible().is_some());
    }

    #[test]
    fn vertical_and_horizontal_cues_share_the_row_limit() {
        let fonts = Fonts::new();
        let geometry = Geometry { width: 500.0, height: 400.0, step: 20.0, bar: 40.0 };
        let make = |vertical, text: &str| {
            let settings = Settings { vertical, ..Default::default() };
            unstyled(webvtt::Caption::parse(text, settings))
        };
        let mut cues = vec![make("lr", &"A\n".repeat(MAX_CAPTION_ROWS + 1)), make("", "B")];
        cues.extend((0..MAX_CAPTION_ROWS).map(|_| make("rl", "C")));
        let font = ComputedStyle::default().font();
        let lines = Lines::new(font, geometry, &fonts, &cues, &CueClasses::default(), VIEW, None);
        assert!(lines.boxes[0].rows.is_empty());
        assert_eq!(lines.boxes[1].placed, Some([0.0, 340.0, 500.0, 20.0]));
        assert_eq!(lines.boxes.iter().map(|b| b.rows.len()).sum::<usize>(), MAX_CAPTION_ROWS);
        assert!(lines.boxes[2..].iter().all(|b| b.visible().is_none()));
    }

    #[test]
    fn percentage_anchors_use_the_whole_box_and_physical_position_edges() {
        // Pinned processing-model/line_50_percent and
        // line_negative_snap_to_lines_false use a 320 by 180 viewport.
        let geometry = Geometry { width: 320.0, height: 180.0, step: 9.0, bar: 0.0 };
        for (line, line_align, top) in [
            (50.0, "start", 90.0),
            (50.0, "center", 81.0),
            (50.0, "end", 72.0),
            (-25.0, "end", 162.0),
            (125.0, "end", 162.0),
        ] {
            for (position_align, left) in [("line-left", 160.0), ("center", 120.0), ("line-right", 80.0)] {
                let settings = Settings {
                    snap_to_lines: false,
                    line: Some(line),
                    line_align,
                    position: Some(50.0),
                    position_align,
                    align: "start",
                    size: 25.0,
                    ..Default::default()
                };
                for rtl in [false, true] {
                    let span = Span::anchored(&settings, rtl, geometry.width);
                    assert_eq!(span.place(&settings, 18.0, geometry, &[]), Some([left, top, 80.0, 18.0]));
                }
            }
        }
    }

    #[test]
    fn fractional_percentage_collisions_prefer_highest_then_leftmost() {
        let geometry = Geometry { width: 100.0, height: 100.0, step: 10.0, bar: 0.0 };
        for (anchor, line_align, position_align) in
            [(30.1, "start", "line-left"), (35.1, "center", "center"), (40.1, "end", "line-right")]
        {
            let s = Settings {
                snap_to_lines: false,
                line: Some(anchor),
                line_align,
                position: Some(anchor),
                position_align,
                size: 10.0,
                ..Default::default()
            };
            let span = Span::anchored(&s, false, geometry.width);
            let place = |used: &[Area]| span.place(&s, 10.0, geometry, used).unwrap();
            let initial = place(&[]);
            assert_eq!(initial, [30.1, 30.1, 10.0, 10.0]);
            assert_eq!(place(&[initial]), [30.1, 20.1, 10.0, 10.0]);
            assert_eq!(place(&[[30.1, 0.0, 10.0, 100.0]]), [20.1, 30.1, 10.0, 10.0]);
        }
    }

    #[test]
    fn percentage_cues_use_the_closest_free_corner_and_break_ties_by_position() {
        let geometry = Geometry { width: 100.0, height: 100.0, step: 10.0, bar: 0.0 };
        let s = Settings {
            snap_to_lines: false,
            line: Some(50.0),
            line_align: "center",
            position: Some(50.0),
            position_align: "center",
            size: 20.0,
            ..Settings::default()
        };
        let span = Span::new(&s, "A", geometry.width);
        let place = |used: &[Area]| span.place(&s, 20.0, geometry, used).unwrap();
        let center = place(&[]);
        assert_eq!(center, [40.0, 40.0, 20.0, 20.0]);
        // Four equally close positions: prefer the highest.
        assert_eq!(place(&[center]), [40.0, 20.0, 20.0, 20.0]);
        let column = [40.0, 0.0, 20.0, 100.0];
        let row = [0.0, 40.0, 100.0, 20.0];
        assert_eq!(place(&[column]), [20.0, 40.0, 20.0, 20.0]);
        assert_eq!(place(&[column, row]), [20.0, 20.0, 20.0, 20.0]);
        assert_eq!(place(&[row, column]), place(&[column, row]));
        assert_eq!(place(&[[0.0, 0.0, 100.0, 100.0]]), center);
    }

    #[test]
    fn percentage_distance_uses_the_authored_anchor_before_controls_clearance() {
        let geometry = Geometry { width: 100.0, height: 100.0, step: 10.0, bar: 20.0 };
        let mut s = Settings {
            snap_to_lines: false,
            line: Some(100.0),
            position: Some(60.0),
            position_align: "line-right",
            size: 20.0,
            align: "left",
            ..Settings::default()
        };
        let span = Span::new(&s, "A", geometry.width);
        let occupied = [[40.0, 60.0, 20.0, 20.0]];
        // Measured from y=100, moving sideways above the bar is closer
        // than moving an additional row up, even though both clear it.
        let placed = span.place(&s, 20.0, geometry, &occupied).unwrap();
        assert_eq!(placed, [20.0, 60.0, 20.0, 20.0]);
        s.line = Some(50.0);
        s.line_align = "end";
        assert_eq!(span.place(&s, 20.0, geometry, &[]).unwrap()[1], 30.0);
        s.line = None;
        assert_eq!(span.place(&s, 20.0, geometry, &[]).unwrap()[1], 60.0);
        assert_eq!(span.place(&s, 90.0, geometry, &[]), None);
    }

    #[test]
    fn percentage_cue_clips_follow_sideways_placement_when_controls_hide() {
        let fonts = Fonts::new();
        let style = ComputedStyle::default();
        let make = |text| {
            let settings = Settings {
                snap_to_lines: false,
                line: Some(100.0),
                position: Some(50.0),
                position_align: "line-left",
                size: 12.5,
                ..Settings::default()
            };
            unstyled(webvtt::Caption::parse(text, settings))
        };
        let caption = Caption::new(vec![make("A"), make("B")]);
        let draw = |bar| {
            let mut items = Vec::new();
            caption.draw([5.0, 7.0, 200.0, 100.0], film(), bar, &style, &fonts, &mut items);
            items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::PushClip { rect, .. } => Some(*rect),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let clips = draw(50.0);
        assert_eq!(clips.len(), 3);
        assert_eq!((clips[1][0], clips[2][0]), (105.0, 80.0));
        assert_eq!(clips[1][1], clips[2][1]);
        assert!((clips[2][1] + clips[2][3] - 57.0).abs() < 0.001);
        assert_eq!(draw(0.0), clips);
    }

    #[test]
    fn percentage_lines_anchor_the_whole_box_and_respect_controls() {
        let mut s = Settings { snap_to_lines: false, line: Some(50.0), ..Settings::default() };
        let span = Span::new(&s, "A", 100.0);
        let geometry = Geometry { width: 100.0, height: 100.0, step: 10.0, bar: 20.0 };
        let place = |s: &Settings, used: &[Area]| span.place(s, 20.0, geometry, used).unwrap();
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
