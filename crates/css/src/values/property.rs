//! Property grammars. Shorthands expand to longhands while parsing, so the
//! cascade only ever sees longhands.

use super::align::{Alignment, Kind, Place};
use super::anchor::{self, AnchorPart, AnchorValue};
use super::background::{self, BoxArea, LayerPart, LayerValues, ShadowValue};
use super::border_image::{self, BorderImagePart, BorderImageValue};
use super::calc;
use super::clamp::{self, Continue};
use super::color::parse_any;
use super::columns::{self, Break, ColumnFill, ColumnWrap};
use super::contain::{self, Containment, ContentVisibility};
use super::container::{self, ContainerNames, ContainerType};
use super::content::{self, Content, CounterChanges, CounterResets, Quotes};
use super::counter_style;
use super::decoration::{self, LineStyle, Lines, UnderlinePosition, UnderlineSide};
use super::emphasis;
use super::filter::{self, BlendMode, Filter};
use super::font::{self, Alternate, FeatureGroup, Palette, Setting, Smoothing, Synthesis};
use super::grid::{self, Areas, GridLine, Template, Track};
use super::image::{self, Image, ObjectFit};
use super::inline::{self, Baseline, BaselineSource, InitialLetter, Shift, TextEdge};
use super::link::{self, LinkParameter};
use super::math::{self, MathDepth};
use super::motion::{self, MotionPart, MotionValues};
use super::position_try;
use super::route::{self, Facing, Route};
use super::ruby::{self, Role};
use super::scheme::{self, ColorScheme};
use super::scroll::{self, ScrollPart, ScrollValue};
use super::shape::{self, ClipPath};
use super::svg::{self, SvgProperty, SvgValue};
use super::text::{
    Case, Hyphens, Justify, LineBreak, OverflowWrap, Spaces, TextAutospace, TextIndent, TextTransform,
    TextWrapStyle, WhiteSpaceTrim, WordBreak,
};
use super::transform::{self, Transform};
use super::writing::{Combine, Orientation, WritingMode};
use super::{
    AspectRatio, BorderStyle, Clear, ClipMargin, Color, ContainerUnit, Display, FlexWrap, Float, FontFamily,
    FontStyle, FontUnit, Length, LineHeight, ListStyle, Overflow, PointerEvents, Position, TextAlign,
    UnicodeBidi, UserSelect, WhiteSpace,
};
use super::{CursorPictures, MouseCursor};
use crate::cascade::{WillChange, is_valid, waits, with_counts};
use crate::corners;
use crate::cssom::write_tokens;
use crate::syntax::{Cursor, Token, tokenize};
use std::borrow::Cow;
use std::rc::Rc;

