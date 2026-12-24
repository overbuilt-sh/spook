//! Controls for dates and times, whose fields the user fills in one by one.

use super::activation::fire_input;
use super::{forms, pickers};
use crate::dom::events;
use crate::webidl::Cx;
use spook_dom::moments::{Draft, Formats, Piece, Unit, date_of};
use spook_dom::{Element, NodeId};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// How a language writes dates and times in fields.
pub fn formats(language: &str) -> Arc<Formats> {
    let pieces = |fields: &str| -> Vec<Piece> {
        let written = spook_js::written(language, fields).into_iter();
        let pieces = written.filter_map(|piece| {
            Some(match piece {
                spook_js::Piece::Between(text) => Piece::Between(text),
                spook_js::Piece::Field(letter) => Piece::Field(match letter {
                    'y' => Unit::Year,
                    'M' => Unit::Month,
                    'd' => Unit::Day,
                    'a' => Unit::HalfDay,
                    'h' | 'H' => Unit::Hour,
                    'm' => Unit::Minute,
                    's' => Unit::Second,
                    _ => return None,
                }),
            })
        });
        pieces.collect()
    };
    let is_english = language.split('-').next() == Some("en");
    let week = if is_english { "Week " } else { "" };
    let week = vec![
        Piece::Between(week.to_owned()),
        Piece::Field(Unit::Week),
        Piece::Between(if is_english { ", " } else { "/" }.to_owned()),
        Piece::Field(Unit::Year),
    ];
    Arc::new(Formats {
        date: pieces("yMd"),
        month: pieces("yM"),
        week,
        time: pieces("jm"),
        time_with_seconds: pieces("jms"),
        letters: if is_english { ['y', 'm', 'd', 'w'] } else { ['-'; 4] },
    })
}

/// The least and the greatest number in a field.
fn limits(unit: Unit, has_half_days: bool) -> (u32, u32) {
    match unit {
        Unit::Year => (1, 9999),
        Unit::Month => (1, 12),
        Unit::Day => (1, 31),
        Unit::Week => (1, 53),
        Unit::HalfDay => (0, 1),
        Unit::Hour if has_half_days => (1, 12),
        Unit::Hour => (0, 23),
        Unit::Minute | Unit::Second => (0, 59),
    }
}

/// A control for a date or time that is in use.
struct Dated {
    kind: &'static str,
    has_half_days: bool,
    units: Vec<Unit>,
    /// The field that the user is in.
    at: usize,
    draft: Draft,
    is_mutable: bool,
}

pub fn is_dated(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(Element::is_dated)
}

fn dated(cx: &Cx, node: NodeId) -> Option<Dated> {
    let document = cx.world.document.borrow();
    let (_, fields) = document.dated_text(node)?;
    let element = document.element(node)?;
    let (kind, extra) = (element.input_type(), element.extra.as_ref());
    let has_half_days = document.formats().has_half_days();
    let value = forms::value(&document, node);
    let draft = extra.and_then(|extra| extra.draft.as_deref().copied());
    let draft = draft.or_else(|| Draft::read(kind, &value, has_half_days)).unwrap_or_default();
    let units: Vec<Unit> = fields.into_iter().map(|(unit, _)| unit).collect();
    let unit = extra.and_then(|extra| extra.unit);
    let at = unit.and_then(|unit| units.iter().position(|other| *other == unit)).unwrap_or(0);
    let is_mutable = element.attr("readonly").is_none() && !document.is_disabled(node);
    Some(Dated { kind, has_half_days, units, at, draft, is_mutable })
}

/// Goes to a field.
fn enter(cx: &Cx, node: NodeId, unit: Option<Unit>) {
    cx.world.input.digits.take();
    let mut document = cx.world.document.borrow_mut();
    if let Some(element) = document.element_mut(node) {
        element.extra_mut().unit = unit;
    }
}

/// Goes to the first field, or the last one.
pub fn start(cx: &Cx, node: NodeId, is_backward: bool) {
    let unit = dated(cx, node).and_then(|dated| {
        if is_backward { dated.units.last().copied() } else { dated.units.first().copied() }
    });
    enter(cx, node, unit);
}

/// Goes to the next field, or the one before. Returns whether there is one.
pub fn advance(cx: &Cx, node: NodeId, is_backward: bool) -> bool {
    let Some(dated) = dated(cx, node) else { return false };
    let next = if is_backward { dated.at.checked_sub(1) } else { Some(dated.at + 1) };
    let unit = next.and_then(|next| dated.units.get(next));
    if let Some(unit) = unit {
        enter(cx, node, Some(*unit));
    }
    unit.is_some()
}

