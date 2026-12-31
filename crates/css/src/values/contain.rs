//! Containment: <https://drafts.csswg.org/css-contain/>

use super::Display;
use super::property::{Value, keyword, non_negative_length};
use super::scroll::has_percentage;
use crate::syntax::Cursor;

/// What a box keeps to itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Containment {
    /// Whether it is sized as if it were empty.
    pub width: bool,
    pub height: bool,
    pub layout: bool,
    pub paint: bool,
    /// Whether counters and quotes inside do not count outside.
    pub style: bool,
}

impl Containment {
    const CONTENT: Self = Self { width: false, height: false, layout: true, paint: true, style: true };
    pub(crate) const STRICT: Self = Self { width: true, height: true, ..Self::CONTENT };

    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            width: self.width || other.width,
            height: self.height || other.height,
            layout: self.layout || other.layout,
            paint: self.paint || other.paint,
            style: self.style || other.style,
        }
    }

    /// What is left of this on a box that may not support all of it.
    pub(crate) fn on(self, display: Display, replaced: bool) -> Self {
        let style = Self { style: self.style, ..Self::default() };
        match display {
            _ if replaced => self,
            Display::None | Display::Contents => Self::default(),
            Display::Inline => style,
            Display::Caption => self,
            Display::Table | Display::InlineTable | Display::Cell => {
                Self { width: false, height: false, ..self }
            }
            part if part.is_table_part() => style,
            _ => self,
        }
    }

    /// The words for all of this, in the usual order.
    pub(crate) fn words(self) -> String {
        let size = if self.height { "size" } else { "inline-size" };
        let words =
            [(self.width, size), (self.layout, "layout"), (self.style, "style"), (self.paint, "paint")];
        let words: Vec<&str> =
            words.iter().filter(|(is_there, _)| *is_there).map(|(_, word)| *word).collect();
        if words.is_empty() { "none".to_owned() } else { words.join(" ") }
    }

    /// The shortest way to write this.
    pub(crate) fn text(self) -> String {
        match self {
            Self::STRICT => "strict".to_owned(),
            Self::CONTENT => "content".to_owned(),
            _ => self.words(),
        }
    }
}

/// `content-visibility`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContentVisibility {
    #[default]
    Visible,
    /// Sized as if it were empty while it is far away.
    Auto,
    Hidden,
}

impl ContentVisibility {
    pub(crate) fn containment(self, is_far: bool) -> Containment {
        match self {
            Self::Visible => Containment::default(),
            Self::Auto if !is_far => Containment::CONTENT,
            Self::Auto | Self::Hidden => Containment::STRICT,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Auto => "auto",
            Self::Hidden => "hidden",
        }
    }
}

pub fn contain(mut cursor: Cursor) -> Option<Value> {
    let none = Containment::default();
    let whole = [("none", none), ("strict", Containment::STRICT), ("content", Containment::CONTENT)];
    if let Some(value) = keyword(&mut cursor, &whole) {
        return cursor.is_empty().then_some(Value::Contain(value));
    }
    let parts = [
        ("size", Containment { width: true, height: true, ..none }),
        ("inline-size", Containment { width: true, ..none }),
        ("layout", Containment { layout: true, ..none }),
        ("paint", Containment { paint: true, ..none }),
        ("style", Containment { style: true, ..none }),
    ];
    let mut value = none;
    while !cursor.is_empty() {
        let part = keyword(&mut cursor, &parts)?;
        // Nothing comes twice, nor both of the sizes.
        if value.and(part) == value || (part.width && value.width) {
            return None;
        }
        value = value.and(part);
        cursor.skip_whitespace();
    }
    (value != none).then_some(Value::Contain(value))
}

pub fn content_visibility(cursor: &mut Cursor) -> Option<Value> {
    use ContentVisibility::{Auto, Hidden, Visible};
    keyword(cursor, &[("visible", Visible), ("auto", Auto), ("hidden", Hidden)]).map(Value::ContentVisibility)
}

/// A size for an empty box, or `None`. The `auto` before it remembers an
/// earlier size.
pub fn intrinsic_size(cursor: &mut Cursor) -> Option<Value> {
    let remembers = keyword(cursor, &[("auto", ())]).is_some();
    if remembers {
        cursor.skip_whitespace();
    }
    let size = match keyword(cursor, &[("none", ())]) {
        Some(()) => None,
        None => Some(non_negative_length(cursor).filter(|length| !has_percentage(length))?),
    };
    Some(Value::ContainIntrinsic(remembers, size))
}

/// Both sizes of `contain-intrinsic-size` as text, or one if they are the same.
pub(crate) fn join_sizes(first: &str, second: &str) -> String {
    if first == second { first.to_owned() } else { format!("{first} {second}") }
}