/// Box sides are indexed top, right, bottom, left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Longhand {
    Display,
    Color,
    BackgroundColor,
    Background(LayerPart),
    /// Masks have the same layers as backgrounds.
    Mask(LayerPart),
    Motion(MotionPart),
    ObjectFit,
    ObjectPosition,
    ObjectViewBox,
    OffsetAnchor,
    OffsetDistance,
    OffsetPath,
    OffsetPosition,
    OffsetRotate,
    PerspectiveOrigin,
    Perspective,
    TransformStyle,
    FontSize,
    FontWeight,
    FontStyle,
    FontFamily,
    FontStretch,
    FontFeatures(FeatureGroup),
    FontVariations,
    FontPalette,
    FontLanguage,
    FontSynthesis(Synthesis),
    FontOpticalSizing,
    FontSizeAdjust,
    FontSmoothing,
    LineHeight,
    TextAlign,
    DecorationLine,
    DecorationStyle,
    DecorationColor,
    DecorationThickness,
    DecorationInset,
    UnderlineOffset,
    UnderlinePosition,
    SkipInk,
    Ruby(ruby::Part),
    EmphasisStyle,
    EmphasisColor,
    EmphasisPosition,
    BaselineSource,
    InitialLetter,
    AlignmentBaseline,
    BaselineShift,
    TextBoxTrim,
    TextBoxEdge,
    MarginTrim,
    WhiteSpaceCollapse,
    WhiteSpaceTrim,
    TextWrapMode,
    TextWrapStyle,
    LetterSpacing,
    WordSpacing,
    TextTransform,
    MathStyle,
    MathShift,
    MathDepth,
    TabSize,
    OverflowWrap,
    WordBreak,
    LineBreak,
    TextAutospace,
    Hyphens,
    HyphenateCharacter,
    TextJustify,
    TextAlignLast,
    ListStyle,
    /// Whether markers are part of the text.
    ListInside,
    BorderCollapse,
    BorderSpacing,
    CaptionSide,
    EmptyCells,
    TableLayout,
    ListImage,
    Content,
    Quotes,
    CounterReset,
    ViewTransitionName,
    ViewTransitionClass,
    CounterIncrement,
    CounterSet,
    Margin(u8),
    Padding(u8),
    BorderWidth(u8),
    BorderStyle(u8),
    BorderColor(u8),
    /// Corners count from the top left, clockwise.
    BorderRadius(u8),
    CornerShape(u8),
    BorderImage(BorderImagePart),
    Anchor(AnchorPart),
    OverflowX,
    OverflowClipMargin,
    OverflowY,
    TextOverflow,
    LinkParameters,
    Visibility,
    Width,
    Height,
    MinWidth,
    MinHeight,
    MaxWidth,
    MaxHeight,
    BoxSizing,
    AspectRatio,
    FlexDirection,
    FlexWrap,
    FlexLineCount,
    FlexGrow,
    FlexShrink,
    FlexBasis,
    JustifyContent,
    AlignContent,
    AlignItems,
    AlignSelf,
    RowGap,
    ColumnGap,
    Order,
    ReadingFlow,
    ScrollMarkerGroup,
    ReadingOrder,
    JustifyItems,
    JustifySelf,
    GridTemplateColumns,
    GridTemplateRows,
    GridTemplateAreas,
    GridAutoColumns,
    GridAutoRows,
    GridAutoFlow,
    GridLanesDirection,
    GridLanesPack,
    FitTolerance,
    /// Row start and end, then column start and end.
    GridLine(u8),
    Inset(u8),
    Position,
    ZIndex,
    Zoom,
    Clip,
    Opacity,
    BoxShadow,
    TextShadow,
    ColumnCount,
    ColumnWidth,
    ColumnHeight,
    ColumnWrap,
    ColumnFill,
    ColumnSpan,
    DecorationBreak,
    ColumnRuleWidth,
    ColumnRuleStyle,
    ColumnRuleColor,
    RowRuleWidth,
    RowRuleStyle,
    RowRuleColor,
    ColumnRuleBreak,
    RowRuleBreak,
    ColumnRuleVisibility,
    RowRuleVisibility,
    RuleOverlap,
    RuleInset(u8),
    BreakBefore,
    BreakAfter,
    BreakInside,
    Page,
    Orphans,
    Widows,
    OutlineWidth,
    OutlineStyle,
    OutlineColor,
    OutlineOffset,
    Transform,
    TransformOrigin,
    Translate,
    Rotate,
    Scale,
    BackfaceVisibility,
    Isolation,
    Filter,
    BackdropFilter,
    MixBlendMode,
    MaxLines,
    BlockEllipsis,
    Continue,
    BoxOrient,
    BoxAlign,
    BoxPack,
    BoxDirection,
    BoxFlex,
    BoxGroup,
    ClipPath,
    ShapeOutside,
    ShapeMargin,
    ShapeImageThreshold,
    Contain,
    ContentVisibility,
    ContainerType,
    ContainerName,
    ContainIntrinsicWidth,
    ContainIntrinsicHeight,
    WillChange,
    PointerEvents,
    TouchAction,
    Resize,
    Interactivity,
    UserSelect,
    Appearance,
    FieldSizing,
    InterpolateSize,
    Cursor,
    Float,
    Clear,
    TextIndent,
    ColorScheme,
    ForcedColorAdjust,
    /// Whether text runs from right to left.
    Direction,
    WritingMode,
    TextOrientation,
    TextCombine,
    UnicodeBidi,
    Svg(SvgProperty),
    Scroll(ScrollPart),
    /// Any custom property. The value holds its name.
    Custom,
    /// One of them, for what is on its way from one value to another.
    Named(super::names::CustomId),
    /// Everything but custom properties and the direction of text.
    All,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    RuleList(columns::List<Value>),
    RuleKeyword(&'static str),
    Appearance(&'static str),
    Inherit,
    Initial,
    Unset,
    /// Goes back to the browser's own style.
    Revert,
    /// Goes back to weaker layers.
    RevertLayer,
    /// Goes back to weaker rules.
    RevertRule,
    /// The value of a custom property, not parsed any further.
    Tokens(Rc<[Token]>),
    Custom(Rc<str>, Rc<Value>),
    /// Has a `var()`, or colors that are not the same in light and dark, so only
    /// an element can tell what it means.
    Unparsed(Rc<Unparsed>),
    Infinite,
    LaneDirection(grid::LaneDirection),
    Auto,
    MinContent,
    Stretch,
    AspectRatio(AspectRatio),
    MaxContent,
    /// `content`, for `flex-basis`.
    ContentSize,
    FitContent,
    FitContentLimit(Length),
    /// Automatic, but at least the largest of these.
    AutoAtLeast(Rc<[Length]>),
    Length(Length),
    Color(Color),
    /// Resolved from a system keyword, which survives forced color adjustment.
    SystemColor(Color),
    CurrentColor,
    /// Made from `currentcolor`, so only an element can tell, or in a color
    /// space of its own.
    MixedColor(Rc<[Token]>),
    Display(Display),
    BorderStyle(BorderStyle),
    /// Horizontal and vertical.
    Radius(Length, Length),
    Overflow(Overflow),
    OverflowMarker(Rc<str>),
    Position(Position),
    Float(Float),
    Clear(Clear),
    /// The edges of `clip: rect()`, where `None` is `auto`.
    Clip(Rc<[Option<Length>; 4]>),
    /// Any property that is either on or off.
    Flag(bool),
    FontStyle(FontStyle),
    FontWeight(f32),
    FontStretch(f32),
    FontSettings(Vec<Setting<u32>>),
    FontAlternates(Vec<Alternate>),
    FontPalette(Palette),
    FontLanguage(Option<[u8; 4]>),
    FontSizeAdjust(Option<(font::Basis, Option<f32>)>),
    FontSmoothing(Smoothing),
    Bolder,
    /// What the parent has, as a side that does not depend on the direction.
    MatchParent,
    Lighter,
    Smaller,
    Larger,
    FontFamily(Rc<[FontFamily]>),
    LineHeight(LineHeight),
    TextAlign(TextAlign),
    WritingMode(WritingMode),
    Orientation(Orientation),
    Combine(Combine),
    UnicodeBidi(UnicodeBidi),
    DecorationLines(Lines),
    DecorationStyle(LineStyle),
    UnderlinePosition(UnderlinePosition, Option<UnderlineSide>),
    Hyphens(Hyphens),
    Justify(Justify),
    Ruby(ruby::Setting),
    /// `display`, and whether it is that of a block.
    Role(ruby::Role, bool),
    EmphasisStyle(emphasis::Style),
    EmphasisPosition(emphasis::Position),
    FromFont,
    BaselineSource(BaselineSource),
    InitialLetter(Option<InitialLetter>),
    Baseline(Baseline),
    BaselineShift(Shift<Length>),
    TextBoxTrim([bool; 2]),
    MarginTrim([bool; 2]),
    TextBoxEdge(Option<[TextEdge; 2]>),
    WhiteSpace(WhiteSpace),
    WhiteSpaceTrim(WhiteSpaceTrim),
    LineBreak(LineBreak),
    TextAutospace(TextAutospace),
    /// Only with keywords. Otherwise it is a length.
    TextIndent(TextIndent<Length>),
    TextTransform(TextTransform),
    TextWrapStyle(TextWrapStyle),
    OverflowWrap(OverflowWrap),
    ClipMargin(ClipMargin<Length>),
    WordBreak(WordBreak),
    ListStyle(ListStyle),
    /// `None` for `normal` and `none`.
    Content(Option<Rc<Content>>),
    /// `None` for `auto`.
    Quotes(Quotes),
    Counters(CounterChanges),
    CounterResets(CounterResets),
    ViewNames(Rc<[Rc<str>]>),
    BorderBox(bool),
    Number(f32),
    ColumnFill(ColumnFill),
    ColumnWrap(ColumnWrap),
    Break(Break),
    FlexDirection {
        column: bool,
        reverse: bool,
    },
    /// Also whether lines are balanced.
    FlexWrap(FlexWrap, bool),
    ReadingFlow(super::ReadingFlow),
    ScrollMarkerGroup(super::ScrollMarkerGroup),
    Align(Alignment),
    GridTemplate(Rc<Template<Length>>),
    GridTracks(Rc<[Track<Length>]>),
    GridAreas(Rc<Areas>),
    GridFlow {
        by_column: bool,
        dense: bool,
    },
    GridLine(GridLine),
    Layers(Rc<LayerValues>),
    Motion(Rc<MotionValues>),
    Shadows(Rc<[ShadowValue]>),
    Transforms(Rc<[Transform<Length>]>),
    /// A transform that has a property of its own, or `none`.
    Transform(Option<Rc<Transform<Length>>>),
    TransformOrigin(Rc<[Length; 3]>),
    ObjectFit(ObjectFit),
    /// `medium` and the like, for a font that is not monospaced.
    KeywordSize(f32),
    /// The size for the depth in a formula.
    MathSize,
    MathDepth(MathDepth),
    /// Horizontal and vertical.
    Spacing([Length; 2]),
    /// A CSS `<position>`, measured from the top left.
    Point(Rc<[Length; 2]>),
    BorderImage(Rc<BorderImageValue>),
    Anchor(Rc<AnchorValue>),
    /// `None` for `none`.
    ClipPath(Option<Rc<ClipPath<Length>>>),
    LinkParameters(Option<Rc<[LinkParameter]>>),
    /// The same for `offset-path`.
    Route(Option<Rc<Route<Length>>>),
    Facing(Facing),
    /// A picture that text flows around.
    FlowPicture(Image<Length>),
    Filters(Rc<[Filter<Length>]>),
    BlendMode(BlendMode),
    MaxLines(Option<u32>, bool),
    BlockEllipsis(Option<Rc<str>>),
    /// What `page` says, unless that is `auto`.
    PageName(Option<Rc<str>>),
    Continue(Continue),
    /// `-webkit-box`, or `-webkit-inline-box`.
    LegacyBox {
        inline: bool,
    },
    Contain(Containment),
    ContentVisibility(ContentVisibility),
    ContainerType(ContainerType),
    ContainerName(ContainerNames),
    Cursor(MouseCursor, Option<CursorPictures>),
    PointerEvents(PointerEvents),
    UserSelect(UserSelect),
    ColorScheme(ColorScheme),
    /// Whether it remembers an earlier size, and the size until then.
    ContainIntrinsic(bool, Option<Length>),
    Svg(SvgValue<Length>),
    Scroll(ScrollValue),
    /// What announced changes do already.
    WillChange {
        does: WillChange,
        /// All that was announced, which only scripts ask for.
        text: Rc<str>,
    },
}

/// A whole declaration that waits for its element.
#[derive(Clone, Debug, PartialEq)]
pub struct Unparsed {
    pub property: String,
    pub tokens: Rc<[Token]>,
    /// Whether plain numbers are lengths, as in some attributes of SVG.
    pub is_plain: bool,
}

impl Unparsed {
    fn new(property: &str, cursor: Cursor) -> Self {
        Self { property: property.to_owned(), tokens: cursor.tokens().into(), is_plain: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub property: Longhand,
    pub value: Value,
    pub important: bool,
    /// Whether this depends on where lines and blocks start, given for text
    /// that runs from left to right in lines from top to bottom.
    pub logical: bool,
}

impl Declaration {
    /// The name of the custom property that this is for, if it is for one.
    pub fn custom_name(&self) -> Option<&str> {
        match &self.value {
            Value::Custom(name, _) => Some(name),
            _ => None,
        }
    }

    /// See [`crate::ComputedStyle::largest`].
    pub fn largest(&self) -> Option<f32> {
        match &self.value {
            Value::Transforms(list) => transform::largest(list),
            Value::Transform(one) => transform::largest(one.as_deref().map_or(&[], std::slice::from_ref)),
            Value::Unparsed(_) => None,
            _ => transform::is_only_a_look(self.property).then_some(1.0),
        }
    }

    /// The name of what this sets in an element with some style.
    pub fn written_name(&self, style: &crate::ComputedStyle) -> Option<String> {
        if let Value::Custom(name, _) = &self.value {
            return Some(name.to_string());
        }
        let property =
            if self.logical { self.placed(style.writing, style.rtl).property } else { self.property };
        property.name().filter(|_| !property.is_fixed()).map(str::to_owned)
    }

    /// What a logical one means for text that is written this way.
    pub fn placed(&self, writing: WritingMode, rtl: bool) -> Self {
        let side = |side: u8| writing.side(if rtl && side % 2 == 1 { 4 - side } else { side });
        // The left and the right corner of either end.
        let corner = |corner: u8| writing.corner(if rtl { corner ^ 1 } else { corner });
        let property = match self.property {
            Longhand::Margin(at) => Longhand::Margin(side(at)),
            Longhand::Padding(at) => Longhand::Padding(side(at)),
            Longhand::BorderWidth(at) => Longhand::BorderWidth(side(at)),
            Longhand::BorderStyle(at) => Longhand::BorderStyle(side(at)),
            Longhand::BorderColor(at) => Longhand::BorderColor(side(at)),
            Longhand::Inset(at) => Longhand::Inset(side(at)),
            Longhand::Scroll(part) => Longhand::Scroll(part.moved(side)),
            Longhand::BorderRadius(at) => Longhand::BorderRadius(corner(at)),
            Longhand::CornerShape(at) => Longhand::CornerShape(corner(at)),
            property if writing.is_vertical() => across(property),
            property => property,
        };
        let value = match &self.value {
            Value::Float(Float::Left) if rtl => Value::Float(Float::Right),
            Value::Float(Float::Right) if rtl => Value::Float(Float::Left),
            Value::Clear(clear) if rtl => Value::Clear(Clear { left: clear.right, right: clear.left }),
            value => value.clone(),
        };
        // Styles tell these the way they were written.
        let logical = matches!(property, Longhand::Float | Longhand::Clear);
        Self { property, value, important: self.important, logical }
    }
}

/// The property for the other axis.
fn across(property: Longhand) -> Longhand {
    match property {
        Longhand::Width => Longhand::Height,
        Longhand::Height => Longhand::Width,
        Longhand::MinWidth => Longhand::MinHeight,
        Longhand::MinHeight => Longhand::MinWidth,
        Longhand::MaxWidth => Longhand::MaxHeight,
        Longhand::MaxHeight => Longhand::MaxWidth,
        Longhand::OverflowX => Longhand::OverflowY,
        Longhand::OverflowY => Longhand::OverflowX,
        Longhand::ContainIntrinsicWidth => Longhand::ContainIntrinsicHeight,
        Longhand::ContainIntrinsicHeight => Longhand::ContainIntrinsicWidth,
        property => property,
    }
}

/// The physical property that a logical one stands for, by name.
pub fn placed_name(name: &str, writing: WritingMode, rtl: bool) -> Cow<'_, str> {
    if !is_logical(name, &[]) {
        return Cow::Borrowed(name);
    }
    let straight = physical(name);
    let targets = longhands(&straight).unwrap_or_default();
    let [target] = targets[..] else { return straight };
    let declaration = Declaration { property: target, value: Value::Auto, important: false, logical: true };
    let placed = declaration.placed(writing, rtl).property;
    if let Longhand::CornerShape(at) = placed {
        return Cow::Borrowed(corners::PHYSICAL[usize::from(at)]);
    }
    let is_named = |other: &str| longhands(other).is_some_and(|all| all == [placed]);
    let parts: Vec<&str> = straight.split('-').collect();
    let swap = |from: &str, to: &str| {
        parts.iter().map(|part| if *part == from { to } else { part }).collect::<Vec<_>>().join("-")
    };
    let sides =
        SIDES.iter().filter(|side| parts.contains(side)).flat_map(|from| SIDES.map(|to| swap(from, to)));
    let sizes = [swap("width", "height"), swap("height", "width"), swap("x", "y"), swap("y", "x")];
    let corners = ["top-left", "top-right", "bottom-right", "bottom-left"];
    let corners = corners.map(|corner| format!("border-{corner}-radius"));
    let found = sides.chain(sizes).chain(corners).find(|name| is_named(name));
    found.map_or(straight, Cow::Owned)
}

/// How the properties start that also have a name with `-webkit-`:
/// <https://compat.spec.whatwg.org/#css-simple-aliases>
const SAME_WITH_PREFIX: [&str; 13] = [
    "mask",
    "animation",
    "transition",
    "flex",
    "border-",
    "box-shadow",
    "box-sizing",
    "align-",
    "justify-content",
    "order",
    "background-",
    "perspective",
    "transform",
];

/// Others that only have another name with `-webkit-`.
const ALSO_WITH_PREFIX: [&str; 9] = [
    "filter",
    "backdrop-filter",
    "backface-visibility",
    "box-decoration-break",
    "clip-path",
    "column",
    "hyphenate-character",
    "shape-",
    "user-select",
];

/// Those that go by another name now, which Safari has and pages for it use.
const RENAMED: [(&str, &str); 46] = [
    ("hyphens", "hyphens"),
    ("initial-letter", "initial-letter"),
    ("line-break", "line-break"),
    ("opacity", "opacity"),
    ("text-decoration", "text-decoration"),
    ("text-decoration-line", "text-decoration-line"),
    ("text-decoration-style", "text-decoration-style"),
    ("text-decoration-color", "text-decoration-color"),
    ("text-emphasis", "text-emphasis"),
    ("text-emphasis-style", "text-emphasis-style"),
    ("text-emphasis-color", "text-emphasis-color"),
    ("text-emphasis-position", "text-emphasis-position"),
    ("text-underline-position", "text-underline-position"),
    ("font-feature-settings", "font-feature-settings"),
    ("font-kerning", "font-kerning"),
    ("font-variant-ligatures", "font-variant-ligatures"),
    ("margin-start", "margin-inline-start"),
    ("margin-end", "margin-inline-end"),
    ("margin-before", "margin-block-start"),
    ("margin-after", "margin-block-end"),
    ("padding-start", "padding-inline-start"),
    ("padding-end", "padding-inline-end"),
    ("padding-before", "padding-block-start"),
    ("padding-after", "padding-block-end"),
    ("border-start", "border-inline-start"),
    ("border-start-width", "border-inline-start-width"),
    ("border-start-style", "border-inline-start-style"),
    ("border-start-color", "border-inline-start-color"),
    ("border-end", "border-inline-end"),
    ("border-end-width", "border-inline-end-width"),
    ("border-end-style", "border-inline-end-style"),
    ("border-end-color", "border-inline-end-color"),
    ("border-before", "border-block-start"),
    ("border-before-width", "border-block-start-width"),
    ("border-before-style", "border-block-start-style"),
    ("border-before-color", "border-block-start-color"),
    ("border-after", "border-block-end"),
    ("border-after-width", "border-block-end-width"),
    ("border-after-style", "border-block-end-style"),
    ("border-after-color", "border-block-end-color"),
    ("logical-width", "inline-size"),
    ("logical-height", "block-size"),
    ("min-logical-width", "min-inline-size"),
    ("min-logical-height", "min-block-size"),
    ("max-logical-width", "max-inline-size"),
    ("max-logical-height", "max-block-size"),
];

/// What a property with `-webkit-` goes by now, if it is in [`RENAMED`].
fn renamed(name: &str) -> Option<&'static str> {
    let own = name.get(..8).filter(|start| start.eq_ignore_ascii_case("-webkit-")).map(|_| &name[8..])?;
    RENAMED.iter().find(|(old, _)| own.eq_ignore_ascii_case(old)).map(|(_, new)| *new)
}

/// The name of a property without `-webkit-`, if both are the same property.
pub(crate) fn without_prefix(name: &str) -> Option<&str> {
    if let Some(new) = renamed(name) {
        return Some(new);
    }
    // These take other values, or set more.
    if matches!(name, "-webkit-mask-composite" | "-webkit-border-image") {
        return None;
    }
    let own = name.strip_prefix("-webkit-")?;
    let is_same = SAME_WITH_PREFIX.iter().chain(&ALSO_WITH_PREFIX).any(|start| own.starts_with(start));
    (is_same && longhands(own).is_some()).then_some(own)
}

const GRID_TEMPLATE: [Longhand; 3] =
    [Longhand::GridTemplateRows, Longhand::GridTemplateColumns, Longhand::GridTemplateAreas];
const GRID_AUTO: [Longhand; 3] = [Longhand::GridAutoRows, Longhand::GridAutoColumns, Longhand::GridAutoFlow];

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Parses one declaration, adding the longhands it sets to `out`. An unknown
/// property or invalid value adds nothing.
pub fn parse_property(name: &str, mut cursor: Cursor, important: bool, out: &mut Vec<Declaration>) {
    cursor.trim();
    let name = renamed(name).unwrap_or(name);
    let logical = is_logical(name, cursor.tokens());
    let mut push = |property, value| out.push(Declaration { property, value, important, logical });
    if name.starts_with("--") {
        // Just the dashes are reserved.
        if name.len() > 2
            && let Some(value) = wide_keyword(cursor).or_else(|| custom(cursor))
        {
            push(Longhand::Custom, Value::Custom(name.into(), value.into()));
        }
        return;
    }
    let name = &*physical(&name.to_ascii_lowercase()).into_owned();
    let is_old = name == "-webkit-mask-composite";
    let is_same = |name: &&str| SAME_WITH_PREFIX.iter().any(|own| name.starts_with(own));
    let name = name.strip_prefix("-webkit-").filter(is_same).unwrap_or(name);
    let Some(targets) = longhands(name) else { return };
    if waits(name, cursor.tokens()) {
        // What only counts siblings can be checked with any numbers.
        let counted = with_counts(cursor.tokens(), [1; 2]);
        let is_right = || {
            let mut all = Vec::new();
            parse_property(name, Cursor::new(&counted), important, &mut all);
            !all.is_empty()
        };
        if is_valid(cursor.tokens(), 0) && (waits(name, &counted) || is_right()) {
            let unparsed = Rc::new(Unparsed::new(name, cursor));
            targets.into_iter().for_each(|t| push(t, Value::Unparsed(unparsed.clone())));
        }
        return;
    }
    if let Some(value) = wide_keyword(cursor) {
        targets.into_iter().for_each(|t| push(t, value.clone()));
        return;
    }

    if !anchor::may_have(name, cursor.tokens()) {
        return;
    }
    if scheme::has_two_sides(name, cursor.tokens()) {
        // Both sides have to be right.
        let is_valid = |dark: bool| {
            let mut all = Vec::new();
            let side = scheme::one_side(cursor.tokens(), scheme::Sides { dark, accent: None });
            parse_property(name, Cursor::new(&side), important, &mut all);
            !all.is_empty()
        };
        if is_valid(false) && is_valid(true) {
            let unparsed = Rc::new(Unparsed::new(name, cursor));
            targets.into_iter().for_each(|t| push(t, Value::Unparsed(unparsed.clone())));
        }
        return;
    }

    let parsed = match name {
        _ if matches!(targets[0], Longhand::RuleInset(_)) => {
            columns::gaps::inset_values(name, cursor, columns::gaps::inset)
                .map(|v| targets.into_iter().zip(v).collect())
        }
        "inset" => sides(cursor, Longhand::Inset, length_or_auto),
        "border-radius" => border_radius(cursor),
        _ if matches!(targets[0], Longhand::BorderRadius(_)) && targets.len() == 2 => {
            side_radii(cursor, &targets)
        }
        "corner-shape" => sides(cursor, Longhand::CornerShape, corner_shape),
        _ if matches!(targets[0], Longhand::CornerShape(_)) && targets.len() == 2 => {
            start_and_end(cursor, &targets, corner_shape)
        }
        "border-image" | "-webkit-border-image" => border_image::shorthand(cursor),
        "overflow" => start_and_end(cursor, &targets, overflow),
        "position-try" => position_try::shorthand(cursor, &targets),
        "offset" => route::shorthand(cursor),
        "container" => {
            container::container(cursor).map(|values| targets.iter().copied().zip(values).collect())
        }
        "contain-intrinsic-size" => start_and_end(cursor, &targets, contain::intrinsic_size),
        "glyph-orientation-vertical" => glyph_orientation(cursor),
        "margin-inline" | "margin-block" | "inset-inline" | "inset-block" => {
            start_and_end(cursor, &targets, length_or_auto)
        }
        "padding-inline" | "padding-block" => start_and_end(cursor, &targets, non_negative),
        "border-inline-width" | "border-block-width" => start_and_end(cursor, &targets, border_width),
        "border-inline-style" | "border-block-style" => start_and_end(cursor, &targets, border_style),
        "border-inline-color" | "border-block-color" => start_and_end(cursor, &targets, exact_color),
        "margin" => sides(cursor, Longhand::Margin, length_or_auto),
        "padding" => sides(cursor, Longhand::Padding, non_negative),
        "border-width" => sides(cursor, Longhand::BorderWidth, border_width),
        "border-style" => sides(cursor, Longhand::BorderStyle, border_style),
        "border-color" => sides(cursor, Longhand::BorderColor, exact_color),
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" | "border-inline"
        | "border-block" => border(cursor, &targets),
        "flex" => flex(cursor),
        "marker" => single(cursor, targets[0])
            .map(|value| targets.iter().map(|target| (*target, value.clone())).collect()),
        "text-decoration" => decoration::text_decoration(cursor),
        "text-emphasis" => {
            emphasis::shorthand(cursor).map(|values| targets.into_iter().zip(values).collect())
        }
        "line-clamp" => clamp::line_clamp(cursor, false),
        "-webkit-line-clamp" => clamp::line_clamp(cursor, true),
        "flex-flow" => flex_flow(cursor),
        "vertical-align" => {
            inline::vertical_align(cursor).map(|values| targets.into_iter().zip(values).collect())
        }
        "text-box" => inline::text_box(cursor).map(|values| targets.into_iter().zip(values).collect()),
        "text-wrap" => text_wrap(cursor),
        "white-space" => white_space_shorthand(cursor),
        "gap" | "grid-gap" => gap(cursor),
        "place-content" | "place-items" | "place-self" => placed(cursor, &targets)
            .map(|(_, both)| targets.into_iter().zip(both.map(Value::Align)).collect()),
        "grid-row" | "grid-column" | "grid-area" => {
            let lines = grid::grid_lines(cursor, targets.len());
            lines.map(|lines| targets.into_iter().zip(lines.into_iter().map(Value::GridLine)).collect())
        }
        "grid-template" => grid::whole(cursor).map(grid_whole),
        "grid" => grid_shorthand(cursor),
        "background" => background::shorthand(cursor),
        "background-position" => background::positions(cursor, Longhand::Background),
        "mask-position" => background::positions(cursor, Longhand::Mask),
        "mask-composite" if is_old => {
            background::old_composite(cursor).map(|value| vec![(targets[0], value)])
        }
        "mask" => background::mask(cursor),
        "animation" => motion::animation(cursor),
        "transition" => motion::transition(cursor),
        "animation-range" => motion::animation_range(cursor),
        "scroll-timeline" => motion::scroll_timeline(cursor),
        "view-timeline" => motion::view_timeline(cursor),
        "outline" => border(cursor, &targets),
        "rule-break" | "rule-visibility-items" => {
            single(cursor, targets[0]).map(|v| targets.iter().map(|&t| (t, v.clone())).collect())
        }
        _ if matches!(
            targets[0],
            Longhand::ColumnRuleWidth
                | Longhand::ColumnRuleStyle
                | Longhand::ColumnRuleColor
                | Longhand::RowRuleWidth
                | Longhand::RowRuleStyle
                | Longhand::RowRuleColor
        ) =>
        {
            columns::gaps::rules(cursor, &targets)
        }
        "-webkit-text-stroke" => text_stroke(cursor, &targets),
        "columns" | "-webkit-columns" => {
            columns::columns(cursor).map(|values| targets.into_iter().zip(values).collect())
        }
        "page-break-before" | "page-break-after" | "page-break-inside" => {
            let value = columns::page_break(&mut cursor, targets[0] == Longhand::BreakInside);
            cursor.skip_whitespace();
            value.filter(|_| cursor.is_empty()).map(|value| vec![(targets[0], value)])
        }
        "-webkit-column-break-before" | "-webkit-column-break-after" | "-webkit-column-break-inside" => {
            let value = columns::column_break(&mut cursor, targets[0] == Longhand::BreakInside);
            cursor.skip_whitespace();
            value.filter(|_| cursor.is_empty()).map(|value| vec![(targets[0], value)])
        }
        "font" => font(cursor),
        "font-variant" => font_variant(cursor),
        "font-synthesis" => font_synthesis(cursor),
        "list-style" => list_style_shorthand(cursor),
        _ => scroll::shorthand(name, cursor)
            .unwrap_or_else(|| single(cursor, targets[0]).map(|value| vec![(targets[0], value)])),
    };
    if parsed.is_none() {
        let mut all = Vec::new();
        if cursor.tokens().iter().any(|t| matches!(t, Token::Function(name) if name == "sign")) {
            parse_property(name, Cursor::new(&[Token::Percentage(1.0)]), important, &mut all);
            let takes_parts = !std::mem::take(&mut all).is_empty();
            if calc::has_loose_sign(cursor.tokens(), !takes_parts) {
                return;
            }
            if let Some(tokens) = calc::with_signs(cursor.tokens(), &|_| 1.0)
                && tokens != cursor.tokens()
            {
                parse_property(name, Cursor::new(&tokens), important, &mut all);
            }
        }
        // Known gap: numbers from lengths and percentages, which only layout knows.
        if all.is_empty()
            && let Some(tokens) = calc::with_lengths(cursor.tokens(), &|_| 1.0)
        {
            parse_property(name, Cursor::new(&tokens), important, &mut all);
        }
        if !all.is_empty() {
            let unparsed = Rc::new(Unparsed::new(name, cursor));
            let targets = longhands(name).into_iter().flatten();
            targets.for_each(|t| push(t, Value::Unparsed(unparsed.clone())));
        }
        return;
    }
    for (property, value) in parsed.into_iter().flatten() {
        push(property, value);
    }
}

/// The values that every property takes.
pub const WIDE_KEYWORDS: [&str; 6] = ["inherit", "initial", "unset", "revert", "revert-layer", "revert-rule"];

/// Reads one of [`WIDE_KEYWORDS`].
pub fn wide_keyword(mut cursor: Cursor) -> Option<Value> {
    cursor.trim();
    let Some(Token::Ident(word)) = cursor.next() else { return None };
    let value = match word.to_ascii_lowercase().as_str() {
        "inherit" => Value::Inherit,
        "initial" => Value::Initial,
        "unset" => Value::Unset,
        "revert" => Value::Revert,
        "revert-layer" => Value::RevertLayer,
        "revert-rule" => Value::RevertRule,
        _ => return None,
    };
    cursor.is_empty().then_some(value)
}

/// The value of a custom property can be nearly anything.
fn custom(cursor: Cursor) -> Option<Value> {
    let tokens = cursor.tokens();
    let mut closers = Vec::new();
    for token in tokens {
        match token {
            Token::BadString | Token::BadUrl => return None,
            Token::Function(_) | Token::OpenParen => closers.push(Token::CloseParen),
            Token::OpenSquare => closers.push(Token::CloseSquare),
            Token::OpenCurly => closers.push(Token::CloseCurly),
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly
                if closers.pop().as_ref() != Some(token) =>
            {
                return None;
            }
            _ => {}
        }
    }
    is_valid(tokens, 0).then(|| {
        let mut tokens = tokens.to_vec();
        // The end of the file closes everything, but text after a `var()` must not end up inside.
        tokens.extend(closers.into_iter().rev());
        Value::Tokens(tokens.into())
    })
}

/// <https://drafts.csswg.org/css-writing-modes/#glyph-orientation>
fn glyph_orientation(mut cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let orientation = match cursor.next()? {
        Token::Ident(word) if word.eq_ignore_ascii_case("auto") => Orientation::Mixed,
        Token::Number(0.0) => Orientation::Upright,
        Token::Number(90.0) => Orientation::Sideways,
        Token::Dimension(0.0, unit) if unit == "deg" => Orientation::Upright,
        Token::Dimension(90.0, unit) if unit == "deg" => Orientation::Sideways,
        _ => return None,
    };
    cursor.is_empty().then(|| vec![(Longhand::TextOrientation, Value::Orientation(orientation))])
}

/// Whether a declaration depends on where lines start.
fn is_logical(name: &str, value: &[Token]) -> bool {
    let has = |text: &str, part: &str| {
        text.len() >= part.len()
            && text.as_bytes().windows(part.len()).any(|w| w.eq_ignore_ascii_case(part.as_bytes()))
    };
    if name.starts_with("--") {
        return false;
    }
    if name.eq_ignore_ascii_case("float") || name.eq_ignore_ascii_case("clear") {
        return value.iter().any(|token| matches!(token, Token::Ident(word) if has(word, "inline-")));
    }
    ["-inline", "-block", "inline-size", "block-size"].iter().any(|part| has(name, part))
        || ((has(name, "-radius") || has(name, "corner-")) && (has(name, "-start-") || has(name, "-end-")))
}

/// Maps flow-relative names to physical ones, for text that runs from left to
/// right in lines from top to bottom.
pub(super) fn physical(name: &str) -> Cow<'_, str> {
    let corner = match name {
        "overscroll-behavior-inline" => "overscroll-behavior-x",
        "overscroll-behavior-block" => "overscroll-behavior-y",
        "border-start-start-radius" => "border-top-left-radius",
        "border-start-end-radius" => "border-top-right-radius",
        "border-end-start-radius" => "border-bottom-left-radius",
        "border-end-end-radius" => "border-bottom-right-radius",
        _ if name.starts_with("corner-") => {
            let at = corners::LOGICAL.iter().position(|&corner| corner == name);
            at.map_or(name, |i| corners::PHYSICAL[i])
        }
        _ if name.contains("inline") || name.contains("block") => {
            let name = name
                .replace("inline-start", "left")
                .replace("inline-end", "right")
                .replace("block-start", "top")
                .replace("block-end", "bottom")
                .replace("inline-size", "width")
                .replace("block-size", "height");
            return Cow::Owned(
                name.strip_prefix("inset-").filter(|n| SIDES.contains(n)).unwrap_or(&name).to_owned(),
            );
        }
        _ => return Cow::Borrowed(name),
    };
    Cow::Borrowed(corner)
}

