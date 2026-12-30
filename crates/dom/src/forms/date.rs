//! Date inputs keep incomplete calendar parts separate from the ISO form value.

use crate::Element;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    #[default]
    Month,
    Day,
    Year,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DateEdit {
    pub month: Option<u32>,
    pub day: Option<u32>,
    pub year: Option<u32>,
    pub part: Part,
    /// Digits already typed into the current part, including leading zeroes.
    pub digits: u8,
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-date-string>
pub fn parse(text: &str) -> Option<(u32, u32, u32)> {
    let (year, rest) = text.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if !(4..=6).contains(&year.len()) || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let digits = |s: &str| s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
    let (y, m, d) = (digits(year)?, digits(month)?, digits(day)?);
    let leap = y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let last = match m {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (y > 0 && (1..=last).contains(&d)).then_some((y, m, d))
}

impl DateEdit {
    pub fn from_iso(text: &str) -> Option<Self> {
        let (year, month, day) = parse(text)?;
        Some(Self { year: Some(year), month: Some(month), day: Some(day), ..Self::default() })
    }

    pub fn get(element: &Element) -> Option<Self> {
        if !element.is_html("input") || !element.attr("type").is_some_and(|s| s.eq_ignore_ascii_case("date"))
        {
            return None;
        }
        let extra = element.extra.as_deref();
        if let Some(date) = extra.and_then(|e| e.date.as_deref()) {
            return Some(*date);
        }
        let value = extra.and_then(|e| e.value.as_deref()).or_else(|| element.attr("value"));
        Some(value.and_then(Self::from_iso).unwrap_or_default())
    }

    pub fn has_input(self) -> bool {
        self.year.is_some() || self.month.is_some() || self.day.is_some()
    }

    pub fn value(self) -> String {
        let (Some(y), Some(m), Some(d)) = (self.year, self.month, self.day) else { return String::new() };
        let text = format!("{y:04}-{m:02}-{d:02}");
        if parse(&text).is_some() { text } else { String::new() }
    }

    pub fn shown(self) -> String {
        let month = self.month.map_or_else(|| "mm".to_owned(), |n| format!("{n:02}"));
        let day = self.day.map_or_else(|| "dd".to_owned(), |n| format!("{n:02}"));
        let year = self.year.map_or_else(|| "yyyy".to_owned(), |n| format!("{n:04}"));
        format!("{month}/{day}/{year}")
    }

    pub fn selection(self, width: usize) -> (usize, usize) {
        match self.part {
            Part::Month => (0, 2),
            Part::Day => (3, 5),
            Part::Year => (6, width),
            Part::All => (0, width),
        }
    }

    pub fn at(offset: u32) -> Part {
        match offset {
            0..=2 => Part::Month,
            3..=5 => Part::Day,
            _ => Part::Year,
        }
    }
}
