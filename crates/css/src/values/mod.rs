//! Specified values and the properties they belong to.

pub mod align;
pub mod anchor;
pub mod background;
pub mod border_image;
pub(crate) mod calc;
pub mod clamp;
pub(crate) mod color;
pub mod color_space;
pub mod columns;
pub mod contain;
pub mod container;
pub mod content;
pub mod counter_style;
pub mod decoration;
pub mod easing;
pub mod emphasis;
pub mod filter;
pub mod font;
pub mod grid;
pub mod image;
pub mod inline;
mod language;
pub mod link;
pub mod math;
pub mod mix;
pub mod motion;
pub mod names;
mod old_gradient;
pub mod page;
pub mod path;
pub mod position_try;
pub(crate) mod property;
pub mod registered;
pub mod route;
pub mod ruby;
pub mod scheme;
pub mod scroll;
pub mod shape;
pub mod svg;
pub mod text;
pub mod timeline;
pub mod transform;
pub mod typed;
pub mod writing;

pub use color::{Color, is_system_color};
pub use inline::VerticalAlign;
pub use language::Language;
pub use property::{
    Declaration, Longhand, Unparsed, Value, WIDE_KEYWORDS, longhands, parse_property, placed, placed_name,
    wide_keyword,
};
pub(crate) use property::{non_negative_number, number, without_prefix};
pub use text::{TextStyle, WhiteSpace, WhiteSpaceTrim};
pub use writing::WritingMode;

use crate::syntax::Cursor;
use align::Alignment;
use background::BoxArea;
use calc::Calc;
use std::rc::Rc;

/// A length as written, before it is resolved against an element.
#[derive(Clone, Debug, PartialEq)]
pub enum Length {
    Px(f32),
    Em(f32),
    Rem(f32),
    /// A size that depends on the font of the element.
    Font(f32, FontUnit),
    /// The same for the root element.
    RootFont(f32, FontUnit),
    Vw(f32),
    Vh(f32),
    Vmin(f32),
    Vmax(f32),
    /// Along the lines of the element.
    Vi(f32),
    /// Across them.
    Vb(f32),
    /// A part of the size of the closest container that has one.
    Container(f32, ContainerUnit),
    Percent(f32),
    /// Something that depends on where another box is.
    Anchor(Rc<anchor::AnchorFunction>),
    Calc(Rc<Calc>),
}

/// Which size of a container a unit is a hundredth of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerUnit {
    Width,
    Height,
    /// Along the lines of the element.
    Inline,
    /// Across them.
    Block,
    Least,
    Most,
}

impl ContainerUnit {
    /// Reads the name of a unit such as `cqw`.
    fn named(unit: &str) -> Option<Self> {
        Some(match unit {
            "cqw" => Self::Width,
            "cqh" => Self::Height,
            "cqi" => Self::Inline,
            "cqb" => Self::Block,
            "cqmin" => Self::Least,
            "cqmax" => Self::Most,
            _ => return None,
        })
    }

    /// Picks what this is about from a width and a height.
    pub fn of(self, [width, height]: [f32; 2], is_vertical: bool) -> f32 {
        match self {
            Self::Width => width,
            Self::Height => height,
            Self::Inline => {
                if is_vertical {
                    height
                } else {
                    width
                }
            }
            Self::Block => {
                if is_vertical {
                    width
                } else {
                    height
                }
            }
            Self::Least => width.min(height),
            Self::Most => width.max(height),
        }
    }
}

impl Length {
    /// Whether this is about an anchor.
    pub(crate) fn has_anchor(&self) -> bool {
        match self {
            Self::Anchor(_) => true,
            Self::Calc(calc) => calc.has_anchor(),
            _ => false,
        }
    }

