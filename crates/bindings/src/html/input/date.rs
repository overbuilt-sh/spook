//! Keyboard, pointer and clipboard editing of the three parts of a date field.

use super::super::{assist, forms, pickers};
use super::{Key, Typed, changed, edit_event, editable_part};
use crate::dom::range;
use crate::webidl::Cx;
use spook_dom::NodeId;
use spook_dom::forms::date::{DateEdit, Part};

pub(super) fn current(cx: &Cx, node: NodeId) -> Option<DateEdit> {
    DateEdit::get(cx.world.document.borrow().element(node)?)
}

fn select(cx: &mut Cx, node: NodeId, mut date: DateEdit, part: Part) {
    range::select_control(cx, node);
    if date.part == part && date.digits == 0 {
        return;
    }
    date.part = part;
    date.digits = 0;
    if let Some(e) = cx.world.document.borrow_mut().element_mut(node) {
        **e.extra_mut().date.get_or_insert_default() = date;
    }
}

pub(super) fn enter(cx: &mut Cx, node: NodeId, backward: bool) -> bool {
    let Some(date) = current(cx, node) else { return false };
    select(cx, node, date, if backward { Part::Year } else { Part::Month });
    true
}

pub(super) fn finish_part(cx: &mut Cx, node: NodeId) {
    if let Some(date) = current(cx, node) {
        select(cx, node, date, date.part);
    }
}

pub(in crate::html) fn select_all(cx: &mut Cx, node: NodeId) -> bool {
    let Some(date) = current(cx, node) else { return false };
    select(cx, node, date, Part::All);
    true
}

pub(super) fn pick(cx: &mut Cx, node: NodeId, at: u32) -> bool {
    let Some(date) = current(cx, node) else { return false };
    select(cx, node, date, DateEdit::at(at));
    true
}

pub(super) fn selected(date: DateEdit) -> Option<String> {
    match date.part {
        Part::Month => date.month.map(|m| format!("{m:02}")),
        Part::Day => date.day.map(|d| format!("{d:02}")),
        Part::Year => date.year.map(|y| format!("{y:04}")),
        Part::All => Some(date.value()).filter(|s| !s.is_empty()),
    }
}

fn adjacent(part: Part, backward: bool) -> Option<Part> {
    match (part, backward) {
        (Part::Month, false) | (Part::Year, true) => Some(Part::Day),
        (Part::Day, false) => Some(Part::Year),
        (Part::Day, true) => Some(Part::Month),
        _ => None,
    }
}

/// None lets the usual Tab or Enter action run.
pub(super) fn key(cx: &mut Cx, node: NodeId, key: &Key) -> Option<bool> {
    let date = current(cx, node)?;
    if cx.world.document.borrow().is_disabled(node) || key.key == "Enter" {
        return None;
    }
    let modifiers = key.modifiers;
    if key.key == "ArrowDown" && modifiers.alt && !modifiers.control && !modifiers.meta {
        return Some(pickers::open(cx, node));
    }
    if modifiers.control || modifiers.meta || modifiers.alt {
        let all = !modifiers.alt && key.key.eq_ignore_ascii_case("a");
        if all {
            select(cx, node, date, Part::All);
        }
        return Some(all);
    }
    let backward = key.key == "ArrowLeft";
    match key.key.as_str() {
        "Tab" => {
            if cx.world.document.borrow().element(node)?.attr("readonly").is_some() {
                return None;
            }
            select(cx, node, date, adjacent(date.part, modifiers.shift)?);
        }
        "Home" => select(cx, node, date, Part::Month),
        "End" => select(cx, node, date, Part::Year),
        "ArrowLeft" | "ArrowRight" | "/" | "-" | "." => {
            let to = adjacent(date.part, backward).unwrap_or(if backward { Part::Month } else { Part::Year });
            select(cx, node, date, to);
        }
        "ArrowUp" | "ArrowDown" => {
            let mut next = date;
            if next.part == Part::All {
                next.part = Part::Month;
            }
            let (part, limit) = slot(&mut next);
            let n = part.unwrap_or(0);
            *part = Some(if key.key == "ArrowUp" {
                if n >= limit { 1 } else { n + 1 }
            } else if n <= 1 {
                limit
            } else {
                n - 1
            });
            next.digits = 0;
            apply(cx, node, date, next, "insertReplacementText", "");
        }
        "Backspace" => type_in(cx, node, date, Typed::Backward),
        "Delete" => type_in(cx, node, date, Typed::Forward),
        text if text.len() == 1 && text.as_bytes()[0].is_ascii_digit() => {
            type_in(cx, node, date, Typed::Text(text));
        }
        _ => return Some(false),
    }
    Some(true)
}

fn slot(date: &mut DateEdit) -> (&mut Option<u32>, u32) {
    match date.part {
        Part::Month | Part::All => (&mut date.month, 12),
        Part::Day => (&mut date.day, 31),
        Part::Year => (&mut date.year, 999_999),
    }
}

