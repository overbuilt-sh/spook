//! Containment: <https://drafts.csswg.org/css-contain/>

use super::property::{Value, keyword, non_negative_length};
use super::{Display, Length};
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
    const STRICT: Self = Self { width: true, height: true, ..Self::CONTENT };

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
}

/// `content-visibility`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContentVisibility {
    #[default]
    Visible,
    /// Hidden while it is far away, which nothing is yet.
    Auto,
    Hidden,
}

impl ContentVisibility {
    pub(crate) fn containment(self) -> Containment {
        match self {
            Self::Visible => Containment::default(),
            Self::Auto => Containment::CONTENT,
            Self::Hidden => Containment::STRICT,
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

/// A size for a box whose content does not count, while it is contained:
/// <https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override>
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IntrinsicSize {
    /// The size in CSS pixels, when there is one.
    pub size: f32,
    /// Whether there is a size at all, `none` otherwise.
    pub present: bool,
    /// Whether the last remembered size comes before it.
    pub auto: bool,
}

impl IntrinsicSize {
    pub const NONE: Self = Self { size: 0.0, present: false, auto: false };

    /// The size in CSS pixels, if one is given.
    pub fn value(self) -> Option<f32> {
        self.present.then_some(self.size)
    }
}

/// `auto? [ none | <length [0,∞]> ]`
pub fn intrinsic_size(cursor: &mut Cursor) -> Option<Value> {
    let auto = keyword(cursor, &[("auto", ())]).is_some();
    if auto {
        cursor.skip_whitespace();
    }
    let none = keyword(cursor, &[("none", None::<Length>)]);
    let length = none.or_else(|| {
        non_negative_length(cursor).filter(|length| !matches!(length, Length::Percent(_))).map(Some)
    })?;
    Some(Value::ContainIntrinsic { length, auto })
}