    /// Reads a length that is no part of something else.
    pub(crate) fn without_percentages(cursor: &mut Cursor) -> Option<Self> {
        let mut ahead = *cursor;
        let length = property::length(&mut ahead)?;
        let has_percentage = match &length {
            Self::Percent(_) => true,
            Self::Calc(calc) => calc.has_percentage(),
            _ => false,
        };
        if has_percentage {
            return None;
        }
        *cursor = ahead;
        Some(length)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontUnit {
    /// `ex`, the height of an `x`.
    X,
    /// `ch`, the width of a `0`.
    Zero,
    /// `cap`, the height of a capital letter.
    Capital,
    /// `ic`, the width of an ideograph.
    Ideograph,
    /// `lh`, the height of a line.
    Line,
    /// How large letters are in scripts of formulas, as a part of the size of
    /// those around.
    Script,
    /// The same for scripts in scripts.
    InnerScript,
}

/// Reads a length in a media query, where only the initial font size and no
/// element is known.
pub(crate) fn media_length(cursor: &mut Cursor) -> Option<Length> {
    if let Some(length) = Length::without_percentages(cursor) {
        return (!length.has_anchor()).then_some(length);
    }
    calc::parse_number(cursor).filter(|number| *number == 0.0).map(Length::Px)
}

/// Query lists survive resizes, so resolve viewport units only when matching.
pub(crate) fn media_pixels(length: &Length, viewport: [f32; 2]) -> f32 {
    calc::finite(length_in(length, viewport))
}

/// Source sizes discard non-finite results instead of clamping them.
pub(crate) fn length_in(length: &Length, [width, height]: [f32; 2]) -> f32 {
    let absolute = |length: &Length| match *length {
        Length::Px(n) => n,
        Length::Em(n) | Length::Rem(n) => n * 16.0,
        Length::Font(n, unit) | Length::RootFont(n, unit) => {
            n * match unit {
                FontUnit::X | FontUnit::Zero => 8.0,
                FontUnit::Capital | FontUnit::Ideograph => 16.0,
                FontUnit::Line => 19.2,
                FontUnit::Script | FontUnit::InnerScript => 1.0,
            }
        }
        Length::Vw(n) | Length::Vi(n) => n / 100.0 * width,
        Length::Vh(n) | Length::Vb(n) => n / 100.0 * height,
        Length::Vmin(n) => n / 100.0 * width.min(height),
        Length::Vmax(n) => n / 100.0 * width.max(height),
        Length::Container(n, unit) => n / 100.0 * unit.of([width, height], false),
        Length::Percent(_) | Length::Anchor(_) | Length::Calc(_) => 0.0,
    };
    match length {
        Length::Calc(calc) => calc.compute(&absolute),
        length => absolute(length),
    }
}

/// A length that says nothing about an element, in a window of this size. Units
/// of anything else come to nothing.
pub(crate) fn viewport_length(length: &Length, [width, height]: [f32; 2]) -> LengthPercentage {
    LengthPercentage::Px(match length {
        Length::Px(n) => *n,
        Length::Vw(n) | Length::Vi(n) => n / 100.0 * width,
        Length::Vh(n) | Length::Vb(n) => n / 100.0 * height,
        Length::Vmin(n) => n / 100.0 * width.min(height),
        Length::Vmax(n) => n / 100.0 * width.max(height),
        Length::Percent(n) => return LengthPercentage::Percent(*n),
        Length::Calc(calc) => {
            let calc = calc.map(&|leaf| match viewport_length(leaf, [width, height]) {
                LengthPercentage::Px(n) => Length::Px(n),
                LengthPercentage::Percent(n) => Length::Percent(n),
                LengthPercentage::Calc(calc) => Length::Calc(calc),
            });
            if calc.is_nan() {
                return LengthPercentage::ZERO;
            }
            let calc = LengthPercentage::Calc(calc.into());
            return if calc.has_percentage() { calc } else { LengthPercentage::Px(calc.resolve(0.0)) };
        }
        _ => 0.0,
    })
}

/// A computed length, or a percentage of something only layout knows.
#[derive(Clone, Debug, PartialEq)]
pub enum LengthPercentage {
    Px(f32),
    Percent(f32),
    /// A math function that involves percentages. Other units are gone.
    Calc(Rc<Calc>),
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            Self::Px(px) => *px,
            Self::Percent(percent) => basis * percent / 100.0,
            Self::Calc(calc) => calc.evaluate(&|leaf| match leaf {
                Length::Px(px) => *px,
                Length::Percent(percent) => basis * percent / 100.0,
                _ => 0.0,
            }),
        }
    }

    /// The same for what cannot be negative, like padding. Only literal values
    /// that are negative are not valid, and math ends at zero.
    pub fn resolve_size(&self, basis: f32) -> f32 {
        self.resolve(basis).max(0.0)
    }