fn insert(mut date: DateEdit, text: &str) -> Option<DateEdit> {
    if let Some(full) = DateEdit::from_iso(text) {
        return Some(full);
    }
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if date.part == Part::All {
        date = DateEdit::default();
    }
    for digit in text.bytes() {
        // An explicit Tab or separator and an uninterrupted string of digits
        // should both advance exactly one part after a two-digit month or day.
        if date.digits == 2 && date.part != Part::Year {
            date.part = adjacent(date.part, false)?;
            date.digits = 0;
        }
        if date.digits == 6 {
            date.digits = 0;
        }
        let digits = date.digits;
        let (part, limit) = slot(&mut date);
        let prefix = if digits > 0 { part.unwrap_or(0) } else { 0 };
        let unit = u32::from(digit - b'0');
        let n = prefix * 10 + unit;
        *part = Some(if n <= limit { n } else { unit });
        date.digits = if n <= limit { digits + 1 } else { 1 };
    }
    Some(date)
}

pub(super) fn type_in(cx: &mut Cx, node: NodeId, date: DateEdit, typed: Typed) {
    let mut next = date;
    let (kind, data) = match typed {
        Typed::Text(text) | Typed::Pasted(text) | Typed::Dropped(text) => {
            let kind = match typed {
                Typed::Pasted(_) => "insertFromPaste",
                Typed::Dropped(_) => "insertFromDrop",
                _ => "insertText",
            };
            let Some(inserted) = insert(date, text.trim()) else { return };
            next = inserted;
            (kind, text)
        }
        Typed::Cut | Typed::Moved | Typed::Backward | Typed::Forward => {
            if date.part == Part::All {
                next = DateEdit::default();
            } else {
                *slot(&mut next).0 = None;
                next.digits = 0;
            }
            let kind = match typed {
                Typed::Cut => "deleteByCut",
                Typed::Moved => "deleteByDrag",
                Typed::Backward => "deleteContentBackward",
                _ => "deleteContentForward",
            };
            (kind, "")
        }
    };
    apply(cx, node, date, next, kind, data);
}

/// A whole-field write accepts the displayed format and the form value.
/// Unlike typing into a segment, it must not leave a partial date behind.
pub(in crate::html) fn replace(cx: &mut Cx, node: NodeId, text: &str) {
    let text = text.trim();
    let next = if text.is_empty() {
        DateEdit::default()
    } else {
        let Some(next) = DateEdit::from_iso(text).or_else(|| {
            let (month, rest) = text.split_once('/')?;
            let (day, year) = rest.split_once('/')?;
            DateEdit::from_iso(&format!("{year}-{month}-{day}"))
        }) else {
            return;
        };
        next
    };
    let value = next.value();
    let allowed = |cx: &Cx| {
        assist::writable_kind(cx, node) == Some("date")
            && cx.world.document.borrow().element(node).is_some_and(|e| forms::allowed_date(e, &value))
    };
    let Some(date) = current(cx, node) else { return };
    if !allowed(cx) || date.shown() == next.shown() {
        return;
    }
    if !assist::focus_for_write(cx, node, "date") {
        return;
    }
    let Some(focused) = current(cx, node) else { return };
    if focused.shown() != date.shown() || !allowed(cx) {
        return;
    }
    let kind = if text.is_empty() { "deleteContentBackward" } else { "insertReplacementText" };
    let revision = cx.world.input.focus_revision.get();
    apply_checked(cx, node, focused, next, (kind, text), |cx| {
        cx.world.input.focus_revision.get() == revision && allowed(cx)
    });
}

fn apply(cx: &mut Cx, node: NodeId, date: DateEdit, next: DateEdit, kind: &str, data: &str) {
    apply_checked(cx, node, date, next, (kind, data), |_| true);
}

fn apply_checked(
    cx: &mut Cx,
    node: NodeId,
    date: DateEdit,
    next: DateEdit,
    (kind, data): (&str, &str),
    allowed: impl Fn(&Cx) -> bool,
) {
    if next == date || editable_part(cx, node).is_none() {
        return;
    }
    let owner = cx.world.document.borrow().owner(node);
    let Ok(target) = cx.wrap(node) else { return };
    if !edit_event(cx, target, "beforeinput", kind, data)
        || !allowed(cx)
        || editable_part(cx, node).is_none()
        || current(cx, node) != Some(date)
        || cx.world.document.borrow().owner(node) != owner
        || kind == "deleteByCut" && range::field_selection(&cx.world, owner) != Some(node)
    {
        return;
    }
    {
        let mut document = cx.world.document.borrow_mut();
        let Some(element) = document.element_mut(node) else { return };
        let extra = element.extra_mut();
        extra.value = Some(next.value());
        extra.value_from_type = false;
        **extra.date.get_or_insert_default() = next;
        extra.user_edited = true;
    }
    changed(cx, node, target, kind, data);
}
