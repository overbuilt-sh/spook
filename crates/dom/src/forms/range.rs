//! The scale of a slider, shared by the form value, input and painting.
//! <https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range)>

use super::number::{parse, step, step_point};
use crate::Element;

pub struct Slider {
    pub min: f64,
    pub max: f64,
    step: Option<f64>,
    base: f64,
}

impl Slider {
    pub fn new(element: &Element) -> Self {
        let read = |name| element.attr(name).and_then(parse);
        let min = read("min");
        // The implicit minimum is not a step base. A specified value can
        // anchor the grid even after a user or a script changes the value.
        let base = min.or_else(|| read("value")).unwrap_or(0.0);
        let min = min.unwrap_or(0.0);
        let max = read("max").unwrap_or(100.0).max(min);
        Self { min, max, step: step(element, 1.0), base }
    }

    pub fn sanitize(&self, text: &str) -> f64 {
        self.snap(parse(text).unwrap_or_else(|| self.min.midpoint(self.max)))
    }

    /// The nearest legal step, preferring the larger value at a tie.
    pub fn snap(&self, wanted: f64) -> f64 {
        let wanted = wanted.clamp(self.min, self.max);
        let value = self.step.and_then(|step| self.nearest(wanted, step)).unwrap_or(wanted);
        if value == 0.0 { 0.0 } else { value }
    }

    fn nearest(&self, wanted: f64, step: f64) -> Option<f64> {
        let at = (wanted - self.base) / step;
        if !at.is_finite() {
            return None;
        }
        // A decimal half step can fall just short in binary, especially
        // when subtracting a large base. Only allow for rounding error.
        let error = 2.0 * f64::EPSILON * wanted.abs().max(self.base.abs()) / step;
        let lower = at.floor();
        let index = if at - lower >= 0.5 - error.min(1e-9) { lower + 1.0 } else { lower };
        // A partial step at either bound can put the closer point outside.
        let point = |index| step_point(self.base, step, index);
        let mut value = point(index);
        if value > self.max {
            value = point(index - 1.0);
        } else if value < self.min {
            value = point(index + 1.0);
        }
        (self.min..=self.max).contains(&value).then_some(value)
    }

    fn percent(&self) -> f64 {
        let span = self.max - self.min;
        if span.is_finite() { span / 100.0 } else { self.max / 100.0 - self.min / 100.0 }
    }

    /// One keyboard or assistive step, including continuous sliders.
    pub fn increment(&self) -> f64 {
        self.step.unwrap_or_else(|| self.percent())
    }

    /// A key moves by one step (1% for a continuous scale), or about a
    /// tenth of the scale for a page. Always move by at least one step.
    pub fn advance(&self, value: f64, increase: bool, page: bool) -> f64 {
        let step = self.increment();
        if step == 0.0 {
            return value;
        }
        let count = if page {
            // As in nearest(), allow for decimal ties falling just below
            // half a step after subtracting the bounds and scaling.
            let steps = 10.0 * self.percent() / step;
            let error = 4.0 * f64::EPSILON * steps;
            (steps + error.min(1e-9)).round().max(1.0)
        } else {
            1.0
        };
        self.snap(step_point(value, step, if increase { count } else { -count }))
    }

    /// Fraction of the track from its minimum end. A reversed or empty range
    /// stays at that end. Finite limits can still have an infinite difference.
    pub fn fraction(&self, value: f64) -> f64 {
        let span = self.max - self.min;
        if span == 0.0 {
            0.0
        } else if span.is_finite() {
            (value - self.min) / span
        } else {
            (value / 2.0 - self.min / 2.0) / (self.max / 2.0 - self.min / 2.0)
        }
    }

    pub fn at(&self, fraction: f64) -> f64 {
        let f = fraction.clamp(0.0, 1.0);
        self.snap(self.min * (1.0 - f) + self.max * f)
    }
}