    /// What is computed for something that cannot be negative. With percentages
    /// only layout can tell.
    pub(crate) fn into_size(self) -> Self {
        match self {
            Self::Px(px) => Self::Px(px.max(0.0)),
            Self::Percent(percent) => Self::Percent(percent.max(0.0)),
            calc => calc,
        }
    }

    /// Whether layout has to resolve this.
    pub fn has_percentage(&self) -> bool {
        match self {
            Self::Px(_) => false,
            Self::Percent(_) => true,
            Self::Calc(calc) => calc.has_percentage(),
        }
    }
}

/// A computed size. `Auto` also stands for `none` in `max-*` properties.
#[derive(Clone, Debug, PartialEq)]
pub enum Size {
    Auto,
    MinContent,
    MaxContent,
    /// As wide as the content, up to the space there is.
    FitContent,
    /// Only for `flex-basis`: what the content asks for, whatever the size is.
    Content,
    /// Fit the margin box to the argument instead of the available space.
    FitContentLimit(LengthPercentage),
    /// Only for the least size: automatic, but no less than so many pixels.
    AutoAtLeast(f32),
    /// All the space there is, margins included.
    Stretch,
    Fixed(LengthPercentage),
    /// The keyword, the length, and the share of the length. Only layout knows
    /// what the keyword is worth, and that can change while animating.
    Interpolated(std::rc::Rc<(Size, Size, f32)>),
}

/// <https://drafts.csswg.org/css-sizing-4/#aspect-ratio>
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AspectRatio {
    /// Whether the ratio of a picture goes before `ratio`.
    pub auto: bool,
    /// Width over height.
    pub ratio: Option<f32>,
    /// The two numbers that say so, which may make no ratio.
    pub written: Option<[f32; 2]>,
}

impl AspectRatio {
    pub const AUTO: Self = Self { auto: true, ratio: None, written: None };
}

impl Size {
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        match self {
            Self::Fixed(length) => Some(length.resolve(basis)),
            _ => None,
        }
    }

    /// Whether it follows the content where least sizes do so by themselves.
    pub fn is_automatic(&self) -> bool {
        matches!(self, Self::Auto | Self::AutoAtLeast(_))
    }

    pub fn has_percentage(&self) -> bool {
        matches!(self, Self::Fixed(length) | Self::FitContentLimit(length) if length.has_percentage())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    /// A block that keeps floats and margins inside it.
    FlowRoot,
    ListItem,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    GridLanes,
    InlineGridLanes,
    InlineGridLanesPair,
    Table,
    InlineTable,
    RowGroup,
    HeaderGroup,
    FooterGroup,
    Row,
    Cell,
    ColumnGroup,
    Column,
    Caption,
    /// No box of its own; children take its place.
    Contents,
    /// A formula or a part of one, which its name says how to lay out.
    Math,
    InlineMath,
}

impl Display {
    /// What an element becomes where only blocks can be:
    /// <https://drafts.csswg.org/css-display/#blockify>
    pub fn blockify(self) -> Self {
        match self {
            Self::Inline | Self::InlineBlock => Self::Block,
            Self::InlineFlex => Self::Flex,
            Self::InlineGrid => Self::Grid,
            Self::InlineGridLanes | Self::InlineGridLanesPair => Self::GridLanes,
            Self::InlineTable => Self::Table,
            Self::InlineMath => Self::Math,
            other if other.is_table_part() => Self::Block,
            other => other,
        }
    }

    /// What an element becomes where only parts of lines can be:
    /// <https://drafts.csswg.org/css-display/#inlinify>
    pub fn inlinify(self) -> Self {
        match self {
            Self::Block | Self::FlowRoot | Self::ListItem => Self::InlineBlock,
            Self::Flex => Self::InlineFlex,
            Self::Grid => Self::InlineGrid,
            Self::GridLanes => Self::InlineGridLanes,
            Self::Table => Self::InlineTable,
            Self::Math => Self::InlineMath,
            other => other,
        }
    }