/// The longhands a property name covers.
pub fn longhands(name: &str) -> Option<Vec<Longhand>> {
    if name.contains("rule-inset") {
        return Some(columns::gaps::indices(name)?.into_iter().map(Longhand::RuleInset).collect());
    }
    let all = |f: fn(u8) -> Longhand| (0..4).map(f).collect::<Vec<_>>();
    let inline = |f: fn(u8) -> Longhand| vec![f(3), f(1)];
    let block = |f: fn(u8) -> Longhand| vec![f(0), f(2)];
    let line = |side: u8| {
        vec![Longhand::BorderWidth(side), Longhand::BorderStyle(side), Longhand::BorderColor(side)]
    };
    Some(match name {
        "all" => vec![Longhand::All],
        "display" => vec![Longhand::Display],
        "color" => vec![Longhand::Color],
        "background-color" => vec![Longhand::BackgroundColor],
        "background-image" => vec![Longhand::Background(LayerPart::Image)],
        "background-position" => vec![Longhand::Background(LayerPart::X), Longhand::Background(LayerPart::Y)],
        "background-position-x" => vec![Longhand::Background(LayerPart::X)],
        "background-position-y" => vec![Longhand::Background(LayerPart::Y)],
        "background-size" => vec![Longhand::Background(LayerPart::Size)],
        "background-repeat" => vec![Longhand::Background(LayerPart::Repeat)],
        "background-attachment" => vec![Longhand::Background(LayerPart::Attachment)],
        "background-origin" => vec![Longhand::Background(LayerPart::Origin)],
        "background-clip" | "-webkit-background-clip" => vec![Longhand::Background(LayerPart::Clip)],
        "object-fit" => vec![Longhand::ObjectFit],
        "object-position" => vec![Longhand::ObjectPosition],
        "object-view-box" => vec![Longhand::ObjectViewBox],
        "offset-anchor" => vec![Longhand::OffsetAnchor],
        "offset-distance" => vec![Longhand::OffsetDistance],
        "offset-path" => vec![Longhand::OffsetPath],
        "offset-position" => vec![Longhand::OffsetPosition],
        "offset-rotate" => vec![Longhand::OffsetRotate],
        "offset" => vec![
            Longhand::OffsetPosition,
            Longhand::OffsetPath,
            Longhand::OffsetDistance,
            Longhand::OffsetRotate,
            Longhand::OffsetAnchor,
        ],
        "perspective-origin" => vec![Longhand::PerspectiveOrigin],
        "perspective" => vec![Longhand::Perspective],
        "transform-style" => vec![Longhand::TransformStyle],
        "background" => {
            let layers = LayerPart::BACKGROUND.map(Longhand::Background);
            std::iter::once(Longhand::BackgroundColor).chain(layers).collect()
        }
        "mask" => LayerPart::MASK.map(Longhand::Mask).to_vec(),
        "mask-position" => vec![Longhand::Mask(LayerPart::X), Longhand::Mask(LayerPart::Y)],
        "mask-image" => vec![Longhand::Mask(LayerPart::Image)],
        "mask-size" => vec![Longhand::Mask(LayerPart::Size)],
        "mask-repeat" => vec![Longhand::Mask(LayerPart::Repeat)],
        "mask-origin" => vec![Longhand::Mask(LayerPart::Origin)],
        "mask-clip" => vec![Longhand::Mask(LayerPart::Clip)],
        "mask-mode" => vec![Longhand::Mask(LayerPart::Mode)],
        "mask-composite" => vec![Longhand::Mask(LayerPart::Composite)],
        "font-size" => vec![Longhand::FontSize],
        "font-weight" => vec![Longhand::FontWeight],
        "font-style" => vec![Longhand::FontStyle],
        "font-family" => vec![Longhand::FontFamily],
        "font-stretch" | "font-width" => vec![Longhand::FontStretch],
        "font-kerning" => vec![Longhand::FontFeatures(FeatureGroup::Kerning)],
        "font-variant" => FeatureGroup::VARIANTS.map(Longhand::FontFeatures).to_vec(),
        "font-variant-ligatures" => vec![Longhand::FontFeatures(FeatureGroup::Ligatures)],
        "font-variant-caps" => vec![Longhand::FontFeatures(FeatureGroup::Caps)],
        "font-variant-alternates" => vec![Longhand::FontFeatures(FeatureGroup::Alternates)],
        "font-variant-numeric" => vec![Longhand::FontFeatures(FeatureGroup::Numeric)],
        "font-variant-east-asian" => vec![Longhand::FontFeatures(FeatureGroup::EastAsian)],
        "font-variant-position" => vec![Longhand::FontFeatures(FeatureGroup::Position)],
        "font-feature-settings" => vec![Longhand::FontFeatures(FeatureGroup::Settings)],
        "font-variation-settings" => vec![Longhand::FontVariations],
        "font-palette" => vec![Longhand::FontPalette],
        "font-language-override" => vec![Longhand::FontLanguage],
        "font-synthesis" => SYNTHESIS.map(Longhand::FontSynthesis).to_vec(),
        "font-synthesis-weight" => vec![Longhand::FontSynthesis(Synthesis::Weight)],
        "font-synthesis-style" => vec![Longhand::FontSynthesis(Synthesis::Style)],
        "font-synthesis-small-caps" => vec![Longhand::FontSynthesis(Synthesis::SmallCaps)],
        "font-optical-sizing" => vec![Longhand::FontOpticalSizing],
        "font-size-adjust" => vec![Longhand::FontSizeAdjust],
        "-webkit-font-smoothing" => vec![Longhand::FontSmoothing],
        "line-height" => vec![Longhand::LineHeight],
        "font" => [
            Longhand::FontStyle,
            Longhand::FontWeight,
            Longhand::FontStretch,
            Longhand::FontSize,
            Longhand::LineHeight,
            Longhand::FontFamily,
            Longhand::FontVariations,
            Longhand::FontLanguage,
            Longhand::FontOpticalSizing,
            Longhand::FontSizeAdjust,
        ]
        .into_iter()
        .chain(FeatureGroup::ALL.map(Longhand::FontFeatures))
        .collect(),
        "text-align" => vec![Longhand::TextAlign],
        "text-decoration" => vec![
            Longhand::DecorationLine,
            Longhand::DecorationStyle,
            Longhand::DecorationColor,
            Longhand::DecorationThickness,
        ],
        "text-decoration-line" => vec![Longhand::DecorationLine],
        "text-decoration-style" => vec![Longhand::DecorationStyle],
        "text-decoration-color" => vec![Longhand::DecorationColor],
        "text-decoration-thickness" => vec![Longhand::DecorationThickness],
        "text-decoration-inset" => vec![Longhand::DecorationInset],
        "text-underline-offset" => vec![Longhand::UnderlineOffset],
        "text-underline-position" => vec![Longhand::UnderlinePosition],
        "text-decoration-skip-ink" => vec![Longhand::SkipInk],
        "ruby-position" => vec![Longhand::Ruby(ruby::Part::Position)],
        "ruby-align" => vec![Longhand::Ruby(ruby::Part::Align)],
        "ruby-merge" => vec![Longhand::Ruby(ruby::Part::Merge)],
        "ruby-overhang" => vec![Longhand::Ruby(ruby::Part::Overhang)],
        "text-emphasis" => vec![Longhand::EmphasisStyle, Longhand::EmphasisColor],
        "text-emphasis-style" => vec![Longhand::EmphasisStyle],
        "text-emphasis-color" => vec![Longhand::EmphasisColor],
        "text-emphasis-position" => vec![Longhand::EmphasisPosition],
        "vertical-align" => {
            vec![Longhand::BaselineSource, Longhand::AlignmentBaseline, Longhand::BaselineShift]
        }
        "baseline-source" => vec![Longhand::BaselineSource],
        "initial-letter" => vec![Longhand::InitialLetter],
        "alignment-baseline" => vec![Longhand::AlignmentBaseline],
        "baseline-shift" => vec![Longhand::BaselineShift],
        "text-box" => vec![Longhand::TextBoxTrim, Longhand::TextBoxEdge],
        "text-box-trim" => vec![Longhand::TextBoxTrim],
        "text-box-edge" => vec![Longhand::TextBoxEdge],
        "margin-trim" => vec![Longhand::MarginTrim],
        "white-space" => vec![Longhand::WhiteSpaceCollapse, Longhand::TextWrapMode, Longhand::WhiteSpaceTrim],
        "white-space-collapse" => vec![Longhand::WhiteSpaceCollapse],
        "white-space-trim" => vec![Longhand::WhiteSpaceTrim],
        "text-wrap" => vec![Longhand::TextWrapMode, Longhand::TextWrapStyle],
        "text-wrap-mode" => vec![Longhand::TextWrapMode],
        "text-wrap-style" => vec![Longhand::TextWrapStyle],
        "letter-spacing" => vec![Longhand::LetterSpacing],
        "word-spacing" => vec![Longhand::WordSpacing],
        "text-transform" => vec![Longhand::TextTransform],
        "math-style" => vec![Longhand::MathStyle],
        "math-shift" => vec![Longhand::MathShift],
        "math-depth" => vec![Longhand::MathDepth],
        "tab-size" | "-moz-tab-size" => vec![Longhand::TabSize],
        "overflow-wrap" | "word-wrap" => vec![Longhand::OverflowWrap],
        "word-break" => vec![Longhand::WordBreak],
        "line-break" => vec![Longhand::LineBreak],
        "text-autospace" => vec![Longhand::TextAutospace],
        // The old name of this is one of the things by which Tailwind tells that a
        // browser does not know `@property`, and then sets all on each element.
        "hyphens" => vec![Longhand::Hyphens],
        "hyphenate-character" | "-webkit-hyphenate-character" => vec![Longhand::HyphenateCharacter],
        "text-justify" => vec![Longhand::TextJustify],
        "text-align-last" => vec![Longhand::TextAlignLast],
        "direction" => vec![Longhand::Direction],
        "writing-mode" | "-webkit-writing-mode" => vec![Longhand::WritingMode],
        "text-orientation" | "-webkit-text-orientation" | "glyph-orientation-vertical" => {
            vec![Longhand::TextOrientation]
        }
        "text-combine-upright" | "-webkit-text-combine" => vec![Longhand::TextCombine],
        "unicode-bidi" => vec![Longhand::UnicodeBidi],
        "list-style" => vec![Longhand::ListStyle, Longhand::ListInside, Longhand::ListImage],
        "list-style-type" => vec![Longhand::ListStyle],
        "list-style-position" => vec![Longhand::ListInside],
        "border-collapse" => vec![Longhand::BorderCollapse],
        "border-spacing" => vec![Longhand::BorderSpacing],
        "caption-side" => vec![Longhand::CaptionSide],
        "empty-cells" => vec![Longhand::EmptyCells],
        "table-layout" => vec![Longhand::TableLayout],
        "list-style-image" => vec![Longhand::ListImage],
        "content" => vec![Longhand::Content],
        "quotes" => vec![Longhand::Quotes],
        "counter-reset" => vec![Longhand::CounterReset],
        "view-transition-name" => vec![Longhand::ViewTransitionName],
        "view-transition-class" => vec![Longhand::ViewTransitionClass],
        "counter-increment" => vec![Longhand::CounterIncrement],
        "counter-set" => vec![Longhand::CounterSet],
        "anchor-name" => vec![Longhand::Anchor(AnchorPart::Name)],
        "anchor-scope" => vec![Longhand::Anchor(AnchorPart::Scope)],
        "position-anchor" => vec![Longhand::Anchor(AnchorPart::Default)],
        "position-area" => vec![Longhand::Anchor(AnchorPart::Area)],
        "position-try-fallbacks" => vec![Longhand::Anchor(AnchorPart::Tries)],
        "position-try-order" => vec![Longhand::Anchor(AnchorPart::Order)],
        "position-visibility" => vec![Longhand::Anchor(AnchorPart::Hides)],
        "position-try" => {
            vec![Longhand::Anchor(AnchorPart::Order), Longhand::Anchor(AnchorPart::Tries)]
        }
        "border-image" | "-webkit-border-image" => BorderImagePart::ALL.map(Longhand::BorderImage).to_vec(),
        "border-image-source" => vec![Longhand::BorderImage(BorderImagePart::Source)],
        "border-image-slice" => vec![Longhand::BorderImage(BorderImagePart::Slice)],
        "border-image-width" => vec![Longhand::BorderImage(BorderImagePart::Width)],
        "border-image-outset" => vec![Longhand::BorderImage(BorderImagePart::Outset)],
        "border-image-repeat" => vec![Longhand::BorderImage(BorderImagePart::Repeat)],
        "border-radius" => all(Longhand::BorderRadius),
        "border-top-left-radius" => vec![Longhand::BorderRadius(0)],
        "border-top-right-radius" => vec![Longhand::BorderRadius(1)],
        "border-bottom-right-radius" => vec![Longhand::BorderRadius(2)],
        "border-bottom-left-radius" => vec![Longhand::BorderRadius(3)],
        _ if let Some(indices) = corners::side_radii(name) => {
            indices.iter().copied().map(Longhand::BorderRadius).collect()
        }
        _ if name.starts_with("corner-") => {
            if let Some(indices) = corners::shape_indices(name) {
                indices.iter().copied().map(Longhand::CornerShape).collect()
            } else {
                let at = corners::PHYSICAL.iter().position(|&corner| corner == name)?;
                vec![Longhand::CornerShape(at as u8)]
            }
        }
        "overflow" => vec![Longhand::OverflowX, Longhand::OverflowY],
        "overflow-clip-margin" => vec![Longhand::OverflowClipMargin],
        "overflow-x" | "overflow-inline" => vec![Longhand::OverflowX],
        "overflow-y" | "overflow-block" => vec![Longhand::OverflowY],
        "text-overflow" => vec![Longhand::TextOverflow],
        "link-parameters" => vec![Longhand::LinkParameters],
        "visibility" => vec![Longhand::Visibility],
        "width" => vec![Longhand::Width],
        "height" => vec![Longhand::Height],
        "min-width" => vec![Longhand::MinWidth],
        "min-height" => vec![Longhand::MinHeight],
        "max-width" => vec![Longhand::MaxWidth],
        "max-height" => vec![Longhand::MaxHeight],
        "aspect-ratio" => vec![Longhand::AspectRatio],
        "box-sizing" => vec![Longhand::BoxSizing],
        "flex-direction" => vec![Longhand::FlexDirection],
        "flex-wrap" => vec![Longhand::FlexWrap],
        "flex-line-count" => vec![Longhand::FlexLineCount],
        "flex-grow" => vec![Longhand::FlexGrow],
        "flex-shrink" => vec![Longhand::FlexShrink],
        "flex-basis" => vec![Longhand::FlexBasis],
        "justify-content" => vec![Longhand::JustifyContent],
        "align-content" => vec![Longhand::AlignContent],
        "align-items" => vec![Longhand::AlignItems],
        "align-self" => vec![Longhand::AlignSelf],
        "row-gap" | "grid-row-gap" => vec![Longhand::RowGap],
        "column-gap" | "grid-column-gap" | "-webkit-column-gap" => vec![Longhand::ColumnGap],
        "order" => vec![Longhand::Order],
        "reading-flow" => vec![Longhand::ReadingFlow],
        "scroll-marker-group" => vec![Longhand::ScrollMarkerGroup],
        "reading-order" => vec![Longhand::ReadingOrder],
        "justify-items" => vec![Longhand::JustifyItems],
        "justify-self" => vec![Longhand::JustifySelf],
        "place-content" => vec![Longhand::AlignContent, Longhand::JustifyContent],
        "place-items" => vec![Longhand::AlignItems, Longhand::JustifyItems],
        "place-self" => vec![Longhand::AlignSelf, Longhand::JustifySelf],
        "grid-template-columns" => vec![Longhand::GridTemplateColumns],
        "grid-template-rows" => vec![Longhand::GridTemplateRows],
        "grid-template-areas" => vec![Longhand::GridTemplateAreas],
        "grid-auto-columns" => vec![Longhand::GridAutoColumns],
        "grid-auto-rows" => vec![Longhand::GridAutoRows],
        "grid-auto-flow" => vec![Longhand::GridAutoFlow],
        "grid-lanes-direction" => vec![Longhand::GridLanesDirection],
        "grid-lanes-pack" => vec![Longhand::GridLanesPack],
        "fit-tolerance" => vec![Longhand::FitTolerance],
        "grid-row-start" => vec![Longhand::GridLine(0)],
        "grid-row-end" => vec![Longhand::GridLine(1)],
        "grid-column-start" => vec![Longhand::GridLine(2)],
        "grid-column-end" => vec![Longhand::GridLine(3)],
        "grid-row" => vec![Longhand::GridLine(0), Longhand::GridLine(1)],
        "grid-column" => vec![Longhand::GridLine(2), Longhand::GridLine(3)],
        "grid-area" => [0, 2, 1, 3].map(Longhand::GridLine).to_vec(),
        "grid-template" => GRID_TEMPLATE.to_vec(),
        "grid" => GRID_TEMPLATE.into_iter().chain(GRID_AUTO).collect(),
        "position" => vec![Longhand::Position],
        "clip" => vec![Longhand::Clip],
        "z-index" => vec![Longhand::ZIndex],
        "zoom" => vec![Longhand::Zoom],
        "opacity" => vec![Longhand::Opacity],
        "box-shadow" => vec![Longhand::BoxShadow],
        "text-shadow" => vec![Longhand::TextShadow],
        "column-count" | "-webkit-column-count" => vec![Longhand::ColumnCount],
        "column-width" | "-webkit-column-width" => vec![Longhand::ColumnWidth],
        "column-height" => vec![Longhand::ColumnHeight],
        "column-wrap" => vec![Longhand::ColumnWrap],
        "column-fill" | "-webkit-column-fill" => vec![Longhand::ColumnFill],
        "box-decoration-break" | "-webkit-box-decoration-break" => vec![Longhand::DecorationBreak],
        "column-span" | "-webkit-column-span" => vec![Longhand::ColumnSpan],
        "row-rule-width" => vec![Longhand::RowRuleWidth],
        "row-rule-color" => vec![Longhand::RowRuleColor],
        "row-rule-style" => vec![Longhand::RowRuleStyle],
        "row-rule" => vec![Longhand::RowRuleWidth, Longhand::RowRuleStyle, Longhand::RowRuleColor],
        "rule" => vec![
            Longhand::ColumnRuleWidth,
            Longhand::ColumnRuleStyle,
            Longhand::ColumnRuleColor,
            Longhand::RowRuleWidth,
            Longhand::RowRuleStyle,
            Longhand::RowRuleColor,
        ],
        "rule-width" => vec![Longhand::ColumnRuleWidth, Longhand::RowRuleWidth],
        "rule-style" => vec![Longhand::ColumnRuleStyle, Longhand::RowRuleStyle],
        "rule-color" => vec![Longhand::ColumnRuleColor, Longhand::RowRuleColor],
        "rule-break" => vec![Longhand::ColumnRuleBreak, Longhand::RowRuleBreak],
        "column-rule-break" => vec![Longhand::ColumnRuleBreak],
        "row-rule-break" => vec![Longhand::RowRuleBreak],
        "rule-visibility-items" => vec![Longhand::ColumnRuleVisibility, Longhand::RowRuleVisibility],
        "column-rule-visibility-items" => vec![Longhand::ColumnRuleVisibility],
        "row-rule-visibility-items" => vec![Longhand::RowRuleVisibility],
        "rule-overlap" => vec![Longhand::RuleOverlap],
        "column-rule-width" | "-webkit-column-rule-width" => vec![Longhand::ColumnRuleWidth],
        "column-rule-style" | "-webkit-column-rule-style" => vec![Longhand::ColumnRuleStyle],
        "column-rule-color" | "-webkit-column-rule-color" => vec![Longhand::ColumnRuleColor],
        "column-rule" | "-webkit-column-rule" => {
            vec![Longhand::ColumnRuleWidth, Longhand::ColumnRuleStyle, Longhand::ColumnRuleColor]
        }
        "columns" | "-webkit-columns" => {
            vec![Longhand::ColumnWidth, Longhand::ColumnCount, Longhand::ColumnHeight]
        }
        "break-before" | "page-break-before" | "-webkit-column-break-before" => vec![Longhand::BreakBefore],
        "break-after" | "page-break-after" | "-webkit-column-break-after" => vec![Longhand::BreakAfter],
        "break-inside" | "page-break-inside" | "-webkit-column-break-inside" => vec![Longhand::BreakInside],
        "page" => vec![Longhand::Page],
        "orphans" => vec![Longhand::Orphans],
        "widows" => vec![Longhand::Widows],
        "outline" => vec![Longhand::OutlineWidth, Longhand::OutlineStyle, Longhand::OutlineColor],
        "outline-width" => vec![Longhand::OutlineWidth],
        "outline-style" => vec![Longhand::OutlineStyle],
        "outline-color" => vec![Longhand::OutlineColor],
        "outline-offset" => vec![Longhand::OutlineOffset],
        "transform" | "-webkit-transform" => vec![Longhand::Transform],
        "transform-origin" | "-webkit-transform-origin" => vec![Longhand::TransformOrigin],
        "translate" => vec![Longhand::Translate],
        "rotate" => vec![Longhand::Rotate],
        "scale" => vec![Longhand::Scale],
        "backface-visibility" | "-webkit-backface-visibility" => vec![Longhand::BackfaceVisibility],
        "isolation" => vec![Longhand::Isolation],
        "line-clamp" | "-webkit-line-clamp" => {
            vec![Longhand::MaxLines, Longhand::BlockEllipsis, Longhand::Continue]
        }
        "filter" | "-webkit-filter" => vec![Longhand::Filter],
        "backdrop-filter" | "-webkit-backdrop-filter" => vec![Longhand::BackdropFilter],
        "mix-blend-mode" => vec![Longhand::MixBlendMode],
        "background-blend-mode" => vec![Longhand::Background(LayerPart::Blend)],
        "max-lines" => vec![Longhand::MaxLines],
        "block-ellipsis" => vec![Longhand::BlockEllipsis],
        "continue" => vec![Longhand::Continue],
        "-webkit-box-orient" => vec![Longhand::BoxOrient],
        "-webkit-box-align" => vec![Longhand::BoxAlign],
        "-webkit-box-pack" => vec![Longhand::BoxPack],
        "-webkit-box-direction" => vec![Longhand::BoxDirection],
        "-webkit-box-flex" => vec![Longhand::BoxFlex],
        "-webkit-box-ordinal-group" => vec![Longhand::BoxGroup],
        "clip-path" | "-webkit-clip-path" => vec![Longhand::ClipPath],
        "shape-outside" | "-webkit-shape-outside" => vec![Longhand::ShapeOutside],
        "shape-image-threshold" | "-webkit-shape-image-threshold" => vec![Longhand::ShapeImageThreshold],
        "shape-margin" | "-webkit-shape-margin" => vec![Longhand::ShapeMargin],
        "contain" => vec![Longhand::Contain],
        "content-visibility" => vec![Longhand::ContentVisibility],
        "container" => vec![Longhand::ContainerName, Longhand::ContainerType],
        "container-name" => vec![Longhand::ContainerName],
        "container-type" => vec![Longhand::ContainerType],
        "contain-intrinsic-size" => vec![Longhand::ContainIntrinsicWidth, Longhand::ContainIntrinsicHeight],
        "contain-intrinsic-width" | "contain-intrinsic-inline-size" => vec![Longhand::ContainIntrinsicWidth],
        "contain-intrinsic-height" | "contain-intrinsic-block-size" => vec![Longhand::ContainIntrinsicHeight],
        "will-change" => vec![Longhand::WillChange],
        "animation" => MotionPart::ANIMATION.map(Longhand::Motion).to_vec(),
        "transition" => MotionPart::TRANSITION.map(Longhand::Motion).to_vec(),
        "animation-range" => MotionPart::RANGE.map(Longhand::Motion).to_vec(),
        "scroll-timeline" => MotionPart::SCROLL_TIMELINE.map(Longhand::Motion).to_vec(),
        "view-timeline" => MotionPart::VIEW_TIMELINE.map(Longhand::Motion).to_vec(),
        _ if let Some(part) = MotionPart::from_name(name) => vec![Longhand::Motion(part)],
        "pointer-events" => vec![Longhand::PointerEvents],
        "touch-action" => vec![Longhand::TouchAction],
        "resize" => vec![Longhand::Resize],
        "interactivity" => vec![Longhand::Interactivity],
        "user-select" | "-webkit-user-select" => vec![Longhand::UserSelect],
        "color-scheme" => vec![Longhand::ColorScheme],
        "forced-color-adjust" => vec![Longhand::ForcedColorAdjust],
        "appearance" | "-webkit-appearance" | "-moz-appearance" => vec![Longhand::Appearance],
        "field-sizing" => vec![Longhand::FieldSizing],
        "interpolate-size" => vec![Longhand::InterpolateSize],
        "cursor" => vec![Longhand::Cursor],
        "float" => vec![Longhand::Float],
        "clear" => vec![Longhand::Clear],
        "text-indent" => vec![Longhand::TextIndent],
        "flex" => vec![Longhand::FlexGrow, Longhand::FlexShrink, Longhand::FlexBasis],
        "flex-flow" => vec![Longhand::FlexDirection, Longhand::FlexWrap],
        "gap" | "grid-gap" => vec![Longhand::RowGap, Longhand::ColumnGap],
        "margin" => all(Longhand::Margin),
        "padding" => all(Longhand::Padding),
        "border-width" => all(Longhand::BorderWidth),
        "border-style" => all(Longhand::BorderStyle),
        "border-color" => all(Longhand::BorderColor),
        "border" => (0..4).flat_map(line).chain([Longhand::BorderImage(BorderImagePart::All)]).collect(),
        "inset" => all(Longhand::Inset),
        "inset-inline" => inline(Longhand::Inset),
        "inset-block" => block(Longhand::Inset),
        "margin-inline" => inline(Longhand::Margin),
        "margin-block" => block(Longhand::Margin),
        "padding-inline" => inline(Longhand::Padding),
        "padding-block" => block(Longhand::Padding),
        "border-inline" => [3, 1].into_iter().flat_map(line).collect(),
        "border-block" => [0, 2].into_iter().flat_map(line).collect(),
        "border-inline-width" => inline(Longhand::BorderWidth),
        "border-block-width" => block(Longhand::BorderWidth),
        "border-inline-style" => inline(Longhand::BorderStyle),
        "border-block-style" => block(Longhand::BorderStyle),
        "border-inline-color" => inline(Longhand::BorderColor),
        "border-block-color" => block(Longhand::BorderColor),
        "top" => vec![Longhand::Inset(0)],
        "right" => vec![Longhand::Inset(1)],
        "bottom" => vec![Longhand::Inset(2)],
        "left" => vec![Longhand::Inset(3)],
        "marker" => SvgProperty::MARKERS.map(Longhand::Svg).to_vec(),
        "-webkit-text-stroke" => {
            vec![Longhand::Svg(SvgProperty::TextStrokeWidth), Longhand::Svg(SvgProperty::TextStrokeColor)]
        }
        _ if let Some(property) = SvgProperty::from_name(name) => vec![Longhand::Svg(property)],
        _ if let Some(parts) = scroll::longhands(name) => parts.into_iter().map(Longhand::Scroll).collect(),
        _ => {
            let (group, rest) = name.split_once('-')?;
            let (side, detail) = rest.split_once('-').unwrap_or((rest, ""));
            let side = SIDES.iter().position(|s| *s == side)? as u8;
            match (group, detail) {
                ("margin", "") => vec![Longhand::Margin(side)],
                ("padding", "") => vec![Longhand::Padding(side)],
                ("border", "") => line(side),
                ("border", "width") => vec![Longhand::BorderWidth(side)],
                ("border", "style") => vec![Longhand::BorderStyle(side)],
                ("border", "color") => vec![Longhand::BorderColor(side)],
                _ => return None,
            }
        }
    })
}

