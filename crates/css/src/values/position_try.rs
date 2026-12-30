//! What else a box can try when it does not fit next to its anchor:
//! <https://drafts.csswg.org/css-anchor-position/#fallback>

use super::anchor::{PositionArea, area_text, dashed, identifier};
use super::property::{Longhand, Value, keyword};
use crate::syntax::Cursor;
use std::rc::Rc;

/// How to turn a style around. The first three follow the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tactic {
    Block,
    Inline,
    /// Along the line from where the text starts to where it ends.
    Start,
    X,
    Y,
}

const TACTICS: [(&str, Tactic); 5] = [
    ("flip-block", Tactic::Block),
    ("flip-inline", Tactic::Inline),
    ("flip-start", Tactic::Start),
    ("flip-x", Tactic::X),
    ("flip-y", Tactic::Y),
];

/// One entry of `position-try-fallbacks`.
#[derive(Clone, Debug, PartialEq)]
pub enum Try {
    /// The styles of a rule, if it names one, and how to turn them.
    Turned(Option<Rc<str>>, Vec<Tactic>),
    Area(PositionArea),
}

/// Which option comes first: the one with the most space, or `None` for the
/// order that they are written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MostSpace {
    Width,
    Height,
    Block,
    Inline,
}

const ORDERS: [(&str, Option<MostSpace>); 5] = [
    ("normal", None),
    ("most-width", Some(MostSpace::Width)),
    ("most-height", Some(MostSpace::Height)),
    ("most-block-size", Some(MostSpace::Block)),
    ("most-inline-size", Some(MostSpace::Inline)),
];

/// When a box does not show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hides {
    pub without_anchor: bool,
    pub with_anchor: bool,
    pub when_too_large: bool,
}

impl Default for Hides {
    fn default() -> Self {
        Self { with_anchor: true, ..Self::NEVER }
    }
}

impl Hides {
    const NEVER: Self = Self { without_anchor: false, with_anchor: false, when_too_large: false };

    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
        if keyword(cursor, &[("always", ())]).is_some() {
            return Some(Self::NEVER);
        }
        let mut hides = Self::NEVER;
        while let Some(part) = keyword(
            cursor,
            &[
                ("anchor-valid", 0),
                ("anchors-valid", 0),
                ("anchor-visible", 1),
                ("anchors-visible", 1),
                ("no-overflow", 2),
            ],
        ) {
            let part = match part {
                0 => &mut hides.without_anchor,
                1 => &mut hides.with_anchor,
                _ => &mut hides.when_too_large,
            };
            if std::mem::replace(part, true) {
                return None;
            }
            cursor.skip_whitespace();
        }
        (hides != Self::NEVER).then_some(hides)
    }

    pub fn text(self) -> String {
        let words = [
            (self.without_anchor, "anchor-valid"),
            (self.with_anchor, "anchor-visible"),
            (self.when_too_large, "no-overflow"),
        ];
        let words: Vec<&str> = words.iter().filter(|(is_set, _)| *is_set).map(|(_, word)| *word).collect();
        if words.is_empty() { "always".to_owned() } else { words.join(" ") }
    }
}

pub fn order(cursor: &mut Cursor) -> Option<Option<MostSpace>> {
    keyword(cursor, &ORDERS)
}

pub fn order_text(order: Option<MostSpace>) -> String {
    ORDERS.iter().find(|(_, own)| *own == order).map_or("normal", |(word, _)| word).to_owned()
}

impl Try {
    pub(crate) fn parse(mut entry: Cursor) -> Option<Self> {
        entry.trim();
        let mut area = entry;
        if let Some((area, _)) = PositionArea::parse(&mut area).filter(|_| area.is_empty()) {
            return Some(Self::Area(area));
        }
        let mut name = dashed(&mut entry);
        entry.skip_whitespace();
        let mut tactics = Vec::new();
        while let Some(tactic) = keyword(&mut entry, &TACTICS) {
            if tactics.contains(&tactic) {
                return None;
            }
            tactics.push(tactic);
            entry.skip_whitespace();
        }
        if name.is_none() {
            name = dashed(&mut entry);
        }
        entry.skip_whitespace();
        (entry.is_empty() && (name.is_some() || !tactics.is_empty())).then_some(Self::Turned(name, tactics))
    }

    pub fn text(&self) -> String {
        match self {
            Self::Area(area) => area.text(),
            Self::Turned(name, tactics) => {
                let word =
                    |tactic: &Tactic| TACTICS.iter().find(|(_, own)| own == tactic).map(|(word, _)| *word);
                let name = name.iter().map(|name| identifier(name));
                let tactics = tactics.iter().filter_map(word).map(str::to_owned);
                name.chain(tactics).collect::<Vec<_>>().join(" ")
            }
        }
    }
}