    pub fn is_grid_lanes(self) -> bool {
        matches!(self, Self::GridLanes | Self::InlineGridLanes | Self::InlineGridLanesPair)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Self::Grid | Self::InlineGrid) || self.is_grid_lanes()
    }

    /// Whether this only makes sense inside of a table.
    pub fn is_table_part(self) -> bool {
        self.is_row_group()
            || matches!(self, Self::Row | Self::Cell | Self::ColumnGroup | Self::Column | Self::Caption)
    }

    pub fn is_row_group(self) -> bool {
        matches!(self, Self::RowGroup | Self::HeaderGroup | Self::FooterGroup)
    }

    pub fn is_math(self) -> bool {
        matches!(self, Self::Math | Self::InlineMath)
    }

    pub fn is_table(self) -> bool {
        matches!(self, Self::Table | Self::InlineTable)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    /// Like `none`, but wins over other borders of a table cell.
    Hidden,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// <https://drafts.csswg.org/css-position/#position-property>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    /// Whether the boxes around this one are laid out as if it did not exist.
    pub fn leaves_flow(self) -> bool {
        matches!(self, Self::Absolute | Self::Fixed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

/// Which floats a box stays below.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clear {
    pub left: bool,
    pub right: bool,
}

/// Where `overflow: clip` cuts content off, from an edge of the box:
/// <https://drafts.csswg.org/css-overflow/#overflow-clip-margin>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipMargin<L = f32> {
    pub area: BoxArea,
    /// Further out.
    pub by: L,
}

impl Default for ClipMargin {
    fn default() -> Self {
        Self { area: BoxArea::Padding, by: 0.0 }
    }
}

/// What happens to content that sticks out of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Clip,
    Hidden,
    Auto,
    Scroll,
}

impl Overflow {
    /// Whether scripts or the user could scroll the box.
    pub fn scrolls(self) -> bool {
        !matches!(self, Self::Visible | Self::Clip)
    }

    pub fn is_user_scrollable(self) -> bool {
        matches!(self, Self::Auto | Self::Scroll)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontStyle {
    Normal,
    Italic,
    /// This many thousandths of a degree to the right, or as many as is usual.
    /// Zero is the same as `normal`.
    Oblique(Option<i32>),
}

impl FontStyle {
    /// How far letters lean if nothing says by how much, in degrees.
    pub const USUAL_ANGLE: f32 = 14.0;

    pub fn leaning(degrees: f32) -> Self {
        match (degrees.clamp(-90.0, 90.0) * 1000.0).round() as i32 {
            0 => Self::Normal,
            angle => Self::Oblique(Some(angle)),
        }
    }

    /// How far letters lean to the right, in degrees.
    pub fn angle(self) -> f32 {
        match self {
            Self::Normal => 0.0,
            Self::Italic | Self::Oblique(None) => Self::USUAL_ANGLE,
            Self::Oblique(Some(angle)) => angle as f32 / 1000.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Named(String),
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    Math,
    SystemUi,
    UiSerif,
    UiSansSerif,
    UiMonospace,
    UiRounded,
}

/// Which parts of an element the mouse can hit:
/// <https://svgwg.org/svg2-draft/interact.html#PointerEventsProp>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerEvents {
    #[default]
    Auto,
    None,
    BoundingBox,
    VisiblePainted,
    VisibleFill,
    VisibleStroke,
    Visible,
    Painted,
    Fill,
    Stroke,
    All,
}

impl PointerEvents {
    pub(crate) const NAMES: [(&str, Self); 11] = [
        ("auto", Self::Auto),
        ("none", Self::None),
        ("bounding-box", Self::BoundingBox),
        ("visiblepainted", Self::VisiblePainted),
        ("visiblefill", Self::VisibleFill),
        ("visiblestroke", Self::VisibleStroke),
        ("visible", Self::Visible),
        ("painted", Self::Painted),
        ("fill", Self::Fill),
        ("stroke", Self::Stroke),
        ("all", Self::All),
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, value)| *value == self).map_or("auto", |(name, _)| name)
    }
}

/// Whether the user can select text:
/// <https://drafts.csswg.org/css-ui/#content-selection>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UserSelect {
    #[default]
    Auto,
    Text,
    None,
    All,
    Contain,
}

impl UserSelect {
    pub(crate) const NAMES: [(&str, Self); 5] = [
        ("auto", Self::Auto),
        ("text", Self::Text),
        ("none", Self::None),
        ("all", Self::All),
        ("contain", Self::Contain),
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, value)| *value == self).map_or("auto", |(name, _)| name)
    }
}