type Parsed = Option<Vec<(Longhand, Value)>>;

/// Parses a value that must use up the whole declaration.
pub(super) fn single(mut cursor: Cursor, property: Longhand) -> Option<Value> {
    let value = match property {
        Longhand::RuleInset(_) => columns::gaps::inset(&mut cursor)?,
        Longhand::Display => display(cursor)?,
        Longhand::FontFamily => return font_family(cursor),
        Longhand::FontFeatures(FeatureGroup::Alternates) => {
            Value::FontAlternates(font::alternates(&mut cursor)?)
        }
        Longhand::FontFeatures(group) => font::features(&mut cursor, group).map(Value::FontSettings)?,
        Longhand::FontLanguage => Value::FontLanguage(font::language_override(&mut cursor)?),
        Longhand::FontSizeAdjust => Value::FontSizeAdjust(font::size_adjust(&mut cursor)?),
        Longhand::FontPalette => Value::FontPalette(font::palette(&mut cursor)?),
        Longhand::FontStretch => Value::FontStretch(font::stretch(&mut cursor)?),
        Longhand::FontVariations => font::variations(&mut cursor).map(Value::FontSettings)?,
        Longhand::FontSmoothing => {
            let smoothing = |name, smoothing| (name, Value::FontSmoothing(smoothing));
            let all = [
                smoothing("auto", Smoothing::Auto),
                smoothing("none", Smoothing::None),
                smoothing("antialiased", Smoothing::Antialiased),
                smoothing("subpixel-antialiased", Smoothing::Subpixel),
            ];
            keyword(&mut cursor, &all)?
        }
        Longhand::FontSynthesis(_) | Longhand::FontOpticalSizing => {
            keyword(&mut cursor, &[("auto", true), ("none", false)]).map(Value::Flag)?
        }
        Longhand::DecorationLine => decoration::lines(&mut cursor)?,
        Longhand::DecorationStyle => decoration::style(&mut cursor)?,
        Longhand::DecorationColor | Longhand::EmphasisColor => color(&mut cursor)?,
        Longhand::Ruby(part) => Value::Ruby(ruby::setting(&mut cursor, part)?),
        Longhand::EmphasisStyle => Value::EmphasisStyle(emphasis::style(&mut cursor)?),
        Longhand::EmphasisPosition => Value::EmphasisPosition(emphasis::position(&mut cursor)?),
        Longhand::DecorationThickness => decoration::thickness(&mut cursor)?,
        // Fonts say nothing about this one.
        Longhand::UnderlineOffset => {
            decoration::thickness(&mut cursor).filter(|value| !matches!(value, Value::FromFont))?
        }
        Longhand::DecorationInset => decoration::inset(&mut cursor)?,
        Longhand::UnderlinePosition => return decoration::underline_position(&mut cursor),
        Longhand::SkipInk => {
            keyword(&mut cursor, &[("auto", true), ("all", true), ("none", false)]).map(Value::Flag)?
        }
        Longhand::Content => return content::content(cursor).map(Value::Content),
        Longhand::Quotes => return content::quotes(cursor).map(Value::Quotes),
        Longhand::CounterReset => return content::counter_resets(cursor).map(Value::CounterResets),
        Longhand::ViewTransitionName => return content::view_names(cursor, false).map(Value::ViewNames),
        Longhand::ViewTransitionClass => return content::view_names(cursor, true).map(Value::ViewNames),
        Longhand::CounterSet => return content::counter_changes(cursor, 0).map(Value::Counters),
        Longhand::CounterIncrement => return content::counter_changes(cursor, 1).map(Value::Counters),
        Longhand::Color | Longhand::BackgroundColor | Longhand::BorderColor(_) => exact_color(&mut cursor)?,
        Longhand::Background(part) => return background::longhand(cursor, part, false),
        Longhand::Mask(part) => return background::longhand(cursor, part, true),
        Longhand::Motion(part) => return motion::longhand(cursor, part),
        Longhand::ObjectFit => {
            let fit = Value::ObjectFit;
            keyword(
                &mut cursor,
                &[
                    ("fill", fit(ObjectFit::Fill)),
                    ("contain", fit(ObjectFit::Contain)),
                    ("cover", fit(ObjectFit::Cover)),
                    ("none", fit(ObjectFit::None)),
                    ("scale-down", fit(ObjectFit::ScaleDown)),
                ],
            )?
        }
        Longhand::Anchor(part) => anchor::longhand(&mut cursor, part)?,
        Longhand::BorderImage(part) => border_image::longhand(&mut cursor, part)?,
        Longhand::ObjectPosition | Longhand::PerspectiveOrigin => {
            Value::Point(image::position(&mut cursor)?.into())
        }
        Longhand::OffsetAnchor | Longhand::OffsetPosition => {
            // Only offset-position admits `normal`, its initial value.
            let words = [("auto", Value::Auto), ("normal", Value::Initial)];
            let count = if property == Longhand::OffsetAnchor { 1 } else { 2 };
            keyword(&mut cursor, &words[..count])
                .or_else(|| image::position(&mut cursor).map(|at| Value::Point(at.into())))?
        }
        Longhand::OffsetDistance => Value::Length(length(&mut cursor)?),
        Longhand::OffsetPath => Value::Route(route::route(&mut cursor)?.map(Rc::new)),
        Longhand::OffsetRotate => Value::Facing(route::facing(&mut cursor)?),
        Longhand::BoxShadow => return background::shadows(cursor, false).map(Value::Shadows),
        Longhand::TextShadow => return background::shadows(cursor, true).map(Value::Shadows),
        Longhand::OutlineColor => {
            keyword(&mut cursor, &[("auto", Value::CurrentColor)]).or_else(|| color(&mut cursor))?
        }
        Longhand::OutlineWidth | Longhand::ColumnRuleWidth | Longhand::RowRuleWidth => {
            border_width(&mut cursor)?
        }
        Longhand::ColumnRuleStyle | Longhand::RowRuleStyle => border_style(&mut cursor)?,
        Longhand::ColumnRuleColor | Longhand::RowRuleColor => columns::gaps::color(&mut cursor)?,
        Longhand::ColumnRuleBreak | Longhand::RowRuleBreak => {
            keyword(&mut cursor, &["normal", "none", "intersection"].map(|s| (s, Value::RuleKeyword(s))))?
        }
        Longhand::ColumnRuleVisibility | Longhand::RowRuleVisibility => {
            keyword(&mut cursor, &["normal", "all", "around", "between"].map(|s| (s, Value::RuleKeyword(s))))?
        }
        Longhand::RuleOverlap => keyword(
            &mut cursor,
            &[("column-over-row", Value::Flag(true)), ("row-over-column", Value::Flag(false))],
        )?,
        Longhand::ColumnCount
        | Longhand::ColumnWidth
        | Longhand::ColumnHeight
        | Longhand::ColumnWrap
        | Longhand::ColumnFill
        | Longhand::ColumnSpan
        | Longhand::DecorationBreak
        | Longhand::BreakBefore
        | Longhand::BreakAfter
        | Longhand::BreakInside
        | Longhand::Page
        | Longhand::FlexLineCount
        | Longhand::Orphans
        | Longhand::Widows => columns::parse(&mut cursor, property)?,
        Longhand::OutlineStyle => outline_style(&mut cursor)?,
        Longhand::OutlineOffset => fixed_length(&mut cursor).map(Value::Length)?,
        Longhand::Transform => return transform::transforms(cursor).map(|t| Value::Transforms(t.into())),
        Longhand::TransformOrigin => {
            return transform::origin(cursor).map(|at| Value::TransformOrigin(at.into()));
        }
        Longhand::Translate => {
            return transform::translate(cursor).map(|t| Value::Transform(t.map(Rc::new)));
        }
        Longhand::Rotate => return transform::rotate(cursor).map(|t| Value::Transform(t.map(Rc::new))),
        Longhand::Scale => return transform::scale(cursor).map(|t| Value::Transform(t.map(Rc::new))),
        Longhand::Perspective => {
            let none = keyword(&mut cursor, &[("none", Value::Auto)]);
            let length = |cursor: &mut Cursor| {
                non_negative_length(cursor).filter(|length| !scroll::has_percentage(length))
            };
            none.or_else(|| length(&mut cursor).map(Value::Length))?
        }
        Longhand::TransformStyle => {
            keyword(&mut cursor, &[("flat", Value::Flag(false)), ("preserve-3d", Value::Flag(true))])?
        }
        Longhand::BackfaceVisibility => {
            keyword(&mut cursor, &[("visible", Value::Flag(true)), ("hidden", Value::Flag(false))])?
        }
        Longhand::Isolation => {
            keyword(&mut cursor, &[("auto", Value::Flag(false)), ("isolate", Value::Flag(true))])?
        }
        Longhand::WillChange => return will_change(cursor),
        Longhand::Scroll(part) => scroll::single(&mut cursor, part)?,
        Longhand::ClipPath => return shape::clip_path(cursor).map(|clip| Value::ClipPath(clip.map(Rc::new))),
        Longhand::ObjectViewBox => {
            return shape::object_view_box(cursor).map(|shape| Value::ClipPath(shape.map(Rc::new)));
        }
        Longhand::ShapeOutside => {
            let mut ahead = cursor;
            return match image::image(&mut ahead).filter(|image| *image != Image::None) {
                Some(image) => ahead.is_empty().then_some(Value::FlowPicture(image)),
                None => shape::shape_outside(cursor).map(|shape| Value::ClipPath(shape.map(Rc::new))),
            };
        }
        Longhand::ShapeImageThreshold => Value::Number(calc::share(&mut cursor)?),
        Longhand::ShapeMargin => non_negative_length(&mut cursor).map(Value::Length)?,
        Longhand::Contain => return contain::contain(cursor),
        Longhand::Filter | Longhand::BackdropFilter => {
            return filter::filters(cursor).map(|list| Value::Filters(list.into()));
        }
        Longhand::MixBlendMode => filter::blend_mode(&mut cursor).map(Value::BlendMode)?,
        Longhand::MaxLines => clamp::max_lines(&mut cursor)?,
        Longhand::BlockEllipsis => clamp::block_ellipsis(&mut cursor)?,
        Longhand::Continue => clamp::continues(&mut cursor)?,
        Longhand::BoxAlign | Longhand::BoxPack => {
            let is_align = property == Longhand::BoxAlign;
            let place = match keyword(
                &mut cursor,
                &[
                    ("start", Place::FlexStart),
                    ("center", Place::Center),
                    ("end", Place::FlexEnd),
                    ("stretch", Place::Stretch),
                    ("baseline", Place::Baseline),
                    ("justify", Place::SpaceBetween),
                ],
            )? {
                Place::Stretch | Place::Baseline if !is_align => return None,
                Place::SpaceBetween if is_align => return None,
                place => place,
            };
            Value::Align(Alignment::plain(place))
        }
        Longhand::BoxDirection => {
            keyword(&mut cursor, &[("normal", Value::Flag(false)), ("reverse", Value::Flag(true))])?
        }
        Longhand::BoxFlex => non_negative_number(&mut cursor).map(Value::Number)?,
        Longhand::BoxGroup => {
            integer(&mut cursor).filter(|group| matches!(group, Value::Number(n) if *n >= 1.0))?
        }
        Longhand::BoxOrient => keyword(
            &mut cursor,
            &[
                ("horizontal", Value::Flag(false)),
                ("inline-axis", Value::Flag(false)),
                ("vertical", Value::Flag(true)),
                ("block-axis", Value::Flag(true)),
            ],
        )?,
        Longhand::ContentVisibility => contain::content_visibility(&mut cursor)?,
        Longhand::ContainerType => container::container_type(&mut cursor)?,
        Longhand::ContainerName => container::container_name(&mut cursor)?,
        Longhand::ContainIntrinsicWidth | Longhand::ContainIntrinsicHeight => {
            contain::intrinsic_size(&mut cursor)?
        }
        Longhand::FontSize => font_size(&mut cursor)?,
        Longhand::FontWeight => font_weight(&mut cursor)?,
        Longhand::FontStyle => font_style(&mut cursor)?,
        Longhand::LineHeight => line_height(&mut cursor)?,
        Longhand::Margin(_) | Longhand::Inset(_) => length_or_auto(&mut cursor)?,
        Longhand::Custom | Longhand::Named(_) | Longhand::All => return None,
        Longhand::Svg(property) => return svg::value(cursor, property).map(Value::Svg),
        Longhand::Position => position(&mut cursor)?,
        Longhand::ZIndex => {
            keyword(&mut cursor, &[("auto", Value::Auto)]).or_else(|| integer(&mut cursor))?
        }
        Longhand::Zoom => zoom(&mut cursor)?,
        Longhand::Clip => keyword(&mut cursor, &[("auto", Value::Auto)]).or_else(|| clip(&mut cursor))?,
        Longhand::Opacity => Value::Number(calc::share(&mut cursor)?),
        Longhand::ColorScheme => Value::ColorScheme(ColorScheme::parse(&mut cursor)?),
        Longhand::ForcedColorAdjust => {
            let values = ["auto", "none", "preserve-parent-color"].map(|s| (s, Value::RuleKeyword(s)));
            keyword(&mut cursor, &values)?
        }
        Longhand::PointerEvents => keyword(&mut cursor, &PointerEvents::NAMES).map(Value::PointerEvents)?,
        Longhand::TouchAction => Value::RuleKeyword(touch_action(&mut cursor)?),
        Longhand::Resize => {
            let words = ["none", "both", "horizontal", "vertical", "block", "inline"];
            Value::RuleKeyword(keyword(&mut cursor, &words.map(|word| (word, word)))?)
        }
        Longhand::Interactivity => Value::Flag(keyword(&mut cursor, &[("auto", false), ("inert", true)])?),
        Longhand::UserSelect => keyword(&mut cursor, &UserSelect::NAMES).map(Value::UserSelect)?,
        // Only whether controls look like the system's.
        Longhand::FieldSizing => flag(&mut cursor, "content", "fixed")?,
        Longhand::InterpolateSize => flag(&mut cursor, "allow-keywords", "numeric-only")?,
        Longhand::Appearance => {
            keyword(&mut cursor, &APPEARANCES.map(|name| (name, Value::Appearance(name))))?
        }
        Longhand::Cursor => mouse_cursor(&mut cursor)?,
        Longhand::Float => keyword(
            &mut cursor,
            &[
                ("none", Value::Float(Float::None)),
                ("left", Value::Float(Float::Left)),
                ("inline-start", Value::Float(Float::Left)),
                ("right", Value::Float(Float::Right)),
                ("inline-end", Value::Float(Float::Right)),
            ],
        )?,
        Longhand::Clear => clear(&mut cursor)?,
        Longhand::TextIndent => text_indent(&mut cursor)?,
        Longhand::Padding(_) => non_negative(&mut cursor)?,
        Longhand::BorderRadius(_) => {
            let horizontal = radius(&mut cursor)?;
            cursor.skip_whitespace();
            let vertical = if cursor.is_empty() { horizontal.clone() } else { radius(&mut cursor)? };
            Value::Radius(horizontal, vertical)
        }
        Longhand::CornerShape(_) => corner_shape(&mut cursor)?,
        Longhand::OverflowClipMargin => clip_margin(&mut cursor)?,
        Longhand::OverflowX | Longhand::OverflowY => overflow(&mut cursor)?,
        Longhand::LinkParameters => return link::link_parameters(cursor).map(Value::LinkParameters),
        Longhand::TextOverflow => {
            if let Some(Token::String(text)) = cursor.peek() {
                cursor.next();
                Value::OverflowMarker(text.as_str().into())
            } else {
                keyword(&mut cursor, &[("clip", Value::Flag(false)), ("ellipsis", Value::Flag(true))])?
            }
        }
        Longhand::Visibility => keyword(
            &mut cursor,
            &[("visible", Value::Flag(true)), ("hidden", Value::Flag(false)), ("collapse", Value::Auto)],
        )?,
        Longhand::BorderWidth(_) => border_width(&mut cursor)?,
        Longhand::BorderStyle(_) => border_style(&mut cursor)?,
        Longhand::Width | Longhand::Height | Longhand::MinWidth | Longhand::MinHeight => {
            if let Some(value) = non_negative(&mut cursor) {
                value
            } else if matches!(property, Longhand::MinWidth | Longhand::MinHeight)
                && let Some(value) = automatic_but_at_least(&mut cursor)
            {
                value
            } else {
                size_keyword(&mut cursor, "auto")?
            }
        }
        Longhand::MaxWidth | Longhand::MaxHeight => {
            if let Some(value) = non_negative(&mut cursor) {
                value
            } else {
                size_keyword(&mut cursor, "none")?
            }
        }
        Longhand::WhiteSpaceCollapse => keyword(
            &mut cursor,
            &[
                ("collapse", white_space(Spaces::Collapse, true)),
                ("discard", white_space(Spaces::Discard, true)),
                ("preserve-breaks", white_space(Spaces::PreserveBreaks, true)),
                ("preserve", white_space(Spaces::Preserve, true)),
                ("preserve-spaces", white_space(Spaces::PreserveSpaces, true)),
                ("break-spaces", white_space(Spaces::BreakSpaces, true)),
            ],
        )?,
        Longhand::WhiteSpaceTrim => white_space_trim(&mut cursor)?,
        Longhand::TextWrapMode => flag(&mut cursor, "wrap", "nowrap")?,
        Longhand::TextWrapStyle => keyword(
            &mut cursor,
            &[
                ("auto", Value::TextWrapStyle(TextWrapStyle::Auto)),
                ("balance", Value::TextWrapStyle(TextWrapStyle::Balance)),
                ("stable", Value::TextWrapStyle(TextWrapStyle::Stable)),
                ("pretty", Value::TextWrapStyle(TextWrapStyle::Pretty)),
                ("avoid-short-last-line", Value::TextWrapStyle(TextWrapStyle::AvoidShortLastLine)),
            ],
        )?,
        Longhand::LetterSpacing | Longhand::WordSpacing => match length(&mut cursor) {
            Some(length) => Value::Length(length),
            None => keyword(&mut cursor, &[("normal", Value::Length(Length::Px(0.0)))])?,
        },
        Longhand::AspectRatio => return aspect_ratio(cursor),
        Longhand::TextTransform => return text_transform(cursor),
        Longhand::TabSize => match non_negative_number(&mut cursor) {
            Some(number) => Value::Number(number),
            None => Value::Length(non_negative_from(&mut cursor, Length::without_percentages)?),
        },
        Longhand::OverflowWrap => {
            let wrap = Value::OverflowWrap;
            keyword(
                &mut cursor,
                &[
                    ("normal", wrap(OverflowWrap::Normal)),
                    ("break-word", wrap(OverflowWrap::BreakWord)),
                    ("anywhere", wrap(OverflowWrap::Anywhere)),
                ],
            )?
        }
        Longhand::WordBreak => {
            let word = Value::WordBreak;
            keyword(
                &mut cursor,
                &[
                    ("normal", word(WordBreak::Normal)),
                    ("break-all", word(WordBreak::BreakAll)),
                    ("keep-all", word(WordBreak::KeepAll)),
                    ("manual", word(WordBreak::Manual)),
                    ("break-word", word(WordBreak::BreakWord)),
                ],
            )?
        }
        Longhand::LineBreak => keyword(
            &mut cursor,
            &[
                ("anywhere", Value::LineBreak(LineBreak::Anywhere)),
                ("auto", Value::LineBreak(LineBreak::Auto)),
                ("loose", Value::LineBreak(LineBreak::Loose)),
                ("normal", Value::LineBreak(LineBreak::Normal)),
                ("strict", Value::LineBreak(LineBreak::Strict)),
            ],
        )?,
        Longhand::TextAutospace => text_autospace(&mut cursor)?,
        Longhand::HyphenateCharacter => match cursor.next()? {
            Token::String(text) => Value::ListStyle(ListStyle::Text(text.as_str().into())),
            Token::Ident(word) if word.eq_ignore_ascii_case("auto") => Value::Auto,
            _ => return None,
        },
        Longhand::TextJustify => keyword(&mut cursor, &Justify::NAMES).map(Value::Justify)?,
        // Words are only broken where the page has soft hyphens, which is what
        // `auto` comes to without a dictionary.
        Longhand::Hyphens => keyword(&mut cursor, &Hyphens::NAMES).map(Value::Hyphens)?,
        Longhand::Direction => {
            keyword(&mut cursor, &[("ltr", Value::Flag(false)), ("rtl", Value::Flag(true))])?
        }
        Longhand::WritingMode => keyword(
            &mut cursor,
            &[
                ("horizontal-tb", Value::WritingMode(WritingMode::HorizontalTb)),
                ("vertical-rl", Value::WritingMode(WritingMode::VerticalRl)),
                ("vertical-lr", Value::WritingMode(WritingMode::VerticalLr)),
                ("sideways-rl", Value::WritingMode(WritingMode::SidewaysRl)),
                ("sideways-lr", Value::WritingMode(WritingMode::SidewaysLr)),
                // From SVG 1.1.
                ("lr", Value::WritingMode(WritingMode::HorizontalTb)),
                ("lr-tb", Value::WritingMode(WritingMode::HorizontalTb)),
                ("rl", Value::WritingMode(WritingMode::HorizontalTb)),
                ("rl-tb", Value::WritingMode(WritingMode::HorizontalTb)),
                ("tb", Value::WritingMode(WritingMode::VerticalRl)),
                ("tb-rl", Value::WritingMode(WritingMode::VerticalRl)),
            ],
        )?,
        Longhand::TextOrientation => keyword(
            &mut cursor,
            &[
                ("mixed", Value::Orientation(Orientation::Mixed)),
                ("upright", Value::Orientation(Orientation::Upright)),
                ("sideways", Value::Orientation(Orientation::Sideways)),
                ("sideways-right", Value::Orientation(Orientation::Sideways)),
            ],
        )?,
        Longhand::TextCombine => {
            let words = [("none", Combine::None), ("all", Combine::All), ("digits", Combine::Digits(2))];
            let mut value = keyword(&mut cursor, &words)?;
            cursor.skip_whitespace();
            if matches!(value, Combine::Digits(_)) && !cursor.is_empty() {
                let most = number(&mut cursor)?;
                value = Combine::Digits([2, 3, 4].into_iter().find(|n| f32::from(*n) == most)?);
            }
            Value::Combine(value)
        }
        Longhand::UnicodeBidi => keyword(
            &mut cursor,
            &[
                ("normal", Value::UnicodeBidi(UnicodeBidi::Normal)),
                ("embed", Value::UnicodeBidi(UnicodeBidi::Embed)),
                ("isolate", Value::UnicodeBidi(UnicodeBidi::Isolate)),
                ("bidi-override", Value::UnicodeBidi(UnicodeBidi::Override)),
                ("isolate-override", Value::UnicodeBidi(UnicodeBidi::IsolateOverride)),
                ("plaintext", Value::UnicodeBidi(UnicodeBidi::Plaintext)),
                ("-webkit-isolate", Value::UnicodeBidi(UnicodeBidi::Isolate)),
                ("-webkit-isolate-override", Value::UnicodeBidi(UnicodeBidi::IsolateOverride)),
                ("-webkit-plaintext", Value::UnicodeBidi(UnicodeBidi::Plaintext)),
            ],
        )?,
        Longhand::TextAlignLast => keyword(
            &mut cursor,
            &[
                ("auto", Value::Auto),
                ("left", Value::TextAlign(TextAlign::Left)),
                ("start", Value::TextAlign(TextAlign::Start)),
                ("center", Value::TextAlign(TextAlign::Center)),
                ("right", Value::TextAlign(TextAlign::Right)),
                ("end", Value::TextAlign(TextAlign::End)),
                ("justify", Value::TextAlign(TextAlign::Justify)),
                ("match-parent", Value::Inherit),
            ],
        )?,
        Longhand::TextAlign => keyword(
            &mut cursor,
            &[
                ("left", Value::TextAlign(TextAlign::Left)),
                ("start", Value::TextAlign(TextAlign::Start)),
                ("justify", Value::TextAlign(TextAlign::Justify)),
                ("justify-all", Value::TextAlign(TextAlign::JustifyAll)),
                ("match-parent", Value::MatchParent),
                ("-webkit-match-parent", Value::MatchParent),
                // For headings of tables: the center, unless something around them says otherwise.
                ("-internal-center", Value::Auto),
                ("center", Value::TextAlign(TextAlign::Center)),
                ("-webkit-left", Value::TextAlign(TextAlign::BlocksLeft)),
                ("-webkit-center", Value::TextAlign(TextAlign::BlocksCenter)),
                ("-webkit-right", Value::TextAlign(TextAlign::BlocksRight)),
                ("right", Value::TextAlign(TextAlign::Right)),
                ("end", Value::TextAlign(TextAlign::End)),
            ],
        )?,
        Longhand::BaselineSource
        | Longhand::InitialLetter
        | Longhand::AlignmentBaseline
        | Longhand::BaselineShift
        | Longhand::TextBoxTrim
        | Longhand::TextBoxEdge
        | Longhand::MarginTrim => inline::parse(&mut cursor, property)?,
        Longhand::ListStyle => Value::ListStyle(list_style(&mut cursor)?),
        Longhand::ListInside => list_position(&mut cursor)?,
        Longhand::BorderCollapse => flag(&mut cursor, "collapse", "separate")?,
        Longhand::CaptionSide => flag(&mut cursor, "bottom", "top")?,
        Longhand::MathStyle | Longhand::MathShift => flag(&mut cursor, "compact", "normal")?,
        Longhand::MathDepth => math::depth(&mut cursor)?,
        Longhand::EmptyCells => flag(&mut cursor, "hide", "show")?,
        Longhand::TableLayout => flag(&mut cursor, "fixed", "auto")?,
        Longhand::BorderSpacing => border_spacing(&mut cursor)?,
        Longhand::ListImage => list_image(&mut cursor)?,
        Longhand::BoxSizing => keyword(
            &mut cursor,
            &[("border-box", Value::BorderBox(true)), ("content-box", Value::BorderBox(false))],
        )?,
        Longhand::FlexDirection => flex_direction(&mut cursor)?,
        Longhand::FlexWrap => flex_wrap(&mut cursor)?,
        Longhand::FlexGrow | Longhand::FlexShrink => non_negative_number(&mut cursor).map(Value::Number)?,
        Longhand::Order | Longhand::ReadingOrder => integer(&mut cursor)?,
        Longhand::ReadingFlow => Value::ReadingFlow(keyword(&mut cursor, super::ReadingFlow::NAMES)?),
        Longhand::ScrollMarkerGroup => {
            use super::{MarkerMode, ScrollMarkerGroup};
            let mut group = ScrollMarkerGroup::default();
            if keyword(&mut cursor, &[("none", ())]).is_none() {
                loop {
                    if let Some(after) = keyword(&mut cursor, &[("before", false), ("after", true)]) {
                        if group.after.replace(after).is_some() {
                            return None;
                        }
                    } else if group.mode == MarkerMode::Auto {
                        group.mode = keyword(
                            &mut cursor,
                            &[("links", MarkerMode::Links), ("tabs", MarkerMode::Tabs)],
                        )?;
                    } else {
                        return None;
                    }
                    cursor.skip_whitespace();
                    if cursor.is_empty() {
                        break;
                    }
                }
            }
            Value::ScrollMarkerGroup(group)
        }
        Longhand::FlexBasis => flex_basis(&mut cursor)?,
        Longhand::RowGap | Longhand::ColumnGap => gap_length(&mut cursor)?,
        Longhand::FitTolerance => {
            keyword(&mut cursor, &[("infinite", Value::Infinite)]).or_else(|| gap_length(&mut cursor))?
        }
        Longhand::JustifyContent
        | Longhand::AlignContent
        | Longhand::AlignItems
        | Longhand::JustifyItems
        | Longhand::AlignSelf
        | Longhand::JustifySelf => Value::Align(alignment(&mut cursor, property)?),
        Longhand::GridTemplateColumns | Longhand::GridTemplateRows => {
            Value::GridTemplate(grid::template(&mut cursor)?.into())
        }
        Longhand::GridTemplateAreas => Value::GridAreas(grid::areas(&mut cursor)?.into()),
        Longhand::GridAutoColumns | Longhand::GridAutoRows => {
            Value::GridTracks(grid::auto_tracks(&mut cursor)?.into())
        }
        Longhand::GridAutoFlow => {
            let (by_column, dense) = grid::flow(&mut cursor)?;
            Value::GridFlow { by_column, dense }
        }
        Longhand::GridLanesDirection => Value::LaneDirection(grid::LaneDirection::parse(&mut cursor)?),
        Longhand::GridLanesPack => Value::Flag(keyword(&mut cursor, &[("normal", false), ("dense", true)])?),
        Longhand::GridLine(_) => Value::GridLine(grid::grid_line(&mut cursor)?),
    };
    if property != Longhand::Display {
        cursor.skip_whitespace();
        if !cursor.is_empty() {
            return None;
        }
    }
    Some(value)
}