pub type Tries = Option<Rc<[Try]>>;

pub fn tries(cursor: &mut Cursor) -> Option<Tries> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(None);
    }
    let entries: Option<Vec<Try>> = cursor.split_commas().into_iter().map(Try::parse).collect();
    while cursor.next().is_some() {}
    Some(Some(entries?.into()))
}

pub fn tries_text(tries: &Tries) -> String {
    let Some(tries) = tries else { return "none".to_owned() };
    tries.iter().map(Try::text).collect::<Vec<_>>().join(", ")
}

/// `position-try`
pub fn shorthand(mut cursor: Cursor, targets: &[Longhand]) -> Option<Vec<(Longhand, Value)>> {
    use super::anchor::AnchorValue;
    cursor.trim();
    let order = order(&mut cursor).unwrap_or_default();
    cursor.skip_whitespace();
    let tries = tries(&mut cursor)?;
    let values = [AnchorValue::Order(order), AnchorValue::Tries(tries)];
    let values = values.into_iter().map(|value| Value::Anchor(value.into()));
    cursor.is_empty().then(|| targets.iter().copied().zip(values).collect())
}

/// The value of one of these properties as somebody wrote it, in its usual form.
pub fn specified(name: &str, text: &str) -> Option<String> {
    let tokens = crate::syntax::tokenize(text);
    let mut cursor = Cursor::new(&tokens);
    match name {
        "position-visibility" => return Some(Hides::parse(&mut cursor)?.text()),
        "position-try-order" => return Some(order_text(order(&mut cursor)?)),
        _ => {}
    }
    let first = if name == "position-try" { order(&mut cursor).flatten() } else { None };
    cursor.skip_whitespace();
    let mut parts = Vec::new();
    for mut entry in cursor.split_commas() {
        entry.trim();
        let own = crate::cssom::write_tokens(entry.tokens());
        parts.push(area_text(&own).or_else(|| Some(Try::parse(entry)?.text())).unwrap_or(own));
    }
    let first = first.map(|order| order_text(Some(order)) + " ").unwrap_or_default();
    Some(first + &parts.join(", "))
}

/// What `position-try` says about the order, or about what to try.
pub fn part(value: &str, at: usize) -> &str {
    let (first, rest) = value.split_once(' ').unwrap_or((value, ""));
    let has_order = ORDERS.iter().any(|(word, _)| *word == first);
    match (has_order, at) {
        (true, 0) => first,
        (true, _) => rest,
        (false, 0) => "normal",
        (false, _) => value,
    }
}

/// The name in front of the block of `@position-try`.
pub fn rule_name(mut prelude: Cursor) -> Option<Rc<str>> {
    prelude.trim();
    dashed(&mut prelude).filter(|_| prelude.is_empty())
}

/// Whether a property can be in `@position-try`.
pub fn is_allowed(property: Longhand) -> bool {
    use super::anchor::AnchorPart;
    matches!(
        property,
        Longhand::Inset(_)
            | Longhand::Margin(_)
            | Longhand::Width
            | Longhand::Height
            | Longhand::MinWidth
            | Longhand::MinHeight
            | Longhand::MaxWidth
            | Longhand::MaxHeight
            | Longhand::AlignSelf
            | Longhand::JustifySelf
            | Longhand::Anchor(AnchorPart::Default | AnchorPart::Area)
    )
}

/// The same for the name of a property.
pub fn is_allowed_name(name: &str) -> bool {
    super::property::longhands(&super::property::physical(name))
        .is_some_and(|all| all.into_iter().all(is_allowed))
}

#[cfg(test)]
mod tests {

    #[test]
    fn entries_have_a_usual_form() {
        for (css, written) in [
            ("flip-x --a", "--a flip-x"),
            ("flip-start flip-inline,--b", "flip-start flip-inline, --b"),
            ("top left, --a", "left top, --a"),
            ("none", "none"),
        ] {
            assert_eq!(crate::cssom::value_text("position-try-fallbacks", css).as_deref(), Some(written));
        }
        for css in ["flip-x flip-x", "--a --b", "flip-x top", "--a,", "none, --a", "a"] {
            assert_eq!(crate::cssom::value_text("position-try-fallbacks", css), None, "{css}");
        }
        for (css, written) in [
            ("normal flip-x", "flip-x"),
            ("most-width --a, flip-y", "most-width --a, flip-y"),
            ("most-width none", "most-width none"),
        ] {
            assert_eq!(crate::cssom::value_text("position-try", css).as_deref(), Some(written));
        }
        assert_eq!(
            crate::cssom::value_text("position-visibility", "no-overflow anchors-valid").as_deref(),
            Some("anchor-valid no-overflow")
        );
    }
}