/// The mouse was pressed at this place in the text.
pub fn press(cx: &Cx, node: NodeId, offset: Option<u32>) {
    let unit = {
        let document = cx.world.document.borrow();
        let Some((text, fields)) = document.dated_text(node) else { return };
        let at = crate::dom::text::byte(&text, offset.unwrap_or(0));
        // Between two fields, the first one is closer or as close.
        fields.iter().find(|(_, range)| at <= range.end).or(fields.last()).map(|(unit, _)| *unit)
    };
    enter(cx, node, unit);
}

/// Gives a field another number, or none.
fn set(cx: &mut Cx, node: NodeId, dated: &Dated, number: Option<u32>) {
    let mut draft = dated.draft;
    draft.set(dated.units[dated.at], number);
    if number.is_some() && draft.get(Unit::Second).is_none() {
        draft.set(Unit::Second, dated.units.contains(&Unit::Minute).then_some(0));
    }
    let is_empty = dated.units.iter().all(|unit| draft.get(*unit).is_none());
    let before = forms::value(&cx.world.document.borrow(), node);
    let value = draft.value(dated.kind, dated.has_half_days);
    forms::set_value(cx, node, value.as_deref().unwrap_or(""));
    if value.is_none()
        && !is_empty
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node)
    {
        element.extra_mut().draft = Some(draft.into());
    }
    if value.unwrap_or_default() != before {
        fire_input(cx, node);
        events::fire_at(cx, node, "change", true, false);
    }
}

fn this_year() -> u32 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u32::try_from(date_of((since.as_secs() / 86_400) as i64).0).unwrap_or(2000)
}

/// What a key does in such a control. Returns whether it is for that.
pub fn key(cx: &mut Cx, node: NodeId, key: &str) -> bool {
    let Some(dated) = dated(cx, node) else { return false };
    let Some(&unit) = dated.units.get(dated.at) else { return false };
    let (least, most) = limits(unit, dated.has_half_days);
    match key {
        "ArrowLeft" | "ArrowRight" => {
            let is_rtl = cx.world.document.borrow().is_rtl(node);
            advance(cx, node, (key == "ArrowLeft") != is_rtl);
        }
        _ if !dated.is_mutable => return false,
        "ArrowUp" | "ArrowDown" => {
            cx.world.input.digits.take();
            let is_up = key == "ArrowUp";
            let number = match dated.draft.get(unit) {
                Some(number) if is_up => {
                    if number >= most {
                        least
                    } else {
                        number + 1
                    }
                }
                Some(number) => {
                    if number <= least {
                        most
                    } else {
                        number - 1
                    }
                }
                None if unit == Unit::Year => this_year(),
                None => {
                    if is_up {
                        least
                    } else {
                        most
                    }
                }
            };
            set(cx, node, &dated, Some(number));
        }
        "Backspace" | "Delete" => {
            cx.world.input.digits.take();
            set(cx, node, &dated, None);
        }
        " " | "F4" => return pickers::open(cx, node),
        letter if unit == Unit::HalfDay => match letter {
            "a" | "A" => set(cx, node, &dated, Some(0)),
            "p" | "P" => set(cx, node, &dated, Some(1)),
            _ => return letter.chars().count() == 1,
        },
        _ => {
            let mut letters = key.chars();
            let (Some(letter), None) = (letters.next(), letters.next()) else { return false };
            let Some(digit) = letter.to_digit(10) else {
                // Whoever writes "24." or "24/" goes on with the next field.
                if letter.is_ascii_punctuation() && cx.world.input.digits.take().is_some() {
                    advance(cx, node, false);
                }
                return true;
            };
            let known = cx.world.input.digits.take().filter(|(other, ..)| *other == node);
            let (number, count) = known.map_or((0, 0), |(_, number, count)| (number, count));
            let (number, count) = match number * 10 + digit {
                number if number <= most => (number, count + 1),
                _ => (digit, 1),
            };
            let length = if unit == Unit::Year { 4 } else { 2 };
            // A zero alone may still become something.
            set(cx, node, &dated, (number >= least).then_some(number));
            if count >= length || number * 10 > most {
                advance(cx, node, false);
            } else {
                cx.world.input.digits.set(Some((node, number, count)));
            }
        }
    }
    true
}