/// How a `<progress>` or `<meter>` looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gauge {
    /// For everything else.
    #[default]
    None,
    /// Like the system's.
    Native,
    /// A flat bar that goes with the background and border of a page.
    Plain,
}

/// What the mouse pointer looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MouseCursor {
    #[default]
    Auto,
    Default,
    None,
    ContextMenu,
    Help,
    Pointer,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    ColumnResize,
    RowResize,
    EastWestResize,
    NorthSouthResize,
    NorthEastSouthWestResize,
    NorthWestSouthEastResize,
    EastResize,
    NorthResize,
    NorthEastResize,
    NorthWestResize,
    SouthResize,
    SouthEastResize,
    SouthWestResize,
    WestResize,
    AllScroll,
    ZoomIn,
    ZoomOut,
}

impl MouseCursor {
    pub(crate) const NAMES: [(&str, Self); 40] = [
        ("auto", Self::Auto),
        ("default", Self::Default),
        ("none", Self::None),
        ("context-menu", Self::ContextMenu),
        ("help", Self::Help),
        ("pointer", Self::Pointer),
        ("progress", Self::Progress),
        ("wait", Self::Wait),
        ("cell", Self::Cell),
        ("crosshair", Self::Crosshair),
        ("text", Self::Text),
        ("vertical-text", Self::VerticalText),
        ("alias", Self::Alias),
        ("copy", Self::Copy),
        ("move", Self::Move),
        ("no-drop", Self::NoDrop),
        ("not-allowed", Self::NotAllowed),
        ("grab", Self::Grab),
        ("grabbing", Self::Grabbing),
        ("col-resize", Self::ColumnResize),
        ("row-resize", Self::RowResize),
        ("ew-resize", Self::EastWestResize),
        ("ns-resize", Self::NorthSouthResize),
        ("nesw-resize", Self::NorthEastSouthWestResize),
        ("nwse-resize", Self::NorthWestSouthEastResize),
        ("e-resize", Self::EastResize),
        ("n-resize", Self::NorthResize),
        ("ne-resize", Self::NorthEastResize),
        ("nw-resize", Self::NorthWestResize),
        ("s-resize", Self::SouthResize),
        ("se-resize", Self::SouthEastResize),
        ("sw-resize", Self::SouthWestResize),
        ("w-resize", Self::WestResize),
        ("all-scroll", Self::AllScroll),
        ("zoom-in", Self::ZoomIn),
        ("zoom-out", Self::ZoomOut),
        // The names from before, which are not what they are called.
        ("-webkit-grab", Self::Grab),
        ("-webkit-grabbing", Self::Grabbing),
        ("-webkit-zoom-in", Self::ZoomIn),
        ("-webkit-zoom-out", Self::ZoomOut),
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, cursor)| *cursor == self).map_or("auto", |(name, _)| name)
    }
}

/// Pictures for the pointer, each with the point in it that counts.
/// Known gap: they are only kept for scripts, and the keyword after them shows.
pub type CursorPictures = Rc<[(image::Image<LengthPercentage>, Option<[f32; 2]>)]>;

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
    Left,
    Right,
    Justify,
    /// The last line as well.
    JustifyAll,
    /// What `<center>` and `align` do, which moves blocks as well:
    /// <https://html.spec.whatwg.org/multipage/rendering.html#align-descendants>
    BlocksLeft,
    BlocksCenter,
    BlocksRight,
}

impl TextAlign {
    /// What this does to lines.
    pub fn of_lines(self) -> Self {
        match self {
            Self::BlocksLeft => Self::Left,
            Self::BlocksCenter => Self::Center,
            Self::BlocksRight => Self::Right,
            other => other,
        }
    }

    /// How much of the free space goes to the left of blocks, if this moves them.
    pub fn of_blocks(self) -> Option<f32> {
        match self {
            Self::BlocksLeft => Some(0.0),
            Self::BlocksCenter => Some(0.5),
            Self::BlocksRight => Some(1.0),
            _ => None,
        }
    }
}

