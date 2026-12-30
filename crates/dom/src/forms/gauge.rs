//! The scale of a `<progress>` or `<meter>`, shared by scripts and painting.
//! <https://html.spec.whatwg.org/multipage/form-elements.html#the-meter-element>

use super::number::parse_start;
use crate::Element;

/// How good the value of a `<meter>` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Best,
    Middling,
    Worst,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gauge {
    pub min: f64,
    pub max: f64,
    pub low: f64,
    pub high: f64,
    pub optimum: f64,
    /// `None` if nobody knows how far a `<progress>` is.
    pub value: Option<f64>,
}

impl Gauge {
    pub fn new(element: &Element) -> Self {
        let read = |name| element.attr(name).and_then(parse_start);
        if element.name == "progress" {
            let max = read("max").filter(|n| *n > 0.0).unwrap_or(1.0);
            let value = read("value").map(|n| n.clamp(0.0, max));
            return Self { min: 0.0, max, low: 0.0, high: max, optimum: max, value };
        }
        let min = read("min").unwrap_or(0.0);
        let max = read("max").unwrap_or(1.0).max(min);
        let low = read("low").unwrap_or(min).clamp(min, max);
        let high = read("high").unwrap_or(max).clamp(low, max);
        let optimum = read("optimum").unwrap_or_else(|| min.midpoint(max)).clamp(min, max);
        Self { min, max, low, high, optimum, value: Some(read("value").unwrap_or(0.0).clamp(min, max)) }
    }

    /// From 0 to 1.
    pub fn fraction(&self) -> Option<f64> {
        let span = self.max - self.min;
        self.value.map(|value| if span > 0.0 { (value - self.min) / span } else { 0.0 })
    }

    pub fn level(&self) -> Level {
        let value = self.value.unwrap_or(self.min);
        // How many of the two limits are between the value and the best part.
        let steps = if self.optimum < self.low {
            u8::from(value > self.low) + u8::from(value > self.high)
        } else if self.optimum > self.high {
            u8::from(value < self.high) + u8::from(value < self.low)
        } else {
            u8::from(value < self.low || value > self.high)
        };
        match steps {
            0 => Level::Best,
            1 => Level::Middling,
            _ => Level::Worst,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Gauge, Level};
    use crate::{Attribute, Document};

    fn gauge(name: &str, attributes: &str) -> Gauge {
        let mut document = Document::new();
        let read = |pair: &str| {
            let (name, value) = pair.split_once('=').unwrap();
            Attribute::new(name, value)
        };
        let node = document
            .create_element(name, attributes.split(' ').filter(|p| !p.is_empty()).map(read).collect());
        Gauge::new(document.element(node).unwrap())
    }

    #[test]
    fn values_stay_within_their_limits() {
        assert_eq!(gauge("progress", "").fraction(), None);
        assert_eq!(gauge("progress", "value=3 max=4").fraction(), Some(0.75));
        assert_eq!(gauge("progress", "value=9 max=4").fraction(), Some(1.0));
        assert_eq!(gauge("progress", "value=.5 max=-4").fraction(), Some(0.5));
        assert_eq!(gauge("meter", "min=10 max=20 value=15").fraction(), Some(0.5));
        assert_eq!(gauge("meter", "min=10 max=5 value=15").fraction(), Some(0.0));
    }

    #[test]
    fn meters_know_how_good_their_value_is() {
        let level = |value, optimum| {
            gauge("meter", &format!("max=10 low=3 high=7 value={value} optimum={optimum}")).level()
        };
        assert_eq!([2, 5, 8].map(|value| level(value, 5)), [Level::Middling, Level::Best, Level::Middling]);
        assert_eq!([2, 5, 8].map(|value| level(value, 1)), [Level::Best, Level::Middling, Level::Worst]);
        assert_eq!([2, 5, 8].map(|value| level(value, 9)), [Level::Worst, Level::Middling, Level::Best]);
        assert_eq!(gauge("meter", "value=.2").level(), Level::Best);
    }
}