/// `calc-size(auto, max(size, …))` for a least size, the only kind of
/// `calc-size()` there is so far:
/// <https://drafts.csswg.org/css-values-5/#calc-size>
fn automatic_but_at_least(cursor: &mut Cursor) -> Option<Value> {
    /// What comes after the first argument of a function, and a comma.
    fn function<'a>(cursor: &mut Cursor<'a>, wanted: &str, first: &str) -> Option<Cursor<'a>> {
        let Some(Token::Function(name)) = cursor.next() else { return None };
        let mut inside = cursor.block(&Token::CloseParen);
        inside.trim();
        let is_first = matches!(inside.next(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case(first));
        inside.skip_whitespace();
        let is_known = name.eq_ignore_ascii_case(wanted) && is_first;
        (is_known && matches!(inside.next(), Some(Token::Comma))).then(|| {
            inside.skip_whitespace();
            inside
        })
    }
    let mut ahead = *cursor;
    let mut calculation = function(&mut ahead, "calc-size", "auto")?;
    let mut sizes = function(&mut calculation, "max", "size")?;
    calculation.skip_whitespace();
    if !calculation.is_empty() {
        return None;
    }
    let mut lengths = Vec::new();
    loop {
        lengths.push(length(&mut sizes)?);
        sizes.skip_whitespace();
        match sizes.next() {
            None => break,
            Some(Token::Comma) => {
                sizes.skip_whitespace();
            }
            Some(_) => return None,
        }
    }
    *cursor = ahead;
    Some(Value::AutoAtLeast(lengths.into()))
}

