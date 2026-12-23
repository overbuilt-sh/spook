//! `ListFormat`: joining things with commas and words.

use icu_properties::{CodePointMapData, props::Script};

use super::data::Section;
use super::{Choice, choices};

choices! {
    ListType { Conjunction = "conjunction", Disjunction = "disjunction", Unit = "unit" }
    ListStyle { Long = "long", Short = "short", Narrow = "narrow" }
}

#[derive(Debug)]
pub struct ListFormat {
    pub locale: String,
    pub list_type: ListType,
    pub style: ListStyle,
    language: String,
    start: String,
    middle: String,
    end: String,
    pair: String,
}

/// Text between the items of a list, or the number of an item.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Literal(String),
    Item(usize),
}

impl ListFormat {
    pub fn new(locale: String, data: &str, list_type: ListType, style: ListStyle) -> Self {
        let section = Section::open("lists", data);
        let kind = match list_type {
            ListType::Conjunction => "standard",
            ListType::Disjunction => "or",
            ListType::Unit => "unit",
        };
        let kind = match style {
            ListStyle::Long => kind.to_owned(),
            _ => format!("{kind}-{}", style.name()),
        };
        let get = |name: &str| section.text(&format!("{kind}/{name}")).to_owned();
        Self {
            locale,
            list_type,
            style,
            language: data.split('-').next().unwrap_or_default().to_owned(),
            start: get("start"),
            middle: get("middle"),
            end: get("end"),
            pair: get("2"),
        }
    }

    /// Joins items. Their text is needed as some words change before others.
    pub fn pieces(&self, items: &[String]) -> Vec<Piece> {
        let (Some(last), count) = (items.last(), items.len()) else { return Vec::new() };
        if count == 1 {
            return vec![Piece::Item(0)];
        }
        if count == 2 {
            return fill(&self.adapted(&self.pair, last), vec![Piece::Item(0)], vec![Piece::Item(1)]);
        }
        let mut pieces =
            fill(&self.adapted(&self.end, last), vec![Piece::Item(count - 2)], vec![Piece::Item(count - 1)]);
        for index in (0..count - 2).rev() {
            let pattern = if index == 0 { &self.start } else { &self.middle };
            pieces = fill(pattern, vec![Piece::Item(index)], pieces);
        }
        pieces
    }

    fn adapted(&self, pattern: &str, next: &str) -> String {
        let next = next.to_lowercase();
        match self.language.as_str() {
            // "e" stands for "y" before the same sound, and "u" for "o".
            "es" => {
                let after_h = next.strip_prefix('h').unwrap_or(&next);
                let is_diphthong = next.starts_with("hia") || next.starts_with("hie");
                if after_h.starts_with('i') && !is_diphthong {
                    return pattern.replace(" y ", " e ");
                }
                let is_eleven = next == "11" || next.starts_with("11 ");
                if after_h.starts_with('o') || next.starts_with('8') || is_eleven {
                    return pattern.replace(" o ", " u ");
                }
            }
            // The prefix for "and" needs a hyphen before other scripts.
            "he" => {
                let script = next.chars().next().map(|c| CodePointMapData::<Script>::new().get(c));
                if script.is_some_and(|script| script != Script::Hebrew) {
                    return pattern.replace("\u{5d5}{1}", "\u{5d5}-{1}");
                }
            }
            _ => {}
        }
        pattern.to_owned()
    }
}

/// Puts pieces in the two places of a pattern.
fn fill(pattern: &str, first: Vec<Piece>, second: Vec<Piece>) -> Vec<Piece> {
    let (before, rest) = pattern.split_once("{0}").unwrap_or(("", pattern));
    let (between, after) = rest.split_once("{1}").unwrap_or((rest, ""));
    let literal = |text: &str| vec![Piece::Literal(text.to_owned())];
    let mut out: Vec<Piece> = Vec::new();
    for piece in [literal(before), first, literal(between), second, literal(after)].into_iter().flatten() {
        match (out.last_mut(), piece) {
            (_, Piece::Literal(text)) if text.is_empty() => {}
            (Some(Piece::Literal(last)), Piece::Literal(text)) => last.push_str(&text),
            (_, piece) => out.push(piece),
        }
    }
    out
}
