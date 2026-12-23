//! Specified values and the properties they belong to.

mod color;
mod property;

pub use color::Color;
pub use property::{Declaration, Longhand, Value, parse_property};

/// A length as written, before it is resolved against an element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Px(f32),
    Em(f32),
    Rem(f32),
    /// Half an em until real glyph metrics are available to the cascade.
    Ex(f32),
    Vw(f32),
    Vh(f32),
    Vmin(f32),
    Vmax(f32),
    Percent(f32),
}

/// A computed length, or a percentage of something only layout knows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LengthPercentage {
    Px(f32),
    Percent(f32),
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    pub fn resolve(self, basis: f32) -> f32 {
        match self {
            Self::Px(px) => px,
            Self::Percent(percent) => basis * percent / 100.0,
        }
    }
}

/// A computed size. `Auto` also stands for `none` in `max-*` properties.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Auto,
    Fixed(LengthPercentage),
}

impl Size {
    pub fn resolve(self, basis: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Fixed(length) => Some(length.resolve(basis)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    ListItem,
    Flex,
    InlineFlex,
    /// No box of its own; children take its place.
    Contents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontStyle {
    Normal,
    Italic,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Named(String),
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    SystemUi,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    /// A multiple of the element's own font size.
    Number(f32),
    Px(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    Center,
    End,
}

/// Only applied to inline-blocks and images for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalAlign {
    Baseline,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

impl WhiteSpace {
    pub fn collapses_spaces(self) -> bool {
        matches!(self, Self::Normal | Self::NoWrap | Self::PreLine)
    }

    pub fn preserves_newlines(self) -> bool {
        matches!(self, Self::Pre | Self::PreWrap | Self::PreLine)
    }

    pub fn wraps(self) -> bool {
        !matches!(self, Self::NoWrap | Self::Pre)
    }
}

/// Properties of flex containers and their items.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexStyle {
    pub column: bool,
    pub reverse: bool,
    pub wrap: FlexWrap,
    pub justify_content: Distribute,
    pub align_content: Distribute,
    pub align_items: Align,
    pub row_gap: LengthPercentage,
    pub column_gap: LengthPercentage,
    /// `None` is `auto`: the container decides.
    pub align_self: Option<Align>,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Size,
    pub order: i32,
}

impl Default for FlexStyle {
    fn default() -> Self {
        Self {
            column: false,
            reverse: false,
            wrap: FlexWrap::NoWrap,
            justify_content: Distribute::Start,
            align_content: Distribute::Stretch,
            align_items: Align::Stretch,
            row_gap: LengthPercentage::ZERO,
            column_gap: LengthPercentage::ZERO,
            align_self: None,
            grow: 0.0,
            shrink: 1.0,
            basis: Size::Auto,
            order: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

/// How one item sits in the space it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Stretch,
    Start,
    Center,
    End,
    Baseline,
}

/// How several items share the space left over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distribute {
    Stretch,
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
}