/// `none` is what the property calls having no size of its own.
fn size_keyword(cursor: &mut Cursor, none: &str) -> Option<Value> {
    let mut ahead = *cursor;
    if let Some(Token::Function(name)) = ahead.next()
        && name.eq_ignore_ascii_case("fit-content")
    {
        let mut argument = ahead.block(&Token::CloseParen);
        argument.trim();
        let limit = non_negative_length(&mut argument)?;
        if !argument.is_empty() {
            return None;
        }
        *cursor = ahead;
        return Some(Value::FitContentLimit(limit));
    }
    keyword(
        cursor,
        &[
            (none, Value::Auto),
            ("min-content", Value::MinContent),
            ("max-content", Value::MaxContent),
            ("fit-content", Value::FitContent),
            ("stretch", Value::Stretch),
            ("-webkit-fill-available", Value::Stretch),
            ("-moz-available", Value::Stretch),
            ("-webkit-fit-content", Value::FitContent),
            ("-webkit-min-content", Value::MinContent),
            ("-webkit-max-content", Value::MaxContent),
            ("-moz-fit-content", Value::FitContent),
        ],
    )
}

pub(crate) fn integer(cursor: &mut Cursor) -> Option<Value> {
    // A calculation in an integer context rounds to nearest, ties toward
    // positive infinity. A literal must already be integral.
    let plain = matches!(cursor.peek(), Some(Token::Number(_)));
    let n = number(cursor)?;
    if n.fract() == 0.0 {
        return Some(Value::Number(n));
    }
    (!plain).then(|| Value::Number((n + 0.5).floor()))
}

fn position(cursor: &mut Cursor) -> Option<Value> {
    let position = Value::Position;
    keyword(
        cursor,
        &[
            ("static", position(Position::Static)),
            ("relative", position(Position::Relative)),
            ("absolute", position(Position::Absolute)),
            ("fixed", position(Position::Fixed)),
            ("sticky", position(Position::Sticky)),
            ("-webkit-sticky", position(Position::Sticky)),
        ],
    )
}

/// `rect()`, with commas between all edges or none.
fn clip(cursor: &mut Cursor) -> Option<Value> {
    let Some(Token::Function(name)) = cursor.next() else { return None };
    if !name.eq_ignore_ascii_case("rect") {
        return None;
    }
    let mut inner = cursor.block(&Token::CloseParen);
    let mut edges = [const { None }; 4];
    let mut commas = 0;
    for (index, edge) in edges.iter_mut().enumerate() {
        inner.skip_whitespace();
        if index > 0 && inner.eat(&Token::Comma) {
            commas += 1;
            inner.skip_whitespace();
        }
        *edge = match length_or_auto(&mut inner)? {
            Value::Length(Length::Percent(_)) => return None,
            Value::Length(length) => Some(length),
            _ => None,
        };
    }
    inner.skip_whitespace();
    (inner.is_empty() && matches!(commas, 0 | 3)).then(|| Value::Clip(edges.into()))
}

fn clear(cursor: &mut Cursor) -> Option<Value> {
    let clear = |left, right| Value::Clear(Clear { left, right });
    keyword(
        cursor,
        &[
            ("none", clear(false, false)),
            ("left", clear(true, false)),
            ("inline-start", clear(true, false)),
            ("right", clear(false, true)),
            ("inline-end", clear(false, true)),
            ("both", clear(true, true)),
        ],
    )
}

pub(super) fn keyword<T: Clone>(cursor: &mut Cursor, options: &[(&str, T)]) -> Option<T> {
    let Some(Token::Ident(word)) = cursor.peek() else { return None };
    let (_, value) = options.iter().find(|(k, _)| k.eq_ignore_ascii_case(word))?;
    cursor.next();
    Some(value.clone())
}

/// One to four values, expanded to the four sides.
fn sides(
    mut cursor: Cursor,
    property: fn(u8) -> Longhand,
    parse: fn(&mut Cursor) -> Option<Value>,
) -> Parsed {
    let mut values = Vec::new();
    while !cursor.is_empty() {
        values.push(parse(&mut cursor)?);
        cursor.skip_whitespace();
    }
    let values = four_sides(&values)?;
    Some((0..4).map(property).zip(values).collect())
}

/// Repeats one to four values for the sides they leave out.
pub(super) fn four_sides<T: Clone>(values: &[T]) -> Option<Vec<T>> {
    let order = match values.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    Some(order.map(|index| values[index].clone()).to_vec())
}

/// One value for both sides, or one for each. `targets` has the start first.
fn start_and_end(
    mut cursor: Cursor,
    targets: &[Longhand],
    parse: fn(&mut Cursor) -> Option<Value>,
) -> Parsed {
    let start = parse(&mut cursor)?;
    cursor.skip_whitespace();
    let end = if cursor.is_empty() { start.clone() } else { parse(&mut cursor)? };
    cursor.is_empty().then(|| targets.iter().copied().zip([start, end]).collect())
}

pub(super) fn length(cursor: &mut Cursor) -> Option<Length> {
    simple_length(cursor).or_else(|| calc::parse_length(cursor))
}

/// A length or percentage that is not a math function.
pub(super) fn simple_length(cursor: &mut Cursor) -> Option<Length> {
    let length = match cursor.peek()? {
        Token::Number(n) if *n == 0.0 => Length::Px(0.0),
        Token::Percentage(p) => Length::Percent(*p),
        Token::Dimension(n, unit) => match unit.as_str() {
            "px" => Length::Px(*n),
            "em" => Length::Em(*n),
            "rem" => Length::Rem(*n),
            "ex" => Length::Font(*n, FontUnit::X),
            "ch" => Length::Font(*n, FontUnit::Zero),
            "cap" => Length::Font(*n, FontUnit::Capital),
            "ic" => Length::Font(*n, FontUnit::Ideograph),
            "lh" => Length::Font(*n, FontUnit::Line),
            "rex" => Length::RootFont(*n, FontUnit::X),
            "rch" => Length::RootFont(*n, FontUnit::Zero),
            "rcap" => Length::RootFont(*n, FontUnit::Capital),
            "ric" => Length::RootFont(*n, FontUnit::Ideograph),
            "rlh" => Length::RootFont(*n, FontUnit::Line),
            "vw" | "svw" | "lvw" | "dvw" => Length::Vw(*n),
            "vh" | "svh" | "lvh" | "dvh" => Length::Vh(*n),
            "vi" | "svi" | "lvi" | "dvi" => Length::Vi(*n),
            "vb" | "svb" | "lvb" | "dvb" => Length::Vb(*n),
            "vmin" | "svmin" | "lvmin" | "dvmin" => Length::Vmin(*n),
            "vmax" | "svmax" | "lvmax" | "dvmax" => Length::Vmax(*n),
            "in" => Length::Px(n * 96.0),
            "q" => Length::Px(n * 96.0 / 101.6),
            "cm" => Length::Px(n * 96.0 / 2.54),
            "mm" => Length::Px(n * 96.0 / 25.4),
            "pt" => Length::Px(n * 96.0 / 72.0),
            "pc" => Length::Px(n * 16.0),
            unit => Length::Container(*n, ContainerUnit::named(unit)?),
        },
        _ => return None,
    };
    cursor.next();
    Some(length)
}

pub(super) fn non_negative(cursor: &mut Cursor) -> Option<Value> {
    non_negative_length(cursor).map(Value::Length)
}

pub(super) fn non_negative_length(cursor: &mut Cursor) -> Option<Length> {
    non_negative_from(cursor, length)
}

/// The same without percentages, also in math functions.
pub(super) fn non_negative_fixed_length(cursor: &mut Cursor) -> Option<Length> {
    non_negative_from(cursor, fixed_length)
}

/// Apply the same range to `<length>` and `<length-percentage>` after
/// checking the units allowed by the property.
fn non_negative_from(cursor: &mut Cursor, parse: fn(&mut Cursor) -> Option<Length>) -> Option<Length> {
    let mut ahead = *cursor;
    let length = parse(&mut ahead)?;
    // A negative literal is invalid. A math function is valid and its
    // result is clamped. parse_length can already have folded the function
    // down to a single negative length or percentage.
    if let Length::Px(n)
    | Length::Em(n)
    | Length::Rem(n)
    | Length::Font(n, _)
    | Length::RootFont(n, _)
    | Length::Vw(n)
    | Length::Vh(n)
    | Length::Vmin(n)
    | Length::Vmax(n)
    | Length::Vi(n)
    | Length::Vb(n)
    | Length::Container(n, _)
    | Length::Percent(n) = length
        && n < 0.0
    {
        if matches!(cursor.peek(), Some(Token::Function(_))) {
            *cursor = ahead;
            return Some(if matches!(length, Length::Percent(_)) {
                Length::Percent(0.0)
            } else {
                Length::Px(0.0)
            });
        }
        return None;
    }
    *cursor = ahead;
    Some(length)
}

fn radius(cursor: &mut Cursor) -> Option<Length> {
    match non_negative(cursor)? {
        Value::Length(length) => Some(length),
        _ => None,
    }
}

/// `1px 2px / 3px`: horizontal radii, then vertical ones.
pub(super) fn corner_radii(mut cursor: Cursor) -> Option<[[Length; 2]; 4]> {
    let corners = |mut cursor: Cursor| {
        cursor.trim();
        let mut radii = Vec::new();
        while !cursor.is_empty() {
            radii.push(radius(&mut cursor)?);
            cursor.skip_whitespace();
        }
        four_sides(&radii)
    };
    let horizontal = corners(cursor.take_until(|t| *t == Token::Delim('/')))?;
    let vertical = if cursor.next().is_some() { corners(cursor)? } else { horizontal.clone() };
    let pairs: Vec<_> = horizontal.into_iter().zip(vertical).map(|(h, v)| [h, v]).collect();
    pairs.try_into().ok()
}

fn border_radius(cursor: Cursor) -> Parsed {
    let radii = corner_radii(cursor)?.into_iter().enumerate();
    Some(radii.map(|(i, [h, v])| (Longhand::BorderRadius(i as u8), Value::Radius(h, v))).collect())
}

/// `1px 2px / 3px`: one corner, then the other one. Each has a horizontal and
/// a vertical radius.
fn side_radii(mut cursor: Cursor, targets: &[Longhand]) -> Parsed {
    let corner = |mut cursor: Cursor| {
        cursor.trim();
        let across = radius(&mut cursor)?;
        cursor.skip_whitespace();
        let down = if cursor.is_empty() { across.clone() } else { radius(&mut cursor)? };
        cursor.skip_whitespace();
        cursor.is_empty().then_some(Value::Radius(across, down))
    };
    let first = corner(cursor.take_until(|t| *t == Token::Delim('/')))?;
    let second = if cursor.next().is_some() { corner(cursor)? } else { first.clone() };
    Some(vec![(targets[0], first), (targets[1], second)])
}

/// The superellipse parameter, including its two limiting shapes.
fn corner_shape(cursor: &mut Cursor) -> Option<Value> {
    let names = [
        ("round", 1.0),
        ("squircle", 2.0),
        ("bevel", 0.0),
        ("scoop", -1.0),
        ("square", f32::INFINITY),
        ("notch", f32::NEG_INFINITY),
    ];
    if let Some(k) = keyword(cursor, &names) {
        return Some(Value::Number(k));
    }
    if !matches!(cursor.next(), Some(Token::Function(name)) if name == "superellipse") {
        return None;
    }
    let mut body = cursor.block(&Token::CloseParen);
    body.trim();
    let limits = [("infinity", f32::INFINITY), ("-infinity", f32::NEG_INFINITY)];
    let k = keyword(&mut body, &limits).or_else(|| number(&mut body))?;
    body.is_empty().then_some(Value::Number(k))
}

/// <https://drafts.csswg.org/css-overflow/#overflow-clip-margin>
fn clip_margin(cursor: &mut Cursor) -> Option<Value> {
    let boxes = [
        ("content-box", BoxArea::Content),
        ("padding-box", BoxArea::Padding),
        ("border-box", BoxArea::Border),
    ];
    let mut area = keyword(cursor, &boxes);
    cursor.skip_whitespace();
    let by = match cursor.is_empty() {
        true => None,
        false => Some(fixed_length(cursor)?),
    };
    cursor.skip_whitespace();
    if area.is_none() && !cursor.is_empty() {
        area = Some(keyword(cursor, &boxes)?);
    }
    if area.is_none() && by.is_none() {
        return None;
    }
    let by = by.unwrap_or(Length::Px(0.0));
    Some(Value::ClipMargin(ClipMargin { area: area.unwrap_or(BoxArea::Padding), by }))
}

/// A length that depends on no other size.
pub(super) fn fixed_length(cursor: &mut Cursor) -> Option<Length> {
    length(cursor).filter(|length| match length {
        Length::Percent(_) => false,
        Length::Calc(calc) => !calc.has_percentage(),
        _ => true,
    })
}

fn overflow(cursor: &mut Cursor) -> Option<Value> {
    let overflow = Value::Overflow;
    keyword(
        cursor,
        &[
            ("visible", overflow(Overflow::Visible)),
            ("hidden", overflow(Overflow::Hidden)),
            ("clip", overflow(Overflow::Clip)),
            ("auto", overflow(Overflow::Auto)),
            ("overlay", overflow(Overflow::Auto)),
            ("scroll", overflow(Overflow::Scroll)),
        ],
    )
}

fn length_or_auto(cursor: &mut Cursor) -> Option<Value> {
    length(cursor).map(Value::Length).or_else(|| keyword(cursor, &[("auto", Value::Auto)]))
}

/// Reads a color and keeps how it is written, if scripts get to see that.
pub(super) fn exact_color(cursor: &mut Cursor) -> Option<Value> {
    let before = *cursor;
    let value = color(cursor)?;
    if matches!(value, Value::Color(_))
        && matches!(before.tokens().first(), Some(Token::Function(_)))
        && parse_any(&mut { before }, None, 0).is_some_and(|color| color.text().is_some())
    {
        let tokens = before.tokens();
        return Some(Value::MixedColor(tokens[..tokens.len() - cursor.tokens().len()].into()));
    }
    Some(value)
}

pub(super) fn color(cursor: &mut Cursor) -> Option<Value> {
    let simple = Color::parse(cursor)
        .map(Value::Color)
        .or_else(|| keyword(cursor, &[("currentcolor", Value::CurrentColor)]));
    if simple.is_some() {
        return simple;
    }
    let before = cursor.tokens();
    Color::parse_with(cursor, Color::BLACK)?;
    Some(Value::MixedColor(before[..before.len() - cursor.tokens().len()].into()))
}

pub(crate) fn number(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Number(n)) = cursor.peek() {
        cursor.next();
        return Some(*n);
    }
    calc::parse_number(cursor)
}

/// A number that cannot be negative: literals must not be, and the results of
/// math functions are clamped.
pub(crate) fn non_negative_number(cursor: &mut Cursor) -> Option<f32> {
    let mut ahead = *cursor;
    let is_plain = matches!(ahead.peek(), Some(Token::Number(_)));
    let n = number(&mut ahead)?;
    if is_plain && n < 0.0 {
        return None;
    }
    *cursor = ahead;
    Some(n.max(0.0))
}