/// How a box takes part in ordering text that runs in both directions:
/// <https://drafts.csswg.org/css-writing-modes/#unicode-bidi>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnicodeBidi {
    #[default]
    Normal,
    Embed,
    Isolate,
    Override,
    IsolateOverride,
    Plaintext,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkerMode {
    #[default]
    Auto,
    Links,
    Tabs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollMarkerGroup {
    /// None when only a mode was specified or the group is disabled.
    pub after: Option<bool>,
    pub mode: MarkerMode,
}

impl ScrollMarkerGroup {
    pub fn enabled(self) -> bool {
        self != Self::default()
    }

    pub(crate) fn text(self) -> String {
        let position = self.after.map(|after| if after { "after" } else { "before" });
        let mode = match self.mode {
            MarkerMode::Auto => None,
            MarkerMode::Links => Some("links"),
            MarkerMode::Tabs => Some("tabs"),
        };
        match (position, mode) {
            (Some(p), Some(m)) => format!("{p} {m}"),
            (Some(word), None) | (None, Some(word)) => word.into(),
            _ => "none".into(),
        }
    }
}

/// Sequential navigation order, independent of painting order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadingFlow {
    #[default]
    Normal,
    SourceOrder,
    FlexVisual,
    FlexFlow,
    GridRows,
    GridColumns,
    GridOrder,
    GridLanesFlow,
    GridLanesTrack,
    GridLanesOrder,
}

impl ReadingFlow {
    pub(crate) const NAMES: &[(&str, Self)] = &[
        ("normal", Self::Normal),
        ("source-order", Self::SourceOrder),
        ("flex-visual", Self::FlexVisual),
        ("flex-flow", Self::FlexFlow),
        ("grid-rows", Self::GridRows),
        ("grid-columns", Self::GridColumns),
        ("grid-order", Self::GridOrder),
        ("grid-lanes-flow", Self::GridLanesFlow),
        ("grid-lanes-track", Self::GridLanesTrack),
        ("grid-lanes-order", Self::GridLanesOrder),
    ];
}

/// Properties of flex containers and their items. Grids share most of them.
#[derive(Clone, Debug, PartialEq)]
pub struct FlexStyle {
    pub column: bool,
    pub reverse: bool,
    pub wrap: FlexWrap,
    /// Whether lines are about equally long, instead of as full as possible.
    pub balance: bool,
    /// How many lines share the room across them, and the least when balancing.
    pub line_count: u32,
    pub justify_content: Alignment,
    pub align_content: Alignment,
    pub align_items: Alignment,
    pub justify_items: Alignment,
    pub row_gap: LengthPercentage,
    /// Whether each gap is `normal`, for rows and for columns.
    pub normal_gap: [bool; 2],
    pub column_gap: LengthPercentage,
    /// `auto` lets the container decide.
    pub align_self: Alignment,
    pub justify_self: Alignment,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Size,
    pub order: i32,
    pub reading_order: i32,
    pub reading_flow: ReadingFlow,
}

impl Default for FlexStyle {
    fn default() -> Self {
        Self {
            column: false,
            reverse: false,
            wrap: FlexWrap::NoWrap,
            balance: false,
            line_count: 1,
            justify_content: Alignment::NORMAL,
            align_content: Alignment::NORMAL,
            align_items: Alignment::NORMAL,
            justify_items: Alignment::NORMAL,
            row_gap: LengthPercentage::ZERO,
            normal_gap: [true; 2],
            column_gap: LengthPercentage::ZERO,
            align_self: Alignment::AUTO,
            justify_self: Alignment::AUTO,
            grow: 0.0,
            shrink: 1.0,
            basis: Size::Auto,
            order: 0,
            reading_order: 0,
            reading_flow: ReadingFlow::Normal,
        }
    }
}

impl FlexStyle {
    /// How an item of this container sits across the lines, and along them.
    pub fn align_of(&self, item: &Self) -> Alignment {
        if item.align_self == Alignment::AUTO { self.align_items } else { item.align_self }
    }

    pub fn justify_of(&self, item: &Self) -> Alignment {
        if item.justify_self == Alignment::AUTO { self.justify_items } else { item.justify_self }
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
    /// Like `stretch`, except that pictures in a grid keep their size.
    Normal,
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

/// `list-style-type`, or how to write a counter.
#[derive(Clone, Debug, PartialEq)]
pub enum ListStyle {
    None,
    Named(Rc<str>),
    Text(Rc<str>),
    Symbols(Rc<counter_style::CounterStyle>),
}
