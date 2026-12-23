//! `RelativeTimeFormat`: "in 3 days" and "yesterday".

use std::rc::Rc;

use super::data::Section;
use super::decimal::Number;
use super::number::{NumberFormat, Part};
use super::{Choice, choices};

choices! {
    RelativeStyle { Long = "long", Short = "short", Narrow = "narrow" }
    Numeric { Always = "always", Auto = "auto" }
    RelativeUnit {
        Second = "second", Minute = "minute", Hour = "hour", Day = "day", Week = "week", Month = "month",
        Quarter = "quarter", Year = "year",
    }
}

#[derive(Debug)]
pub struct RelativeTimeFormat {
    pub style: RelativeStyle,
    pub numeric: Numeric,
    pub format: NumberFormat,
    section: Rc<Section>,
}

impl RelativeTimeFormat {
    pub fn new(format: NumberFormat, style: RelativeStyle, numeric: Numeric) -> Self {
        let section = Section::open("fields", &format.data);
        Self { style, numeric, format, section }
    }

    /// Writes a distance in time. The parts of the number are marked.
    pub fn format(&self, value: f64, unit: RelativeUnit) -> Vec<(Part, bool)> {
        let prefix = format!("{}/{}", unit.name(), self.style.name());
        if self.numeric == Numeric::Auto {
            // Minus zero is now, too.
            let name = self.section.get(&format!("{prefix}/is/{}", value + 0.0));
            if let Some(name) = name {
                return vec![(Part::new("literal", name), false)];
            }
        }
        let tense = if value.is_sign_negative() { "past" } else { "future" };
        let value = Number::from(value.abs());
        let category = self.format.category(&value);
        let pattern = self.section.get(&format!("{prefix}/{tense}/{category}"));
        let pattern = pattern.unwrap_or_else(|| self.section.text(&format!("{prefix}/{tense}/other")));
        let (before, after) = pattern.split_once("{0}").unwrap_or((pattern, ""));
        let number = self.format.format(&value).into_iter().map(|part| (part, true));
        let literal = |text: &str| (!text.is_empty()).then(|| (Part::new("literal", text), false));
        let has_number = pattern.contains("{0}");
        let number = number.filter(|_| has_number);
        literal(before).into_iter().chain(number).chain(literal(after)).collect()
    }
}