/// <https://drafts.csswg.org/css-viewport/#zoom-property>
fn zoom(cursor: &mut Cursor) -> Option<Value> {
    if let Some(normal) = keyword(cursor, &[("normal", Value::Number(1.0))]) {
        return Some(normal);
    }
    let is_plain = matches!(cursor.peek(), Some(Token::Number(_) | Token::Percentage(_)));
    let zoom = calc::share(cursor)?;
    if is_plain && zoom < 0.0 {
        return None;
    }
    // Pages use zero for what they do not want to zoom.
    Some(Value::Number(if zoom > 0.0 { zoom } else { 1.0 }))
}

fn flex_direction(cursor: &mut Cursor) -> Option<Value> {
    let direction = |column, reverse| Value::FlexDirection { column, reverse };
    keyword(
        cursor,
        &[
            ("row", direction(false, false)),
            ("row-reverse", direction(false, true)),
            ("column", direction(true, false)),
            ("column-reverse", direction(true, true)),
        ],
    )
}

fn flex_wrap(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("nowrap", ())]).is_some() {
        return Some(Value::FlexWrap(FlexWrap::NoWrap, false));
    }
    let ways = [("wrap", FlexWrap::Wrap), ("wrap-reverse", FlexWrap::WrapReverse)];
    let balance = |cursor: &mut Cursor| {
        cursor.skip_whitespace();
        keyword(cursor, &[("balance", ())]).is_some()
    };
    let is_first = balance(cursor);
    cursor.skip_whitespace();
    let wrap = keyword(cursor, &ways);
    if !is_first && wrap.is_none() {
        return None;
    }
    let is_balanced = is_first || balance(cursor);
    Some(Value::FlexWrap(wrap.unwrap_or(FlexWrap::Wrap), is_balanced))
}

