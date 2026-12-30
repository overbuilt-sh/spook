//! Grid templates as text.

use super::{length, number, quoted, write_ident};
use crate::values::LengthPercentage;
use crate::values::grid::{Areas, Breadth, Template, Times, Track, Written};
use std::rc::Rc;

pub fn track(track: &Track<LengthPercentage>) -> String {
    let breadth = |breadth: &Breadth<LengthPercentage>| match breadth {
        Breadth::Fixed(fixed) => length(fixed),
        Breadth::Fraction(n) => format!("{}fr", number(*n)),
        Breadth::MinContent => "min-content".to_owned(),
        Breadth::MaxContent => "max-content".to_owned(),
        Breadth::Auto => "auto".to_owned(),
    };
    if let Some(limit) = &track.limit {
        return format!("fit-content({})", length(limit));
    }
    if track.min == track.max || (track.min == Breadth::Auto && matches!(track.max, Breadth::Fraction(_))) {
        return breadth(&track.max);
    }
    format!("minmax({}, {})", breadth(&track.min), breadth(&track.max))
}

fn names(names: &[Rc<str>]) -> String {
    let mut text = String::from("[");
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        write_ident(name, &mut text);
    }
    text.push(']');
    text
}

fn written(parts: &[Written<LengthPercentage>]) -> String {
    let part = |part: &Written<LengthPercentage>| match part {
        Written::Names(own) => names(own),
        Written::Track(own) => track(own),
        Written::Repeat(times, inner) => {
            let times = match times {
                Times::Count(count) => count.to_string(),
                Times::Fill => "auto-fill".to_owned(),
                Times::Fit => "auto-fit".to_owned(),
            };
            format!("repeat({times}, {})", written(inner))
        }
    };
    parts.iter().map(part).collect::<Vec<_>>().join(" ")
}

/// The computed value of `grid-template-columns` or `grid-template-rows`.
pub fn template(template: &Template<LengthPercentage>) -> String {
    let text = written(&template.written);
    match (&template.subgrid, text.is_empty()) {
        (Some(_), true) => "subgrid".to_owned(),
        (Some(_), false) => format!("subgrid {text}"),
        (None, true) => "none".to_owned(),
        (None, false) => text,
    }
}

pub fn areas(areas: &Areas) -> String {
    if areas.rows == 0 {
        return "none".to_owned();
    }
    let mut cells = vec![vec!["."; areas.columns]; areas.rows];
    for area in &areas.named {
        for row in &mut cells[area.rows[0]..area.rows[1]] {
            row[area.columns[0]..area.columns[1]].fill(&area.name);
        }
    }
    cells.iter().map(|row| quoted(&row.join(" "))).collect::<Vec<_>>().join(" ")
}

pub fn flow(by_column: bool, dense: bool) -> String {
    match (by_column, dense) {
        (false, false) => "row",
        (false, true) => "dense",
        (true, false) => "column",
        (true, true) => "column dense",
    }
    .to_owned()
}