fn flex_flow(mut cursor: Cursor) -> Parsed {
    let (mut direction, mut wrap) = (None, None);
    while !cursor.is_empty() {
        if direction.is_none()
            && let Some(value) = flex_direction(&mut cursor)
        {
            direction = Some(value);
        } else if wrap.is_none()
            && let Some(value) = flex_wrap(&mut cursor)
        {
            wrap = Some(value);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    Some(vec![
        (Longhand::FlexDirection, direction.unwrap_or(Value::Initial)),
        (Longhand::FlexWrap, wrap.unwrap_or(Value::Initial)),
    ])
}

fn flex_basis(cursor: &mut Cursor) -> Option<Value> {
    non_negative(cursor).or_else(|| {
        keyword(cursor, &[("content", Value::ContentSize)]).or_else(|| size_keyword(cursor, "auto"))
    })
}

/// <https://drafts.csswg.org/css-flexbox/#flex-property>
fn flex(mut cursor: Cursor) -> Parsed {
    let expand = |grow, shrink, basis| {
        Some(vec![
            (Longhand::FlexGrow, Value::Number(grow)),
            (Longhand::FlexShrink, Value::Number(shrink)),
            (Longhand::FlexBasis, basis),
        ])
    };
    if keyword(&mut cursor, &[("none", Value::Auto)]).is_some() {
        cursor.skip_whitespace();
        return if cursor.is_empty() { expand(0.0, 0.0, Value::Auto) } else { None };
    }
    let (mut factors, mut basis) = (None, None);
    while !cursor.is_empty() {
        // A bare zero is only a basis after both factors.
        if factors.is_none()
            && let Some(grow) = non_negative_number(&mut cursor)
        {
            cursor.skip_whitespace();
            factors = Some((grow, non_negative_number(&mut cursor).unwrap_or(1.0)));
        } else if basis.is_none()
            && let Some(value) = flex_basis(&mut cursor)
        {
            basis = Some(value);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    if factors.is_none() && basis.is_none() {
        return None;
    }
    let (grow, shrink) = factors.unwrap_or((1.0, 1.0));
    expand(grow, shrink, basis.unwrap_or(Value::Length(Length::Percent(0.0))))
}

fn gap_length(cursor: &mut Cursor) -> Option<Value> {
    non_negative(cursor).or_else(|| keyword(cursor, &[("normal", Value::Auto)]))
}

fn aspect_ratio(mut cursor: Cursor) -> Option<Value> {
    let mut value = AspectRatio { auto: false, ratio: None, written: None };
    let mut count = 0;
    cursor.skip_whitespace();
    while !cursor.is_empty() {
        count += 1;
        if keyword(&mut cursor, &[("auto", Value::Auto)]).is_some() {
            if std::mem::replace(&mut value.auto, true) {
                return None;
            }
        } else {
            let width = number(&mut cursor).filter(|n| *n >= 0.0 && value.written.is_none() && count < 3)?;
            cursor.skip_whitespace();
            let mut height = 1.0;
            if matches!(cursor.peek(), Some(Token::Delim('/'))) {
                cursor.next();
                cursor.skip_whitespace();
                height = number(&mut cursor).filter(|n| *n >= 0.0)?;
            }
            // A ratio with a zero in it is none.
            value.ratio = Some(width / height).filter(|ratio| ratio.is_finite() && *ratio > 0.0);
            value.written = Some([width, height]);
        }
        cursor.skip_whitespace();
    }
    (count > 0).then_some(Value::AspectRatio(value))
}

fn text_wrap(cursor: Cursor) -> Parsed {
    let words = ident_words(cursor)?;
    if words.is_empty() || words.len() > 2 {
        return None;
    }
    let mut mode = None;
    let mut style = None;
    for word in &words {
        let value = match word.as_str() {
            "wrap" => Some((true, None)),
            "nowrap" => Some((false, None)),
            "auto" => Some((false, Some(TextWrapStyle::Auto))),
            "balance" => Some((false, Some(TextWrapStyle::Balance))),
            "stable" => Some((false, Some(TextWrapStyle::Stable))),
            "pretty" => Some((false, Some(TextWrapStyle::Pretty))),
            "avoid-short-last-line" => Some((false, Some(TextWrapStyle::AvoidShortLastLine))),
            _ => None,
        }?;
        match value {
            (is_wrap, None) if mode.is_none() => mode = Some(is_wrap),
            (_, Some(wrap_style)) if style.is_none() => style = Some(wrap_style),
            _ => return None,
        }
    }
    let mode = Value::Flag(mode.unwrap_or(true));
    let style = Value::TextWrapStyle(style.unwrap_or_default());
    Some(vec![(Longhand::TextWrapMode, mode), (Longhand::TextWrapStyle, style)])
}

/// The keywords of a value, all of which are plain names.
fn ident_words(cursor: Cursor) -> Option<Vec<String>> {
    let mut words = Vec::new();
    for token in cursor.tokens() {
        match token {
            Token::Whitespace => {}
            Token::Ident(word) => words.push(word.to_ascii_lowercase()),
            _ => return None,
        }
    }
    Some(words)
}

/// What fingers do on something without scripts, which only pages hear of here:
/// <https://w3c.github.io/pointerevents/#the-touch-action-css-property>
fn touch_action(cursor: &mut Cursor) -> Option<&'static str> {
    const PARTS: [&str; 3] = ["pan-x", "pan-y", "pinch-zoom"];
    let words = ident_words(*cursor)?;
    *cursor = Cursor::new(&[]);
    if let [word] = words.as_slice()
        && let Some(alone) = ["auto", "none", "manipulation"].into_iter().find(|known| known == word)
    {
        return Some(alone);
    }
    let mut found = 0;
    for word in &words {
        let part = 1 << PARTS.iter().position(|known| known == word)?;
        if found & part != 0 {
            return None;
        }
        found |= part;
    }
    // In canonical order, by what is in them.
    let all = [
        "pan-x",
        "pan-y",
        "pan-x pan-y",
        "pinch-zoom",
        "pan-x pinch-zoom",
        "pan-y pinch-zoom",
        "pan-x pan-y pinch-zoom",
    ];
    all.get(usize::checked_sub(found, 1)?).copied()
}

/// <https://drafts.csswg.org/css-text-4/#white-space-trim>
fn white_space_trim(cursor: &mut Cursor) -> Option<Value> {
    let mut words = Vec::new();
    while let Some(token) = cursor.next() {
        match token {
            Token::Whitespace => {}
            Token::Ident(word) => words.push(word.to_ascii_lowercase()),
            _ => return None,
        }
    }
    if words.is_empty() {
        return None;
    }
    if words == ["none"] {
        return Some(Value::WhiteSpaceTrim(WhiteSpaceTrim::NONE));
    }
    let mut trim = WhiteSpaceTrim::NONE;
    for word in &words {
        let part = match word.as_str() {
            "discard-before" => WhiteSpaceTrim::BEFORE,
            "discard-after" => WhiteSpaceTrim::AFTER,
            "discard-inner" => WhiteSpaceTrim::INNER,
            _ => return None,
        };
        if !trim.insert(part) {
            return None;
        }
    }
    Some(Value::WhiteSpaceTrim(trim))
}

/// <https://drafts.csswg.org/css-text-4/#propdef-text-autospace>
fn text_autospace(cursor: &mut Cursor) -> Option<Value> {
    let words = ident_words(*cursor)?;
    *cursor = Cursor::new(&[]);
    let space = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => return None,
        ["no-autospace"] => TextAutospace::NONE,
        ["normal"] => TextAutospace::NORMAL,
        ["auto"] => TextAutospace::AUTO,
        ref words => {
            let mut space = TextAutospace::NONE;
            for word in words {
                let part = match *word {
                    "ideograph-alpha" => TextAutospace::ALPHA,
                    "ideograph-numeric" => TextAutospace::NUMERIC,
                    "punctuation" => TextAutospace::PUNCTUATION,
                    "insert" => TextAutospace::INSERT,
                    "replace" => TextAutospace::REPLACE,
                    _ => return None,
                };
                if !space.insert(part) {
                    return None;
                }
            }
            space
        }
    };
    Some(Value::TextAutospace(space))
}

/// <https://drafts.csswg.org/css-text/#propdef-text-indent>
fn text_indent(cursor: &mut Cursor) -> Option<Value> {
    let (mut indent, mut hanging, mut each_line) = (None, false, false);
    while !cursor.is_empty() {
        let slot = match cursor.peek()? {
            Token::Ident(word) if word.eq_ignore_ascii_case("hanging") => &mut hanging,
            Token::Ident(word) if word.eq_ignore_ascii_case("each-line") => &mut each_line,
            _ if indent.is_some() => return None,
            _ => {
                indent = Some(length(cursor)?);
                cursor.skip_whitespace();
                continue;
            }
        };
        if std::mem::replace(slot, true) {
            return None;
        }
        cursor.next();
        cursor.skip_whitespace();
    }
    let length = indent?;
    Some(match hanging || each_line {
        true => Value::TextIndent(TextIndent { length, hanging, each_line, continues: false }),
        false => Value::Length(length),
    })
}

/// <https://drafts.csswg.org/css-text-4/#propdef-white-space>
fn white_space_shorthand(cursor: Cursor) -> Parsed {
    let words = ident_words(cursor)?;
    let legacy = |spaces, wraps| {
        Some(vec![
            (Longhand::WhiteSpaceCollapse, Value::WhiteSpace(WhiteSpace { spaces, wraps: true })),
            (Longhand::TextWrapMode, Value::Flag(wraps)),
            (Longhand::WhiteSpaceTrim, Value::WhiteSpaceTrim(WhiteSpaceTrim::NONE)),
        ])
    };
    match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["normal"] => return legacy(Spaces::Collapse, true),
        ["pre"] => return legacy(Spaces::Preserve, false),
        ["pre-wrap"] => return legacy(Spaces::Preserve, true),
        ["pre-line"] => return legacy(Spaces::PreserveBreaks, true),
        [] => return None,
        _ => {}
    }
    let (mut spaces, mut wraps) = (None, None);
    let mut trim = WhiteSpaceTrim::NONE;
    let set_space = |spaces: &mut Option<Spaces>, value| spaces.replace(value).is_none();
    for word in &words {
        let ok = match word.as_str() {
            "collapse" => set_space(&mut spaces, Spaces::Collapse),
            "discard" => set_space(&mut spaces, Spaces::Discard),
            "preserve-breaks" => set_space(&mut spaces, Spaces::PreserveBreaks),
            "preserve" => set_space(&mut spaces, Spaces::Preserve),
            "preserve-spaces" => set_space(&mut spaces, Spaces::PreserveSpaces),
            "break-spaces" => set_space(&mut spaces, Spaces::BreakSpaces),
            "wrap" | "nowrap" => wraps.replace(word == "wrap").is_none(),
            "discard-before" => trim.insert(WhiteSpaceTrim::BEFORE),
            "discard-after" => trim.insert(WhiteSpaceTrim::AFTER),
            "discard-inner" => trim.insert(WhiteSpaceTrim::INNER),
            _ => false,
        };
        if !ok {
            return None;
        }
    }
    let spaces = spaces.unwrap_or(Spaces::Collapse);
    let wraps = wraps.unwrap_or(true);
    Some(vec![
        (Longhand::WhiteSpaceCollapse, Value::WhiteSpace(WhiteSpace { spaces, wraps: true })),
        (Longhand::TextWrapMode, Value::Flag(wraps)),
        (Longhand::WhiteSpaceTrim, Value::WhiteSpaceTrim(trim)),
    ])
}

fn gap(mut cursor: Cursor) -> Parsed {
    let row = gap_length(&mut cursor)?;
    cursor.skip_whitespace();
    let column = if cursor.is_empty() { row.clone() } else { gap_length(&mut cursor)? };
    cursor.skip_whitespace();
    cursor.is_empty().then(|| vec![(Longhand::RowGap, row), (Longhand::ColumnGap, column)])
}

fn grid_whole(whole: grid::Whole) -> Vec<(Longhand, Value)> {
    vec![
        (Longhand::GridTemplateRows, Value::GridTemplate(whole.rows.into())),
        (Longhand::GridTemplateColumns, Value::GridTemplate(whole.columns.into())),
        (Longhand::GridTemplateAreas, Value::GridAreas(whole.areas.into())),
    ]
}

/// <https://drafts.csswg.org/css-grid/#grid-shorthand>
fn grid_shorthand(cursor: Cursor) -> Parsed {
    if let Some(whole) = grid::whole(cursor) {
        let mut values = grid_whole(whole);
        values.extend(GRID_AUTO.map(|property| (property, Value::Initial)));
        return Some(values);
    }
    let mut after = cursor;
    let mut before = after.take_until(|t| *t == Token::Delim('/'));
    after.next()?;
    let mut by_row = before;
    let by_column = grid::auto_flow(&mut by_row).is_none();
    // The side with `auto-flow` has implicit tracks, the other a template.
    let (mut auto, fixed) = if by_column { (after, &mut before) } else { (before, &mut after) };
    let dense = grid::auto_flow(&mut auto)?;
    let tracks = if auto.is_empty() {
        Value::Initial
    } else {
        Value::GridTracks(grid::auto_tracks(&mut auto).filter(|_| auto.is_empty())?.into())
    };
    let template = Value::GridTemplate(grid::template(fixed).filter(|_| fixed.is_empty())?.into());
    let pair = |value, by_column| if by_column { (Value::Initial, value) } else { (value, Value::Initial) };
    let (auto_rows, auto_columns) = pair(tracks, by_column);
    let (rows, columns) = pair(template, !by_column);
    Some(vec![
        (Longhand::GridTemplateRows, rows),
        (Longhand::GridTemplateColumns, columns),
        (Longhand::GridTemplateAreas, Value::Initial),
        (Longhand::GridAutoRows, auto_rows),
        (Longhand::GridAutoColumns, auto_columns),
        (Longhand::GridAutoFlow, Value::GridFlow { by_column, dense }),
    ])
}

/// One of the properties about alignment.
fn alignment(cursor: &mut Cursor, property: Longhand) -> Option<Alignment> {
    use Longhand::{AlignContent, AlignSelf, JustifyContent, JustifyItems, JustifySelf};
    let content = matches!(property, AlignContent | JustifyContent);
    let inline = matches!(property, JustifyContent | JustifyItems | JustifySelf);
    if matches!(property, AlignSelf | JustifySelf) && keyword(cursor, &[("auto", ())]).is_some() {
        return Some(Alignment::AUTO);
    }
    let mut ahead = *cursor;
    if property == JustifyItems
        && let Some(legacy) = Alignment::parse_legacy(&mut ahead)
    {
        *cursor = ahead;
        return Some(legacy);
    }
    let own = matches!(property, AlignSelf | JustifySelf);
    Alignment::parse(cursor, Kind { content, inline, own })
}

/// Tells how much of a value of `place-content` and so on is about the first
/// direction, and what each direction gets.
pub fn placed(mut cursor: Cursor, targets: &[Longhand]) -> Option<(usize, [Alignment; 2])> {
    let whole = cursor.tokens().len();
    let first = alignment(&mut cursor, targets[0])?;
    let rest = cursor.tokens().len();
    cursor.skip_whitespace();
    let second = match cursor.is_empty() {
        true if targets[1] == Longhand::JustifyContent && first.is_baseline() => {
            Alignment::plain(Place::Start)
        }
        true => first,
        false => alignment(&mut cursor, targets[1])?,
    };
    cursor.is_empty().then_some((whole - rest, [first, second]))
}

/// Tables are laid out as plain blocks for now.
fn white_space(spaces: Spaces, wraps: bool) -> Value {
    Value::WhiteSpace(WhiteSpace { spaces, wraps })
}

/// <https://drafts.csswg.org/css-text/#text-transform-property>
fn text_transform(mut cursor: Cursor) -> Option<Value> {
    let mut transform = TextTransform::default();
    let mut words = 0;
    cursor.skip_whitespace();
    while let Some(token) = cursor.next() {
        let Token::Ident(word) = token else { return None };
        let case = &mut transform.case;
        let is_new = match word.to_ascii_lowercase().as_str() {
            "none" if words == 0 && cursor.is_empty() => true,
            "math-auto" if words == 0 && cursor.is_empty() => {
                transform.is_math = true;
                true
            }
            "uppercase" => case.replace(Case::Upper).is_none(),
            "lowercase" => case.replace(Case::Lower).is_none(),
            "capitalize" => case.replace(Case::Capitalize).is_none(),
            "full-width" => !std::mem::replace(&mut transform.full_width, true),
            "full-size-kana" => !std::mem::replace(&mut transform.full_size_kana, true),
            _ => false,
        };
        if !is_new {
            return None;
        }
        words += 1;
        cursor.skip_whitespace();
    }
    (words > 0).then_some(Value::TextTransform(transform))
}

/// One of two keywords, the first of which counts as true.
fn flag(cursor: &mut Cursor, yes: &str, no: &str) -> Option<Value> {
    keyword(cursor, &[(yes, Value::Flag(true)), (no, Value::Flag(false))])
}

fn border_spacing(cursor: &mut Cursor) -> Option<Value> {
    let mut one = || {
        cursor.skip_whitespace();
        non_negative_length(cursor).filter(|length| match length {
            Length::Percent(_) => false,
            Length::Calc(calc) => !calc.has_percentage(),
            _ => true,
        })
    };
    let across = one()?;
    let down = one().unwrap_or_else(|| across.clone());
    Some(Value::Spacing([across, down]))
}

fn display(mut cursor: Cursor) -> Option<Value> {
    let mut words = Vec::new();
    while let Some(token) = cursor.next() {
        match token {
            Token::Ident(word) => words.push(word.to_ascii_lowercase()),
            Token::Whitespace => {}
            _ => return None,
        }
    }
    // What goes on outside of the box comes first, but nobody has to know.
    let is_outside = |word: &String| matches!(word.as_str(), "block" | "inline");
    if words.len() == 2 && is_outside(&words[1]) {
        words.swap(0, 1);
    }
    Some(Value::Display(match words.join(" ").as_str() {
        "-webkit-box" => return Some(Value::LegacyBox { inline: false }),
        "-webkit-inline-box" => return Some(Value::LegacyBox { inline: true }),
        "ruby" | "inline ruby" => return Some(Value::Role(Role::Ruby, false)),
        "block ruby" => return Some(Value::Role(Role::Ruby, true)),
        "ruby-base" => return Some(Value::Role(Role::Base, false)),
        "ruby-text" => return Some(Value::Role(Role::Text, false)),
        "ruby-base-container" => return Some(Value::Role(Role::Bases, false)),
        "ruby-text-container" => return Some(Value::Role(Role::Texts, false)),
        "none" => Display::None,
        "contents" => Display::Contents,
        "inline" | "inline flow" => Display::Inline,
        "flex" | "block flex" | "-webkit-flex" => Display::Flex,
        "inline-flex" | "inline flex" | "-webkit-inline-flex" => Display::InlineFlex,
        "grid" | "block grid" => Display::Grid,
        "inline-grid" | "inline grid" => Display::InlineGrid,
        "grid-lanes" | "block grid-lanes" => Display::GridLanes,
        "inline-grid-lanes" => Display::InlineGridLanes,
        "inline grid-lanes" => Display::InlineGridLanesPair,
        "inline-block" | "inline flow-root" => Display::InlineBlock,
        "list-item" => Display::ListItem,
        "flow-root" | "block flow-root" => Display::FlowRoot,
        "block" | "flow" | "block flow" => Display::Block,
        "table" | "block table" => Display::Table,
        "inline-table" | "inline table" => Display::InlineTable,
        "math" | "inline math" => Display::InlineMath,
        "block math" => Display::Math,
        "table-row-group" => Display::RowGroup,
        "table-header-group" => Display::HeaderGroup,
        "table-footer-group" => Display::FooterGroup,
        "table-row" => Display::Row,
        "table-cell" => Display::Cell,
        "table-column-group" => Display::ColumnGroup,
        "table-column" => Display::Column,
        "table-caption" => Display::Caption,
        _ => return None,
    }))
}

pub(super) fn border_width(cursor: &mut Cursor) -> Option<Value> {
    let px = |n| Value::Length(Length::Px(n));
    non_negative_fixed_length(cursor).map(Value::Length).or_else(|| {
        keyword(cursor, &[("hairline", px(1.0)), ("thin", px(1.0)), ("medium", px(3.0)), ("thick", px(5.0))])
    })
}

fn border_style(cursor: &mut Cursor) -> Option<Value> {
    let style = Value::BorderStyle;
    keyword(
        cursor,
        &[
            ("none", style(BorderStyle::None)),
            ("hidden", style(BorderStyle::Hidden)),
            ("solid", style(BorderStyle::Solid)),
            ("dashed", style(BorderStyle::Dashed)),
            ("dotted", style(BorderStyle::Dotted)),
            ("double", style(BorderStyle::Double)),
            ("groove", style(BorderStyle::Groove)),
            ("ridge", style(BorderStyle::Ridge)),
            ("inset", style(BorderStyle::Inset)),
            ("outset", style(BorderStyle::Outset)),
        ],
    )
}

/// <https://drafts.csswg.org/css-ui/#cursor>
fn mouse_cursor(cursor: &mut Cursor) -> Option<Value> {
    // Pictures come first, and what to use without them last.
    let mut pictures = Vec::new();
    loop {
        cursor.skip_whitespace();
        // These had a prefix before others knew them, and still do for Safari.
        let old = [
            ("-webkit-grab", MouseCursor::Grab),
            ("-webkit-grabbing", MouseCursor::Grabbing),
            ("-webkit-zoom-in", MouseCursor::ZoomIn),
            ("-webkit-zoom-out", MouseCursor::ZoomOut),
        ];
        if let Some(word) = keyword(cursor, &MouseCursor::NAMES).or_else(|| keyword(cursor, &old)) {
            return Some(Value::Cursor(word, (!pictures.is_empty()).then(|| pictures.into())));
        }
        let picture = image::image(cursor)?;
        let is_url = |image: &Image<Length>| matches!(image, Image::Url(_));
        let has_urls = match &picture {
            Image::Set(set) => set.options.iter().all(|option| is_url(&option.image)),
            picture => is_url(picture),
        };
        if !has_urls {
            return None;
        }
        cursor.skip_whitespace();
        let mut point = None;
        if cursor.peek() != Some(&Token::Comma) {
            let x = number(cursor)?;
            cursor.skip_whitespace();
            point = Some([x, number(cursor)?]);
            cursor.skip_whitespace();
        }
        if !cursor.eat(&Token::Comma) {
            return None;
        }
        // Addresses have no lengths and no colors.
        pictures.push((picture.map(Color::BLACK, &|_| crate::LengthPercentage::ZERO), point));
    }
}

/// All but `none` make a control look like the system's:
/// <https://drafts.csswg.org/css-ui/#appearance-switching>
const APPEARANCES: [&str; 14] = [
    "none",
    "auto",
    "textfield",
    "menulist-button",
    "button",
    "checkbox",
    "listbox",
    "menulist",
    "meter",
    "progress-bar",
    "radio",
    "searchfield",
    "textarea",
    "base-select",
];

fn outline_style(cursor: &mut Cursor) -> Option<Value> {
    keyword(cursor, &[("auto", Value::Auto)])
        .or_else(|| border_style(cursor).filter(|style| *style != Value::BorderStyle(BorderStyle::Hidden)))
}

/// <https://drafts.csswg.org/css-will-change/>
fn will_change(cursor: Cursor) -> Option<Value> {
    let mut does = WillChange::default();
    let mut names = Vec::new();
    for mut part in cursor.split_commas() {
        part.trim();
        let Some(Token::Ident(word)) = part.next() else { return None };
        if !part.is_empty() {
            return None;
        }
        names.push(write_tokens(&[Token::Ident(word.clone())]));
        let word = word.to_ascii_lowercase();
        let word = match word.strip_prefix("-webkit-") {
            Some(
                own @ ("transform" | "transform-style" | "perspective" | "filter" | "clip-path" | "mask"
                | "mask-image" | "opacity"),
            ) => own,
            _ => &*word,
        };
        does.isolates |= matches!(
            word,
            "filter" | "backdrop-filter" | "opacity" | "mix-blend-mode" | "clip-path" | "mask" | "mask-image"
        );
        match word {
            "transform" | "translate" | "rotate" | "scale" | "perspective" | "transform-style"
            | "offset-path" | "offset" | "contain" => {
                (does.stacks, does.contains) = (true, true);
            }
            "filter" | "backdrop-filter" => (does.stacks, does.is_filtered) = (true, true),
            "position" => (does.stacks, does.is_placed) = (true, true),
            "z-index" => does.z_index = true,
            "opacity"
            | "isolation"
            | "mix-blend-mode"
            | "clip-path"
            | "mask"
            | "mask-image"
            | "view-transition-name" => does.stacks = true,
            "none" | "all" | "will-change" | "default" => return None,
            word if WIDE_KEYWORDS.contains(&word) => return None,
            _ => {}
        }
    }
    if names.len() > 1 && names.iter().any(|name| name.eq_ignore_ascii_case("auto")) {
        return None;
    }
    let text: Rc<str> = match &names[..] {
        [auto] if auto.eq_ignore_ascii_case("auto") => "auto".into(),
        names => names.join(", ").into(),
    };
    Some(Value::WillChange { does, text })
}

/// `border` and its per-side forms: a width, style and color in any order.
/// The same goes for `outline` and `column-rule`.
pub(super) fn border(mut cursor: Cursor, targets: &[Longhand]) -> Parsed {
    let color = if matches!(targets[0], Longhand::ColumnRuleWidth | Longhand::RowRuleWidth) {
        columns::gaps::color
    } else if targets[0] == Longhand::OutlineWidth {
        color
    } else {
        exact_color
    };
    let (mut width, mut style, mut line_color) = (None, None, None);
    if cursor.is_empty() {
        return None;
    }
    while !cursor.is_empty() {
        if width.is_none()
            && let Some(value) = border_width(&mut cursor)
        {
            width = Some(value);
        } else if style.is_none()
            && let Some(value) =
                if targets[0] == Longhand::OutlineWidth { outline_style } else { border_style }(&mut cursor)
        {
            style = Some(value);
        } else if line_color.is_none()
            && let Some(value) = color(&mut cursor)
        {
            line_color = Some(value);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    let pick = |target: &Longhand| match target {
        Longhand::BorderWidth(_)
        | Longhand::OutlineWidth
        | Longhand::ColumnRuleWidth
        | Longhand::RowRuleWidth => width.clone(),
        Longhand::BorderStyle(_)
        | Longhand::OutlineStyle
        | Longhand::ColumnRuleStyle
        | Longhand::RowRuleStyle => style.clone(),
        Longhand::BorderImage(_) => None,
        _ => line_color.clone(),
    };
    Some(targets.iter().map(|t| (*t, pick(t).unwrap_or(Value::Initial))).collect())
}

fn text_stroke(mut cursor: Cursor, targets: &[Longhand]) -> Parsed {
    let (mut width, mut line_color) = (None, None);
    while !cursor.is_empty() || width.is_none() && line_color.is_none() {
        if width.is_none()
            && let Some(Value::Length(length)) = border_width(&mut cursor)
        {
            width = Some(SvgValue::Length(length));
        } else if line_color.is_none() {
            line_color = Some(SvgValue::Color(svg::plain_color(&mut cursor)?));
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    let values = [width, line_color].map(|value| value.map_or(Value::Initial, Value::Svg));
    Some(targets.iter().copied().zip(values).collect())
}

const SYNTHESIS: [Synthesis; 3] = [Synthesis::Weight, Synthesis::Style, Synthesis::SmallCaps];

fn font_synthesis(mut cursor: Cursor) -> Parsed {
    let off = font::synthesis(&mut cursor).filter(|_| cursor.is_empty())?;
    Some(SYNTHESIS.map(|kind| (Longhand::FontSynthesis(kind), Value::Flag(!off[kind as usize]))).to_vec())
}

fn font_variant(mut cursor: Cursor) -> Parsed {
    let (mut features, mut alternates) = font::variant(&mut cursor).filter(|_| cursor.is_empty())?;
    let value = |group: FeatureGroup| match group {
        FeatureGroup::Alternates => Value::FontAlternates(std::mem::take(&mut alternates)),
        group => Value::FontSettings(std::mem::take(&mut features[group as usize])),
    };
    Some(
        FeatureGroup::VARIANTS
            .into_iter()
            .map(Longhand::FontFeatures)
            .zip(FeatureGroup::VARIANTS.map(value))
            .collect(),
    )
}

/// The fonts of parts of the system, with their sizes on a Mac.
const SYSTEM_FONTS: [(&str, f32); 6] = [
    ("caption", 13.0),
    ("icon", 13.0),
    ("menu", 13.0),
    ("message-box", 13.0),
    ("small-caption", 11.0),
    ("status-bar", 11.0),
];

fn font(mut cursor: Cursor) -> Parsed {
    let (mut style, mut weight, mut caps) = (Value::Initial, Value::Initial, Value::Initial);
    let mut stretch = Value::Initial;
    cursor.trim();
    if let [Token::Ident(word)] = cursor.tokens()
        && let Some((_, size)) = SYSTEM_FONTS.iter().find(|(name, _)| word.eq_ignore_ascii_case(name))
    {
        return font(Cursor::new(&tokenize(&format!("{size}px system-ui"))));
    }
    let size = loop {
        cursor.skip_whitespace();
        if keyword(&mut cursor, &[("normal", Value::Initial)]).is_some() {
        } else if let Some(value) = font_style(&mut cursor) {
            style = value;
        } else if let Some(value) = font_weight(&mut cursor) {
            weight = value;
        } else if keyword(&mut cursor, &[("small-caps", ())]).is_some() {
            caps = Value::FontSettings(vec![(*b"smcp", 1)]);
        } else if let Some(value) = keyword(&mut cursor, &font::STRETCHES) {
            stretch = Value::FontStretch(value);
        } else {
            break font_size(&mut cursor)?;
        }
    };
    cursor.skip_whitespace();
    let height = if cursor.eat(&Token::Delim('/')) {
        cursor.skip_whitespace();
        line_height(&mut cursor)?
    } else {
        Value::Initial
    };
    let mut values = vec![
        (Longhand::FontStyle, style),
        (Longhand::FontWeight, weight),
        (Longhand::FontStretch, stretch),
        (Longhand::FontSize, size),
        (Longhand::LineHeight, height),
        (Longhand::FontFamily, font_family(cursor)?),
        (Longhand::FontVariations, Value::Initial),
        (Longhand::FontLanguage, Value::Initial),
        (Longhand::FontOpticalSizing, Value::Initial),
        (Longhand::FontSizeAdjust, Value::Initial),
    ];
    values.extend(FeatureGroup::ALL.map(|group| {
        let value = if group == FeatureGroup::Caps { caps.clone() } else { Value::Initial };
        (Longhand::FontFeatures(group), value)
    }));
    Some(values)
}

fn font_size(cursor: &mut Cursor) -> Option<Value> {
    let px = Value::KeywordSize;
    non_negative(cursor).or_else(|| {
        keyword(
            cursor,
            &[
                ("xx-small", px(9.0)),
                ("x-small", px(10.0)),
                ("small", px(13.0)),
                ("medium", px(16.0)),
                ("large", px(18.0)),
                ("x-large", px(24.0)),
                ("xx-large", px(32.0)),
                ("xxx-large", px(48.0)),
                ("smaller", Value::Smaller),
                ("larger", Value::Larger),
                ("math", Value::MathSize),
            ],
        )
    })
}

fn font_weight(cursor: &mut Cursor) -> Option<Value> {
    if let Some(Token::Number(n)) = cursor.peek() {
        if !(1.0..=1000.0).contains(n) {
            return None;
        }
        cursor.next();
        return Some(Value::FontWeight(*n));
    }
    // In the font shorthand a length calculation can be the size instead.
    let mut ahead = *cursor;
    if let Some(n) = calc::parse_number(&mut ahead) {
        *cursor = ahead;
        return Some(Value::FontWeight(n.clamp(1.0, 1000.0)));
    }
    keyword(
        cursor,
        &[
            ("normal", Value::FontWeight(400.0)),
            ("bold", Value::FontWeight(700.0)),
            ("bolder", Value::Bolder),
            ("lighter", Value::Lighter),
        ],
    )
}

fn font_style(cursor: &mut Cursor) -> Option<Value> {
    font::style(cursor).map(Value::FontStyle)
}

fn line_height(cursor: &mut Cursor) -> Option<Value> {
    if let Some(n) = non_negative_number(cursor) {
        return Some(Value::LineHeight(LineHeight::Number(n)));
    }
    non_negative(cursor).or_else(|| keyword(cursor, &[("normal", Value::LineHeight(LineHeight::Normal))]))
}

fn font_family(cursor: Cursor) -> Option<Value> {
    let mut families = Vec::new();
    for mut part in cursor.split_commas() {
        part.skip_whitespace();
        let mut words = Vec::new();
        let mut quoted = false;
        while let Some(token) = part.next() {
            match token {
                Token::String(name) if words.is_empty() => {
                    quoted = true;
                    words.push(name.as_str());
                }
                Token::Ident(word) if !quoted => words.push(word),
                Token::Whitespace => {}
                _ => return None,
            }
        }
        if words.is_empty() {
            return None;
        }
        let name = words.join(" ");
        families.push(match font::generic(&name) {
            _ if quoted => FontFamily::Named(name),
            Some(generic) => generic,
            None if font::is_reserved(&name) => return None,
            // Nothing can come after a word that is a whole family.
            None if font::generic(words[0]).is_some() => return None,
            None => FontFamily::Named(name),
        });
    }
    Some(Value::FontFamily(families.into()))
}

pub(super) fn list_style(cursor: &mut Cursor) -> Option<ListStyle> {
    if let Some(name) = counter_style::custom_ident(cursor) {
        return Some(ListStyle::Named(name));
    }
    match cursor.next()? {
        Token::String(text) => Some(ListStyle::Text(text.as_str().into())),
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => Some(ListStyle::None),
        Token::Function(name) if name == "symbols" => {
            let style = counter_style::symbols(cursor.block(&Token::CloseParen))?;
            Some(ListStyle::Symbols(style.into()))
        }
        _ => None,
    }
}

fn list_position(cursor: &mut Cursor) -> Option<Value> {
    keyword(cursor, &[("inside", Value::Flag(true)), ("outside", Value::Flag(false))])
}

fn list_image(cursor: &mut Cursor) -> Option<Value> {
    image::image(cursor).map(Value::FlowPicture)
}

fn list_style_shorthand(mut cursor: Cursor) -> Parsed {
    let (mut style, mut inside, mut image) = (None, None, None);
    let mut nones = 0;
    while !cursor.is_empty() {
        if keyword(&mut cursor, &[("none", Value::Auto)]).is_some() {
            // Either the type or the image, depending on what else is there.
            nones += 1;
        } else if inside.is_none()
            && let Some(value) = list_position(&mut cursor)
        {
            inside = Some(value);
        } else if image.is_none()
            && let Some(value) = list_image(&mut cursor)
        {
            image = Some(value);
        } else if style.is_none()
            && let Some(value) = list_style(&mut cursor)
        {
            style = Some(value);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    if nones + u8::from(style.is_some()) + u8::from(image.is_some()) > 2 {
        return None;
    }
    if nones > 0 && style.is_none() {
        style = Some(ListStyle::None);
    }
    Some(vec![
        (Longhand::ListStyle, style.map_or(Value::Initial, Value::ListStyle)),
        (Longhand::ListInside, inside.unwrap_or(Value::Initial)),
        (Longhand::ListImage, image.unwrap_or(Value::Initial)),
    ])
}
