use super::PARTS;
use super::Viewport;
use super::custom::{self, CustomProperties, Substitutions};
use super::effects::Overlay;
use super::engine::Key;
use super::functions::Facts;
use super::rollback::{self, Cascaded, Whole};
use crate::corners::Radii;
use crate::cssom::color_text;
use crate::selectors::{CueSelector, PseudoElement, speaks, work};
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::align::{Alignment, Place};
use crate::values::anchor::AnchorStyle;
use crate::values::background::{BackgroundStyle, BoxArea, Shadow, ShadowValue};
use crate::values::border_image::{BorderImagePart, BorderImageStyle};
use crate::values::calc::{Calc, with_lengths, with_signs};
use crate::values::clamp::{Continue, LineClamp};
use crate::values::color::parse_any;
use crate::values::color_space::AnyColor;
use crate::values::columns::{Breaks, ColumnStyle, TogetherLines};
use crate::values::contain::{Containment, ContentVisibility};
use crate::values::container::{ContainerNames, ContainerType};
use crate::values::content::{Content, ContentItem, GeneratedStyle, Quotes};
use crate::values::decoration::{AppliedDecoration, Inset, Lines, TextDecoration, Thickness};
use crate::values::filter::{BlendMode, Filter};
use crate::values::font::{self, Basis, FontOptions};
use crate::values::grid::{GridLine, GridStyle};
use crate::values::image::{Image, ObjectFit};
use crate::values::inline::InitialLetter;
use crate::values::inline::Shift;
use crate::values::link::{self, LinkParameter};
use crate::values::math::{self, MathStyle};
use crate::values::mix::positive;
use crate::values::motion::MotionStyle;
use crate::values::route::Route;
use crate::values::ruby::Role;
use crate::values::scheme::{ColorScheme, Sides, canvas};
use crate::values::scroll::{ScrollPart, ScrollStyle, ScrollValue};
use crate::values::shape::{ClipPath, FlowShape};
use crate::values::svg::{SvgColor, SvgProperty, SvgStyle, SvgValue};
use crate::values::text::{TabSize, TextIndent};
use crate::values::timeline;
use crate::values::transform::{OffsetPosition, Origins, Transform, TransformStyle};
use crate::values::typed::{Measure, Needs};
use crate::values::writing::Orientation;
use crate::values::{
    AspectRatio, BorderStyle, Clear, ClipMargin, Color, CursorPictures, Declaration, Display, FlexStyle,
    FlexWrap, Float, FontFamily, FontStyle, FontUnit, Gauge, Language, Length, LengthPercentage, LineHeight,
    ListStyle, Longhand, MouseCursor, Overflow, PointerEvents, Position, Size, TextAlign, TextStyle,
    UnicodeBidi, Unparsed, UserSelect, Value, VerticalAlign, WhiteSpace, WhiteSpaceTrim, WritingMode,
    parse_property, placed_name,
};
use spook_dom::{Document, NodeId};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

/// One value per side of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T> Edges<T> {
    pub fn each_ref(&self) -> Edges<&T> {
        Edges { top: &self.top, right: &self.right, bottom: &self.bottom, left: &self.left }
    }
}

impl<T: Clone> Edges<T> {
    pub fn all(value: T) -> Self {
        Self { top: value.clone(), right: value.clone(), bottom: value.clone(), left: value }
    }

    pub fn map<U>(&self, f: impl Fn(&T) -> U) -> Edges<U> {
        Edges { top: f(&self.top), right: f(&self.right), bottom: f(&self.bottom), left: f(&self.left) }
    }

    /// Sides count from the top, clockwise.
    pub fn get(&self, side: u8) -> &T {
        match side {
            0 => &self.top,
            1 => &self.right,
            2 => &self.bottom,
            _ => &self.left,
        }
    }

    /// Moves everything to where text in a writing mode sees it.
    fn turn(&mut self, writing: WritingMode) {
        let old = self.clone();
        for side in 0..4 {
            *self.side(side) = old.get(writing.side(side)).clone();
        }
    }

    pub fn side(&mut self, side: u8) -> &mut T {
        match side {
            0 => &mut self.top,
            1 => &mut self.right,
            2 => &mut self.bottom,
            _ => &mut self.left,
        }
    }
}

/// What the colors of the background and of the borders are made of, for those
/// that are made of `currentcolor` and something else, or that scripts see in
/// a color space of their own.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MadeColors {
    background: Option<Rc<[Token]>>,
    borders: Edges<Option<Rc<[Token]>>>,
}

/// What pictures with frames do in a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureMotion {
    Running,
    /// They stay as they are.
    Paused,
    /// They show their first frame.
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    // Inherited.
    pub color: Color,
    /// How scripts see it, if that says more than the color as it is shown.
    pub(super) written_color: Option<Rc<str>>,
    /// The color of the `<body>` around this in quirks mode, which tables have:
    /// <https://quirks.spec.whatwg.org/#the-tables-inherit-color-from-body-quirk>
    pub(super) body_color: Option<Color>,
    pub font_size: f32,
    /// Whether the size comes from a keyword, however far up.
    pub keyword_size: bool,
    pub font_weight: f32,
    /// In percent.
    pub font_stretch: f32,
    /// `None` is the default.
    pub font_options: Option<Rc<FontOptions>>,
    pub font_style: FontStyle,
    pub font_family: Rc<[FontFamily]>,
    pub line_height: LineHeight,
    /// Whether text runs from right to left.
    pub rtl: bool,
    pub writing: WritingMode,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    pub white_space_trim: WhiteSpaceTrim,
    pub text: TextStyle,
    pub math: MathStyle,
    pub list_style: ListStyle,
    pub list_inside: bool,
    pub list_image: Option<Rc<Image<LengthPercentage>>>,
    pub quotes: Quotes,
    pub visible: bool,
    pub text_indent: TextIndent,
    pub together: TogetherLines,
    pub table: TableStyle,
    pub pointer_events: PointerEvents,
    pub touch_action: &'static str,
    pub(crate) resize: &'static str,
    /// `None` defers inheritance on ::scroll-marker to its generated group.
    pub interactivity_inert: Option<bool>,
    /// The computed value stays `auto` even when a parent prevents selection.
    pub user_select: UserSelect,
    pub used_user_select: UserSelect,
    pub(super) in_editor: bool,
    /// Whether this holds options that pages can style, or is in what does: the
    /// picker of a `<select>` with `appearance: base-select`, or the list itself.
    pub in_base_list: bool,
    pub color_scheme: ColorScheme,
    pub(crate) forced_color_adjust: &'static str,
    forced_colors: bool,
    system_text: bool,
    system_background: bool,
    /// Whether that makes the element dark.
    pub dark: bool,
    pub cursor: MouseCursor,
    pub cursor_pictures: Option<CursorPictures>,
    /// The lines on the text in this box, those of outer elements first. They
    /// are not inherited but apply to nearly all descendants.
    pub decorations: Option<Rc<[AppliedDecoration]>>,
    pub text_shadows: Option<Rc<[Shadow]>>,
    /// The colors of the thumb and the track of scrollbars, if not the usual.
    pub scrollbar_color: Option<Rc<[Color; 2]>>,
    pub(crate) custom: CustomProperties,
    /// How much larger the lengths here are than they were written.
    pub scale: f32,
    /// How much larger all of this is drawn on top of that, in SVG.
    pub outer_scale: f32,
    /// Whether this is of the outermost element.
    pub is_root: bool,
    /// Only some of these are inherited.
    pub svg: SvgStyle,
    // Not inherited.
    /// The element's own `zoom`.
    pub zoom: f32,
    /// Whether a control looks like the system's.
    pub appearance: bool,
    /// Whether `::-webkit-inner-spin-button` hides the arrows of a number.
    pub hides_steps: bool,
    /// Whether round corners are only part of that look, and no style that
    /// scripts hear of.
    pub has_native_corners: bool,
    pub gauge: Gauge,
    /// What the page says about its parts, unless it looks like the system's.
    pub gauge_look: Option<Rc<GaugeLook>>,
    /// The word for that, which scripts can read.
    pub appearance_name: &'static str,
    pub field_sizing_content: bool,
    pub interpolate_size: bool,
    pub display: Display,
    /// What this is in the layout of ruby.
    pub role: Role,
    /// Whether children become parts of a line, as they do in ruby.
    pub inlinifies: bool,
    /// Whether children become blocks, as they do in a flex or grid container.
    pub blockifies: bool,
    /// Whether this is itself a child of a flex or grid container.
    pub is_item: bool,
    /// Whether `display` is only that of a block because of `position` or so.
    pub was_inline: bool,
    /// What was asked for as `float`, which does nothing for an item.
    pub told_float: Float,
    /// Whether `float` and `clear` were told by where lines start and end.
    pub told_by_lines: [bool; 2],
    /// Whether this is for a pseudo-element like `::after`, which is not part of
    /// the element's own box, wherever it is.
    pub is_part: bool,
    /// Whether this is on top of the page, where only the window is around it.
    pub is_on_top: bool,
    pub position: Position,
    /// `None` is `auto`.
    pub z_index: Option<i32>,
    /// `clip: rect()`, from the top left corner of the border box. Edges that
    /// are `None` follow the box.
    pub clip: Option<Rc<[Option<f32>; 4]>>,
    pub opacity: f32,
    pub float: Float,
    pub clear: Clear,
    pub unicode_bidi: UnicodeBidi,
    pub vertical_align: VerticalAlign,
    /// Whether the first line loses what is above its text, and the last one
    /// what is below.
    pub text_box_trim: [bool; 2],
    /// Only for `::first-letter`. `None` is `normal`.
    pub initial_letter: Option<InitialLetter>,
    /// Whether the margins that touch the top of the content go away, and those
    /// that touch the bottom.
    pub margin_trim: [bool; 2],
    pub background_color: Color,
    /// Whether the color of the background, and those of the borders, are
    /// `currentcolor`.
    pub(super) background_follows: bool,
    pub(super) borders_follow: Edges<bool>,
    pub(super) made_colors: Option<Rc<MadeColors>>,
    pub background: Rc<BackgroundStyle>,
    pub object_fit: ObjectFit,
    /// `None` is the center.
    pub object_position: Option<Rc<[LengthPercentage; 2]>>,
    /// The part of an element's picture that takes the place of all of it.
    pub object_view_box: Option<Rc<ClipPath<LengthPercentage>>>,
    pub(super) origins: Option<Rc<Origins>>,
    pub border_image: Option<Rc<BorderImageStyle>>,
    pub anchor: Option<Rc<AnchorStyle>>,
    /// From the topmost to the lowest.
    pub shadows: Option<Rc<[Shadow]>>,
    pub outline: Option<Rc<Outline>>,
    pub transform: Option<Rc<TransformStyle>>,
    /// Whether `isolation` or `will-change` asks for a stacking context.
    pub isolated: bool,
    pub clip_path: Option<Rc<ClipPath<LengthPercentage>>>,
    /// What text flows around if this floats, if not the margin box, and how
    /// far away it stays.
    pub shape: Option<Rc<FlowShape>>,
    pub mask: Option<Rc<BackgroundStyle>>,
    /// Its animations and transitions, if it says anything about them.
    pub motion: Option<Rc<MotionStyle>>,
    pub decoration: Option<Rc<TextDecoration>>,
    pub filters: Option<Arc<[Filter<f32>]>>,
    /// The same for what is behind the box.
    pub backdrop_filters: Option<Arc<[Filter<f32>]>>,
    pub blend_mode: BlendMode,
    pub clamp: Option<Rc<LineClamp>>,
    /// The same as it was declared, even if the box is not one that it works on.
    pub(crate) declared_clamp: Option<Rc<LineClamp>>,
    pub columns: Option<Rc<ColumnStyle>>,
    pub breaks: Breaks,
    /// The name of the pages that this is on, from an element around it if it
    /// has none itself.
    pub page: Option<Rc<str>>,
    /// Whether `display` is `-webkit-box`, and whether that is vertical.
    pub(super) legacy_box: bool,
    pub(super) vertical_box: bool,
    /// What the other old properties say.
    pub(super) old_box: Option<Rc<super::old_box::OldBox>>,
    /// The same as `flex` as it was declared, if the old properties count instead.
    pub(crate) declared_flex: Option<Rc<FlexStyle>>,
    contain: Containment,
    pub(crate) content_visibility: ContentVisibility,
    pub container_type: ContainerType,
    pub container_name: ContainerNames,
    /// The width and height of the content if it does not count, as declared.
    pub(crate) contain_intrinsic: [Option<f32>; 2],
    /// Which of these an earlier size comes before.
    pub(crate) remembers: [bool; 2],
    /// Those earlier sizes, while they are in use.
    pub(super) remembered: [Option<f32>; 2],
    /// Whether the element around it has it in a 3D space.
    is_in_space: bool,
    /// Whether it is too far away for its `content-visibility: auto`.
    pub(super) is_far: bool,
    pub will_change: WillChange,
    /// All that `will-change` says. `None` is `auto`.
    pub(crate) will_change_text: Option<Rc<str>>,
    pub margin: Edges<Size>,
    pub padding: Edges<LengthPercentage>,
    /// Zero wherever the border style is `none`.
    pub border_width: Edges<f32>,
    /// The same with those that do not show, for children and animations.
    pub(crate) told_border_width: Edges<f32>,
    pub border_style: Edges<BorderStyle>,
    pub border_color: Edges<Color>,
    /// Horizontal and vertical, clockwise from the top left corner.
    pub border_radius: [[LengthPercentage; 2]; 4],
    /// Superellipse parameters, in the same order as `border_radius`.
    pub corner_shape: [f32; 4],
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub clip_margin: ClipMargin,
    /// Whether lines that do not fit end in an ellipsis.
    pub ellipsis: bool,
    /// The same, whether or not anything is cut off.
    pub wants_ellipsis: bool,
    /// The specified string, including an explicitly empty marker.
    pub overflow_marker: Option<Rc<str>>,
    pub link_parameters: Option<Rc<[LinkParameter]>>,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: Size,
    pub max_height: Size,
    pub border_box: bool,
    pub aspect_ratio: AspectRatio,
    /// Whether only the first row decides how wide the columns are.
    pub fixed_table: bool,
    /// `top`, `right`, `bottom` and `left`.
    pub inset: Edges<Size>,
    pub flex: FlexStyle,
    /// Shared, as most elements have nothing to do with grids.
    pub grid: Rc<GridStyle>,
    pub generated: Rc<GeneratedStyle>,
    pub scroll: Rc<ScrollStyle>,
    /// Styles of the element's pseudo-elements.
    pub parts: Option<Rc<Parts>>,
    /// The style on the page, if this one is turned.
    pub upright: Option<Rc<Self>>,
    /// Whether it asked for something of its parent's style that others do not.
    pub(super) copies_parent: bool,
    /// Whether it depends on attributes through `attr()`.
    pub(super) asks_attributes: bool,
    /// Whether it depends on how many siblings there are, and where.
    pub(super) counts_siblings: bool,
}

/// What a table passes on to its parts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TableStyle {
    pub collapse: bool,
    /// Between cells, horizontally and vertically.
    pub spacing: [f32; 2],
    pub caption_bottom: bool,
    /// Whether `visibility: collapse` takes a row or column away.
    pub collapsed: bool,
    /// Whether empty cells show no borders and backgrounds.
    pub hide_empty: bool,
}

/// Sparse overrides on a WebVTT tag. Unspecified properties keep the
/// surrounding cue's style, including emphasis from the cue text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CueStyle {
    /// None inherits the enclosing node's visibility.
    pub visible: Option<bool>,
    /// Group opacity, at the same precision as document CSS.
    pub opacity: Option<f32>,
    pub spaces: Option<crate::text::Spaces>,
    pub wraps: Option<bool>,
    pub color: Option<Color>,
    pub background: Option<Color>,
    pub weight: Option<u16>,
    pub slant: Option<FontStyle>,
    pub underline: Option<bool>,
}

type CueRules = Rc<[super::cue::Rule]>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CueClasses(pub(super) Option<CueRules>, pub(super) super::cue::Layers);

impl CueClasses {
    /// Apply matching declarations to one node, after inheriting from its parent.
    pub fn apply(&self, result: CueStyle, language: &str, classes: &[String]) -> CueStyle {
        self.apply_node(result, language, classes, None)
    }

    pub fn apply_node(
        &self,
        result: CueStyle,
        language: &str,
        classes: &[String],
        voice: Option<&str>,
    ) -> CueStyle {
        self.apply_timed(result, language, classes, voice, None)
    }

    pub fn apply_timed(
        &self,
        result: CueStyle,
        language: &str,
        classes: &[String],
        voice: Option<&str>,
        past: Option<bool>,
    ) -> CueStyle {
        self.apply_tag(result, "", language, classes, voice, past)
    }

    /// A type selector matches the current WebVTT node only. An empty
    /// name denotes the unnamed root list or untagged timed text.
    pub fn apply_tag(
        &self,
        mut result: CueStyle,
        tag: &str,
        language: &str,
        classes: &[String],
        voice: Option<&str>,
        past: Option<bool>,
    ) -> CueStyle {
        let Some(rules) = &self.0 else { return result };
        let has_class = |name: &Rc<str>| classes.iter().any(|class| class.as_str() == name.as_ref());
        for (_, selector, _, value, media, _) in rules.iter() {
            if media.is_some() {
                continue;
            }
            let Some(selector) = selector else { continue };
            let matches = match selector {
                CueSelector::Past => past == Some(true),
                CueSelector::Future => past == Some(false),
                CueSelector::Tag { name, class } => {
                    tag == name.as_ref() && class.as_ref().is_none_or(has_class)
                }
                CueSelector::Class(name) => has_class(name),
                CueSelector::Language(ranges) => ranges.iter().any(|range| speaks(language, range)),
                CueSelector::Voice { name, ignore_case } => voice.is_some_and(|speaker| {
                    if *ignore_case { speaker.eq_ignore_ascii_case(name) } else { speaker == name.as_ref() }
                }),
            };
            if matches {
                result.visible = value.visible.or(result.visible);
                result.color = value.color.or(result.color);
                result.background = value.background.or(result.background);
                result.weight = value.weight.or(result.weight);
                result.slant = value.slant.or(result.slant);
                result.underline = value.underline.or(result.underline);
            }
        }
        result
    }

    pub fn resolve(&self, groups: &[Vec<String>]) -> CueStyle {
        groups.iter().fold(CueStyle::default(), |parent, group| self.apply(parent, "", group))
    }
}

/// The rules of a `::first-line`, and how strong each declaration is.
pub(super) type LineRules = Rc<[(Key, Declaration)]>;

/// How an element looks on the first line of a block that it is in, or that it
/// is itself. Whether it has a part in that line is up to layout, as the first
/// line of a block can also be that of blocks around it:
/// <https://drafts.csswg.org/css-pseudo-4/#first-line-pseudo>
#[derive(Clone, Debug, PartialEq)]
pub struct FirstLines {
    /// The rules of each block that this may have the first line of, from the
    /// inside out.
    pub(super) rules: Vec<LineRules>,
    /// The style for the first line of the innermost block, that for one which
    /// is also the first of the next one, and so on. Those of blocks are for the
    /// part of the line that goes around all in it, and have the one around that
    /// as a `first_line` of their own.
    pub(super) styles: Vec<Rc<ComputedStyle>>,
}

impl FirstLines {
    /// The style for the first line of this many blocks in each other.
    pub fn of(&self, blocks: usize) -> Option<&Rc<ComputedStyle>> {
        self.styles.get(blocks.min(self.styles.len()).checked_sub(1)?)
    }
}

/// The styles of pseudo-elements that some rule mentions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    pub before: Option<Rc<ComputedStyle>>,
    pub after: Option<Rc<ComputedStyle>>,
    pub marker: Option<Rc<ComputedStyle>>,
    pub first_letter: Option<Rc<ComputedStyle>>,
    pub first_line: Option<Rc<ComputedStyle>>,
    /// How the element looks on the first lines of the blocks that it is in.
    pub lines: Option<Rc<FirstLines>>,
    pub placeholder: Option<Rc<ComputedStyle>>,
    /// Only of something that is on top of the page.
    pub backdrop: Option<Rc<ComputedStyle>>,
    /// Only of a `<details>`. Its own pseudo-elements are among its parts.
    pub details_content: Option<Rc<ComputedStyle>>,
    /// Only of a `<select>` with a button, even if the host shows its options.
    pub picker: Option<Rc<ComputedStyle>>,
    pub picker_icon: Option<Rc<ComputedStyle>>,
    /// Only of an `<option>`.
    pub checkmark: Option<Rc<ComputedStyle>>,
    /// Only of an `<input type=file>`.
    pub file_button: Option<Rc<ComputedStyle>>,
    /// Only of an `<input type=range>`.
    pub slider_track: Option<Rc<ComputedStyle>>,
    pub slider_thumb: Option<Rc<ComputedStyle>>,
    pub scroll_marker: Option<Rc<ComputedStyle>>,
    pub scroll_marker_group: Option<Rc<ComputedStyle>>,
    pub column_marker: Option<Rc<ComputedStyle>>,
    pub current_column_marker: Option<Rc<ComputedStyle>>,
    /// Number of generated columns and the selected zero-based index.
    pub marker_columns: (usize, Option<usize>),
    pub cue: Option<Rc<ComputedStyle>>,
    /// Without an explicit size, WebVTT sizes text relative to the video.
    pub cue_sized: bool,
    /// Explicit ::cue family overrides the caption renderer's default face.
    pub cue_family: bool,
    pub cue_line_height: bool,
    pub cue_classes: CueClasses,
}

/// How the parts of a `<progress>` or `<meter>` look, as far as a page says so.
#[derive(Clone, Debug, PartialEq)]
pub struct GaugeLook {
    /// All of it.
    pub rail: Option<ComputedStyle>,
    /// What is reached, by how good that is. A `<progress>` only has the first.
    pub values: [Option<ComputedStyle>; 3],
}

/// How scroll bars look, as far as a page says so with `::-webkit-scrollbar`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarLook {
    /// Across and down, like the next one.
    pub is_hidden: [bool; 2],
    pub thickness: [Option<f32>; 2],
    pub thumb: Option<Rc<ComputedStyle>>,
    /// The color of the thumb while the mouse is there.
    pub hovered: Option<Color>,
    pub track: Option<Color>,
}

/// A line around a box that takes up no space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub width: f32,
    pub style: BorderStyle,
    /// Whether the style is up to us, which is a solid line.
    pub is_auto: bool,
    /// `None` is the color of the text.
    pub color: Option<Color>,
    pub offset: f32,
}

impl Default for Outline {
    fn default() -> Self {
        Self { width: MEDIUM_BORDER, style: BorderStyle::None, is_auto: false, color: None, offset: 0.0 }
    }
}

/// What changes that are announced to come already do to a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WillChange {
    pub stacks: bool,
    pub contains: bool,
    /// Like any `position` other than `static`.
    pub is_placed: bool,
    /// Like any filter, which inline boxes can have as well.
    pub is_filtered: bool,
    /// Like any `z-index` other than `auto`.
    pub z_index: bool,
    /// Whether filters inside do not see what is behind it.
    pub isolates: bool,
}

/// Parts of the initial style that would otherwise be allocated for every
/// element.
#[derive(Clone)]
struct Shared {
    font_family: Rc<[FontFamily]>,
    custom: CustomProperties,
    grid: Rc<GridStyle>,
    background: Rc<BackgroundStyle>,
    generated: Rc<GeneratedStyle>,
    scroll: Rc<ScrollStyle>,
    disc: Rc<str>,
}

thread_local! {
    static ROOT_CONTENT: Rc<GeneratedStyle> = Rc::new(GeneratedStyle {
        view_name: Some("root".into()),
        ..GeneratedStyle::default()
    });
    static SHARED: Shared = Shared {
        font_family: Rc::new([FontFamily::Serif]),
        custom: CustomProperties::default(),
        grid: Rc::default(),
        background: Rc::default(),
        generated: Rc::default(),
        scroll: Rc::default(),
        disc: "disc".into(),
    };
}

impl Default for ComputedStyle {
    fn default() -> Self {
        let Shared { font_family, custom, grid, background, generated, scroll, disc } =
            SHARED.with(Clone::clone);
        Self {
            color: Color::BLACK,
            font_size: 16.0,
            keyword_size: true,
            font_weight: 400.0,
            font_stretch: 100.0,
            font_options: None,
            font_style: FontStyle::Normal,
            font_family,
            line_height: LineHeight::Normal,
            rtl: false,
            writing: WritingMode::HorizontalTb,
            text_align: TextAlign::Start,
            white_space: WhiteSpace::NORMAL,
            white_space_trim: WhiteSpaceTrim::NONE,
            text: TextStyle::default(),
            math: MathStyle::default(),
            list_style: ListStyle::Named(disc),
            list_inside: false,
            list_image: None,
            quotes: Quotes::Auto,
            visible: true,
            text_indent: TextIndent::default(),
            table: TableStyle::default(),
            pointer_events: PointerEvents::Auto,
            touch_action: "auto",
            resize: "none",
            interactivity_inert: Some(false),
            user_select: UserSelect::Auto,
            used_user_select: UserSelect::Text,
            in_editor: false,
            in_base_list: false,
            color_scheme: ColorScheme::default(),
            forced_color_adjust: "auto",
            forced_colors: false,
            system_text: false,
            written_color: None,
            body_color: None,
            system_background: false,
            dark: false,
            cursor: MouseCursor::Auto,
            cursor_pictures: None,
            appearance: false,
            hides_steps: false,
            has_native_corners: false,
            gauge: Gauge::None,
            gauge_look: None,
            appearance_name: "none",
            field_sizing_content: false,
            interpolate_size: false,
            decorations: None,
            decoration: None,
            filters: None,
            backdrop_filters: None,
            blend_mode: BlendMode::Normal,
            text_shadows: None,
            scrollbar_color: None,
            custom,
            scale: 1.0,
            outer_scale: 1.0,
            is_root: false,
            svg: SvgStyle::default(),
            zoom: 1.0,
            display: Display::Inline,
            role: Role::None,
            inlinifies: false,
            blockifies: false,
            is_item: false,
            was_inline: false,
            told_float: Float::None,
            told_by_lines: [false; 2],
            is_part: false,
            is_on_top: false,
            position: Position::Static,
            z_index: None,
            clip: None,
            opacity: 1.0,
            float: Float::None,
            clear: Clear::default(),
            unicode_bidi: UnicodeBidi::Normal,
            vertical_align: VerticalAlign::default(),
            text_box_trim: [false; 2],
            initial_letter: None,
            margin_trim: [false; 2],
            background_color: Color::TRANSPARENT,
            background_follows: false,
            borders_follow: Edges::all(true),
            made_colors: None,
            background,
            object_fit: ObjectFit::Fill,
            together: TogetherLines::default(),
            object_position: None,
            object_view_box: None,
            origins: None,
            border_image: None,
            anchor: None,
            shadows: None,
            outline: None,
            transform: None,
            isolated: false,
            clip_path: None,
            shape: None,
            mask: None,
            motion: None,
            clamp: None,
            declared_clamp: None,
            columns: None,
            breaks: Breaks::default(),
            page: None,
            legacy_box: false,
            vertical_box: false,
            old_box: None,
            declared_flex: None,
            contain: Containment::default(),
            content_visibility: ContentVisibility::default(),
            container_type: ContainerType::default(),
            container_name: None,
            contain_intrinsic: [None; 2],
            remembers: [false; 2],
            remembered: [None; 2],
            is_far: false,
            is_in_space: false,
            will_change: WillChange::default(),
            will_change_text: None,
            margin: Edges::all(Size::Fixed(LengthPercentage::ZERO)),
            padding: Edges::all(LengthPercentage::ZERO),
            border_width: Edges::all(0.0),
            told_border_width: Edges::all(MEDIUM_BORDER),
            border_style: Edges::all(BorderStyle::None),
            border_color: Edges::all(Color::BLACK),
            border_radius: [const { [LengthPercentage::ZERO; 2] }; 4],
            corner_shape: [1.0; 4],
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            clip_margin: ClipMargin::default(),
            ellipsis: false,
            wants_ellipsis: false,
            overflow_marker: None,
            link_parameters: None,
            width: Size::Auto,
            height: Size::Auto,
            min_width: Size::Auto,
            min_height: Size::Auto,
            max_width: Size::Auto,
            max_height: Size::Auto,
            border_box: false,
            aspect_ratio: AspectRatio::AUTO,
            fixed_table: false,
            inset: Edges::all(Size::Auto),
            flex: FlexStyle::default(),
            grid,
            generated,
            scroll,
            parts: None,
            upright: None,
            copies_parent: false,
            asks_attributes: false,
            counts_siblings: false,
        }
    }
}

/// `border-width: medium`, the initial value. It only shows once a border
/// style other than `none` is set.
/// The most elements whose lines a text can have.
const MAX_DECORATIONS: usize = 32;
const MEDIUM_BORDER: f32 = 3.0;

/// What a piece of text asks for, in CSS terms.
#[derive(Clone, Debug, PartialEq)]
pub struct FontRequest {
    pub families: Rc<[FontFamily]>,
    pub weight: u16,
    pub style: FontStyle,
    /// How wide the letters are, in percent.
    pub stretch: u16,
    pub options: Option<Rc<FontOptions>>,
    pub language: Language,
    /// Pixels per em.
    pub size: f32,
    /// Added after every letter and every space.
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// Which letters stand upright, if this is for vertical lines that are
    /// aligned at their middle.
    pub vertical: Option<Orientation>,
}

/// Measures a unit of a font, in pixels. The height of a line is that of
/// `line-height: normal`.
pub type FontUnits<'a> = &'a dyn Fn(&FontRequest, FontUnit) -> f32;

struct Context<'a> {
    parent: &'a ComputedStyle,
    /// The font that units are measured in.
    font: FontRequest,
    line_height: LineHeight,
    units: FontUnits<'a>,
    root_font_size: f32,
    /// How much larger lengths get.
    zoom: f32,
    /// `None` for the root element itself.
    root: Option<&'a ComputedStyle>,
    viewport: Viewport,
    is_vertical: bool,
    /// The size of containers. Without this it is that of the window.
    containers: Option<&'a dyn Fn() -> [f32; 2]>,
}

impl Context<'_> {
    /// What is left of a declaration that waited for the size of units.
    fn signed(&self, unparsed: &Unparsed, property: Longhand, font_size: f32) -> Value {
        // Zoom comes to what is left.
        let result = |length: &Length| self.length(length, font_size).resolve(1.0) / self.zoom;
        let is_known = |d: &Declaration| d.property == property && !matches!(d.value, Value::Unparsed(_));
        let read = |tokens: Vec<Token>| {
            let mut longhands = Vec::new();
            parse_property(&unparsed.property, Cursor::new(&tokens), false, &mut longhands);
            longhands.into_iter().rev().find(is_known).map(|known| known.value)
        };
        with_signs(&unparsed.tokens, &result)
            .and_then(read)
            .or_else(|| with_lengths(&unparsed.tokens, &result).and_then(read))
            .unwrap_or(Value::Unset)
    }

    fn font_unit(&self, unit: FontUnit, font: &FontRequest, line: LineHeight) -> f32 {
        match (unit, line) {
            (FontUnit::Line, LineHeight::Number(n)) => n * font.size,
            (FontUnit::Line, LineHeight::Px(height)) => height,
            _ => {
                let mut font = FontRequest { letter_spacing: 0.0, word_spacing: 0.0, ..font.clone() };
                // Fonts round some of these, so that the zoom comes last.
                font.size /= self.zoom;
                (self.units)(&font, unit) * self.zoom
            }
        }
    }

    /// How large something is in the first font, in ems.
    fn aspect(&self, basis: Basis) -> f32 {
        let mut font = self.font.clone();
        font::change(&mut font.options, |own| own.adjust = None);
        font.size = font.size.max(1.0);
        let unit = match basis {
            Basis::ExHeight => FontUnit::X,
            Basis::CapHeight => FontUnit::Capital,
            Basis::ChWidth => FontUnit::Zero,
            // Known gap: these are not always as high as they are wide.
            Basis::IcWidth | Basis::IcHeight => FontUnit::Ideograph,
        };
        self.font_unit(unit, &font, LineHeight::Normal) / font.size
    }

    /// Resolves everything but percentages.
    /// The same as a part of something else.
    fn leaf(&self, length: &Length, font_size: f32) -> Length {
        match self.length(length, font_size) {
            LengthPercentage::Px(n) => Length::Px(n),
            LengthPercentage::Percent(n) => Length::Percent(n),
            LengthPercentage::Calc(calc) => match &*calc {
                Calc::Length(function @ Length::Anchor(_)) => function.clone(),
                _ => Length::Calc(calc),
            },
        }
    }

    fn length(&self, length: &Length, font_size: f32) -> LengthPercentage {
        let [width, height] = [self.viewport.width, self.viewport.height].map(|side| side * self.zoom);
        LengthPercentage::Px(match *length {
            Length::Px(n) => n * self.zoom,
            Length::Em(n) => n * font_size,
            Length::Rem(n) => n * self.root_font_size,
            Length::Font(n, unit) => n * self.font_unit(unit, &self.font, self.line_height),
            Length::RootFont(n, unit) => match self.root {
                Some(root) => {
                    n * self.font_unit(unit, &root.font(), root.line_height) / root.scale * self.zoom
                }
                None => n * self.font_unit(unit, &self.font, self.line_height),
            },
            Length::Vw(n) => n * width / 100.0,
            Length::Vh(n) => n * height / 100.0,
            Length::Vi(n) => n * if self.is_vertical { height } else { width } / 100.0,
            Length::Vb(n) => n * if self.is_vertical { width } else { height } / 100.0,
            Length::Vmin(n) => n * width.min(height) / 100.0,
            Length::Vmax(n) => n * width.max(height) / 100.0,
            Length::Container(n, unit) => {
                let size = self.containers.map_or([width, height], |size| size().map(|n| n * self.zoom));
                n * unit.of(size, self.is_vertical) / 100.0
            }
            Length::Percent(n) => return LengthPercentage::Percent(n),
            Length::Anchor(ref function) => {
                let function = function.with_fallback(|fallback| self.leaf(fallback, font_size));
                return LengthPercentage::Calc(Calc::Length(Length::Anchor(function.into())).into());
            }
            Length::Calc(ref calc) => {
                let calc = calc.map(&|leaf| self.leaf(leaf, font_size));
                if calc.is_nan() {
                    return LengthPercentage::ZERO;
                }
                let calc = LengthPercentage::Calc(calc.into());
                return if calc.has_percentage() { calc } else { LengthPercentage::Px(calc.resolve(0.0)) };
            }
        })
    }
}

fn initial_columns(zoom: f32) -> ColumnStyle {
    let mut columns = ColumnStyle::default();
    columns.rule.width = columns.rule.width.map(|w| w * zoom);
    columns.row_rule.width = columns.rule.width.clone();
    columns
}

impl Longhand {
    /// Whether elements take this from the one around them.
    pub(super) fn is_inherited(self) -> bool {
        matches!(
            self,
            Self::Color
                | Self::Direction
                | Self::FontSize
                | Self::FontWeight
                | Self::FontStyle
                | Self::FontFamily
                | Self::FontStretch
                | Self::FontFeatures(_)
                | Self::FontVariations
                | Self::FontPalette
                | Self::FontLanguage
                | Self::FontSynthesis(_)
                | Self::FontOpticalSizing
                | Self::FontSizeAdjust
                | Self::FontSmoothing
                | Self::LineHeight
                | Self::TextAlign
                | Self::WhiteSpaceCollapse
                | Self::TextWrapMode
                | Self::TextWrapStyle
                | Self::LetterSpacing
                | Self::WordSpacing
                | Self::TextTransform
                | Self::MathStyle
                | Self::MathShift
                | Self::MathDepth
                | Self::TabSize
                | Self::OverflowWrap
                | Self::WordBreak
                | Self::LineBreak
                | Self::TextAutospace
                | Self::Hyphens
                | Self::HyphenateCharacter
                | Self::TextJustify
                | Self::TextAlignLast
                | Self::ListStyle
                | Self::ListInside
                | Self::BorderCollapse
                | Self::BorderSpacing
                | Self::CaptionSide
                | Self::EmptyCells
                | Self::ListImage
                | Self::Quotes
                | Self::Visibility
                | Self::TextIndent
                | Self::PointerEvents
                | Self::Interactivity
                | Self::ColorScheme
                | Self::ForcedColorAdjust
                | Self::Cursor
                | Self::TextShadow
                | Self::UnderlineOffset
                | Self::UnderlinePosition
                | Self::SkipInk
                | Self::Ruby(_)
                | Self::EmphasisStyle
                | Self::EmphasisColor
                | Self::EmphasisPosition
                | Self::WritingMode
                | Self::TextOrientation
                | Self::TextCombine
                | Self::TextBoxEdge
                | Self::Scroll(ScrollPart::BarColor)
        ) || matches!(self, Self::Svg(property) if property.is_inherited())
    }
}

impl ComputedStyle {
    /// Adjust at paint time so descendants opting out inherit the author color.
    pub fn text_paint(&self) -> Color {
        if self.forced_colors && self.forced_color_adjust == "auto" && !self.system_text {
            Color { a: self.color.a, ..canvas(self.dark)[1] }
        } else {
            self.color
        }
    }

    /// The track and the thumb of a slider, as far as they look like the page says.
    /// A thumb has to have `appearance: none` for that, as in other browsers.
    pub fn slider_parts(&self) -> [Option<&Rc<Self>>; 2] {
        let Some(parts) = self.parts.as_deref() else { return [None; 2] };
        [parts.slider_track.as_ref(), parts.slider_thumb.as_ref().filter(|thumb| !thumb.appearance)]
    }

    /// The colors of the track and the thumb of a slider that looks like usual.
    pub fn slider_colors(&self, disabled: bool) -> [Color; 2] {
        let accent = |usual| self.accent().unwrap_or(usual);
        match (self.dark, disabled) {
            (false, false) => [Color::rgb(195, 199, 205), accent(Color::rgb(0, 117, 255))],
            (true, false) => [Color::rgb(100, 105, 113), accent(Color::rgb(100, 174, 255))],
            (false, true) => [Color::rgb(222, 224, 228), Color::rgb(157, 162, 169)],
            (true, true) => [Color::rgb(72, 76, 82), Color::rgb(133, 139, 146)],
        }
    }

    /// The color for controls, or `None` for the usual one. Nothing shines
    /// through, as it goes by what is behind a page:
    /// <https://drafts.csswg.org/css-ui-4/#widget-accent>
    pub fn accent(&self) -> Option<Color> {
        match self.svg.get(SvgProperty::AccentColor)? {
            SvgValue::Color(color) => Some(color.resolve(self.color)?.over(canvas(self.dark)[0])),
            _ => None,
        }
    }

    /// What the colors of the system go by.
    pub fn sides(&self) -> Sides {
        Sides { dark: self.dark, accent: self.accent() }
    }

    pub fn background_paint(&self) -> Color {
        if self.forced_colors && self.forced_color_adjust == "auto" && !self.system_background {
            Color { a: self.background_color.a, ..canvas(self.dark)[0] }
        } else {
            self.background_color
        }
    }

    /// Resolve inherited SVG paint on the consuming element. A paint server
    /// calls this only for its fallback when the resource cannot be used.
    pub fn svg_paint(&self, paint: &SvgColor) -> Option<Color> {
        match paint {
            SvgColor::Current => Some(self.text_paint()),
            SvgColor::Color(_) | SvgColor::Derived(_) | SvgColor::Exact(_)
                if self.forced_colors && self.forced_color_adjust == "auto" =>
            {
                Some(Color { a: paint.resolve(self.color)?.a, ..canvas(self.dark)[1] })
            }
            _ => paint.resolve(self.color),
        }
    }

    /// Forced colors affect paint, leaving the computed rule colors intact.
    pub fn gap_rule_color(&self, color: Option<Color>) -> Color {
        match color {
            None => self.text_paint(),
            Some(_) if self.forced_colors && self.forced_color_adjust == "auto" => canvas(self.dark)[1],
            Some(color) => color,
        }
    }

    /// Whether macOS is not to draw letters thicker than the font has them.
    pub fn set_thin(&mut self, is_thin: bool) {
        let smoothing = if is_thin { font::Smoothing::Antialiased } else { font::Smoothing::Auto };
        if is_thin || self.font_options.is_some() {
            font::change(&mut self.font_options, |own| own.smoothing = smoothing);
        }
    }

    /// A style with `parent`'s inherited properties and initial values for the
    /// rest. Also the style of anonymous boxes.
    pub fn inheriting(parent: &Self) -> Self {
        Self {
            color: parent.color,
            written_color: parent.written_color.clone(),
            body_color: parent.body_color,
            system_text: parent.system_text,
            font_size: parent.font_size,
            keyword_size: parent.keyword_size,
            font_weight: parent.font_weight,
            font_stretch: parent.font_stretch,
            font_options: parent.font_options.clone(),
            font_style: parent.font_style,
            font_family: parent.font_family.clone(),
            line_height: parent.line_height,
            rtl: parent.rtl,
            interpolate_size: parent.interpolate_size,
            writing: parent.writing,
            text_align: parent.text_align,
            white_space: parent.white_space,
            text: parent.text.clone(),
            math: parent.math,
            list_style: parent.list_style.clone(),
            list_inside: parent.list_inside,
            list_image: parent.list_image.clone(),
            quotes: parent.quotes.clone(),
            visible: parent.visible,
            text_indent: parent.text_indent.clone(),
            together: parent.together,
            table: parent.table,
            pointer_events: parent.pointer_events,
            interactivity_inert: parent.interactivity_inert,
            used_user_select: match parent.used_user_select {
                UserSelect::None | UserSelect::All => parent.used_user_select,
                _ => UserSelect::Text,
            },
            in_editor: parent.in_editor,
            in_base_list: parent.in_base_list,
            color_scheme: parent.color_scheme.clone(),
            forced_color_adjust: parent.forced_color_adjust,
            forced_colors: parent.forced_colors,
            dark: parent.dark,
            cursor: parent.cursor,
            cursor_pictures: parent.cursor_pictures.clone(),
            page: parent.page.clone(),
            decorations: parent.decorations.clone(),
            text_shadows: parent.text_shadows.clone(),
            scrollbar_color: parent.scrollbar_color.clone(),
            custom: parent.custom.inherited(),
            scale: parent.scale,
            outer_scale: parent.outer_scale,
            svg: parent.svg.inherit(),
            ..Self::default()
        }
    }

    /// Whether pictures turn the way that the camera says:
    /// <https://drafts.csswg.org/css-images-3/#the-image-orientation>
    pub fn turns_pictures(&self) -> bool {
        self.svg.word(crate::svg::SvgProperty::ImageOrientation) != "none"
    }

    /// Whether pictures with frames move:
    /// <https://drafts.csswg.org/css-image-animation-1/#image-animation>
    ///
    /// Known gap: those that are `running` move along with all others.
    pub fn picture_motion(&self) -> PictureMotion {
        match self.svg.word(crate::svg::SvgProperty::ImageAnimation) {
            "paused" => PictureMotion::Paused,
            "stopped" => PictureMotion::Stopped,
            _ => PictureMotion::Running,
        }
    }

    /// Whether the pixels of pictures keep their edges when those are scaled:
    /// <https://drafts.csswg.org/css-images-3/#the-image-rendering>
    pub fn has_sharp_pictures(&self) -> bool {
        let word = self.svg.word(crate::svg::SvgProperty::ImageRendering);
        matches!(word, "pixelated" | "crisp-edges" | "optimizespeed")
    }

    /// Whether boxes come out the same with both, though they may look
    /// different.
    pub fn takes_same_room(&self, other: &Self) -> bool {
        if self.marker_columns() != other.marker_columns() {
            return false;
        }
        let parts = |style: &Self| {
            let of = |parts: &Parts| PARTS.map(|part| parts.get(part).cloned());
            style.parts.as_deref().map(of).unwrap_or_default()
        };
        let is_same = |pair: (Option<Rc<Self>>, Option<Rc<Self>>)| match pair {
            (Some(one), Some(other)) => Rc::ptr_eq(&one, &other) || one.takes_same_room(&other),
            (one, other) => one.is_none() && other.is_none(),
        };
        let is_same_line = match (self.first_lines(), other.first_lines()) {
            (None, None) => true,
            (Some(one), Some(other)) => {
                one.styles.len() == other.styles.len()
                    && one
                        .styles
                        .iter()
                        .zip(&other.styles)
                        .all(|(one, other)| Rc::ptr_eq(one, other) || one.takes_same_room(other))
            }
            _ => false,
        };
        if !is_same_line {
            return false;
        }
        // Text may flow around a gradient with that color.
        if self.color != other.color && self.shape.as_ref().is_some_and(|flow| flow.picture.is_some()) {
            return false;
        }
        let mut like = self.clone();
        like.color = other.color;
        like.written_color.clone_from(&other.written_color);
        like.background_color = other.background_color;
        like.background.clone_from(&other.background);
        if self.route().is_none() && other.route().is_none() {
            like.origins.clone_from(&other.origins);
        }
        like.border_color = other.border_color;
        like.background_follows = other.background_follows;
        like.borders_follow = other.borders_follow;
        like.made_colors.clone_from(&other.made_colors);
        like.visible = other.visible;
        like.opacity = other.opacity;
        like.z_index = other.z_index;
        like.cursor = other.cursor;
        like.cursor_pictures.clone_from(&other.cursor_pictures);
        if like.gauge != Gauge::None && other.gauge != Gauge::None {
            like.gauge = other.gauge;
            like.gauge_look.clone_from(&other.gauge_look);
        }
        like.pointer_events = other.pointer_events;
        like.touch_action = other.touch_action;
        like.resize = other.resize;
        like.user_select = other.user_select;
        like.used_user_select = other.used_user_select;
        like.in_editor = other.in_editor;
        like.shadows.clone_from(&other.shadows);
        like.text_shadows.clone_from(&other.text_shadows);
        like.text.emphasis_color = other.text.emphasis_color;
        like.outline.clone_from(&other.outline);
        like.decoration.clone_from(&other.decoration);
        like.decorations.clone_from(&other.decorations);
        like.custom.clone_from(&other.custom);
        like.parts.clone_from(&other.parts);
        like == *other && parts(self).into_iter().zip(parts(other)).all(is_same)
    }

    fn marker_columns(&self) -> (usize, Option<usize>) {
        self.parts.as_ref().map(|p| p.marker_columns).unwrap_or_default()
    }

    /// What of an element and its pseudo-elements has another transform, opacity
    /// or filters, if nothing else is different. These can change without
    /// another layout or display list.
    pub fn turned_parts(&self, other: &Self) -> Option<Vec<Option<PseudoElement>>> {
        // An explicit size may equal the inherited font size while replacing
        // a different video-relative size in the caption painter.
        let cue_font = |s: &Self| {
            s.parts.as_ref().map(|p| (p.cue_sized, p.cue_family, p.cue_line_height)).unwrap_or_default()
        };
        let classes = |s: &Self| s.parts.as_ref().map(|p| p.cue_classes.clone()).unwrap_or_default();
        // Neither the selected column nor scoped cue rules have a separate
        // display item whose transform can be updated in isolation.
        if cue_font(self) != cue_font(other)
            || classes(self) != classes(other)
            || self.marker_columns() != other.marker_columns()
            // What is on a first line has another style than what is known here.
            || self.first_lines() != other.first_lines()
        {
            return None;
        }
        let mut turned = Vec::new();
        let part = |style: &Self, part| style.parts.as_deref().and_then(|parts| parts.get(part).cloned());
        for name in PARTS {
            match (part(self, name), part(other, name)) {
                (None, None) => {}
                (Some(old), Some(new)) if Rc::ptr_eq(&old, &new) || old == new => {}
                (Some(old), Some(new))
                    if name != PseudoElement::FirstLine
                        && old.parts == new.parts
                        && old.is_only_turned(&new) =>
                {
                    turned.push(Some(name));
                }
                _ => return None,
            }
        }
        let look = |style: &Self| (style.opacity, style.transform.clone(), style.filters.clone());
        if look(self) == look(other) && self.has_same_route(other) {
            let mut like = self.clone();
            like.custom.clone_from(&other.custom);
            like.parts.clone_from(&other.parts);
            return (like == *other).then_some(turned);
        }
        turned.push(None);
        self.is_only_turned(other).then_some(turned)
    }

    /// Whether a path puts both in the same place, if one does.
    fn has_same_route(&self, other: &Self) -> bool {
        self.route().is_none() && other.route().is_none() || self.origins == other.origins
    }

    /// Whether transforms and paths put both in the same place.
    pub fn is_as_turned(&self, other: &Self) -> bool {
        self.transform == other.transform && self.has_same_route(other)
    }

    /// The same without pseudo-elements.
    pub fn is_only_turned(&self, other: &Self) -> bool {
        let is_simple = |style: &Self| {
            let mut filters = style.filters.iter().flat_map(|filters| filters.iter());
            // Those made of elements need more than a list.
            !filters.any(|filter| matches!(filter, Filter::Reference(_)))
        };
        let group = |style: &Self| {
            let roots = [style.is_stacking_context(), style.is_backdrop_root(), style.contains_fixed()];
            // Layout looks up other elements, and where paths are.
            let route = style.route().map(|(route, _)| route.url().cloned());
            (style.transform.is_some(), style.filters.is_some(), roots, route)
        };
        // What is in the same 3D space looks different as well.
        if [self, other].iter().any(|style| style.is_in_space || style.holds_space()) {
            return false;
        }
        if self.is_root || group(self) != group(other) || !is_simple(self) || !is_simple(other) {
            return false;
        }
        let mut like = self.clone();
        like.opacity = other.opacity;
        like.transform.clone_from(&other.transform);
        if self.route().is_some() {
            like.origins.clone_from(&other.origins);
        }
        like.filters.clone_from(&other.filters);
        like.custom.clone_from(&other.custom);
        like.parts.clone_from(&other.parts);
        // The places to try have all of the style in them.
        if let (Some(own), Some(new)) = (&mut like.anchor, &other.anchor)
            && let (Some(options), Some(others)) = (&own.options, &new.options)
            && options.len() == others.len()
            && options.iter().zip(others.iter()).all(|pair| match pair {
                (Some(old), Some(new)) => old.is_only_turned(new),
                (old, new) => old.is_none() && new.is_none(),
            })
        {
            Rc::make_mut(own).options.clone_from(&new.options);
        }
        like == *other
    }

    /// Whether children that only inherit what everything does look the same
    /// in both.
    pub(super) fn passes_on_same(&self, other: &Self) -> bool {
        self.blockifies == other.blockifies
            && self.opens_space() == other.opens_space()
            && legacy(self) == legacy(other)
            && self.first_lines() == other.first_lines()
            && self.is_base_select() == other.is_base_select()
            && self.is_old_box() == other.is_old_box()
            && Self::inheriting(self) == Self::inheriting(other)
            && match (self.content_part(), other.content_part()) {
                (Some(own), Some(other)) => Rc::ptr_eq(own, other) || own.passes_on_same(other),
                (own, other) => own.is_none() && other.is_none(),
            }
    }

    /// Goes on the same first lines as a parent that this only inherits from.
    pub fn follow_lines(&mut self, parent: &Self) {
        let Some(lines) = parent.first_lines() else { return };
        let styles = lines.styles.iter().map(|line| Self::inheriting(line).into()).collect();
        let lines = FirstLines { rules: lines.rules.clone(), styles };
        Rc::make_mut(self.parts.get_or_insert_default()).lines = Some(lines.into());
    }

    /// Changes this and how it looks on first lines.
    pub fn change_on_lines(&mut self, change: impl Fn(&mut Self)) {
        change(self);
        if self.first_lines().is_some()
            && let Some(lines) = &mut Rc::make_mut(self.parts.get_or_insert_default()).lines
        {
            Rc::make_mut(lines).styles.iter_mut().for_each(|line| change(Rc::make_mut(line)));
        }
    }

    /// How this looks on the first lines of blocks, if that is different.
    pub fn first_lines(&self) -> Option<&FirstLines> {
        self.parts.as_ref()?.lines.as_deref()
    }

    /// The style of what is around all in a `<details>` but its summary.
    pub fn details_content(&self) -> Option<&Rc<Self>> {
        self.parts.as_ref()?.details_content.as_ref()
    }

    /// Whether this is a `<select>` that pages can style:
    /// <https://drafts.csswg.org/css-forms-1/#appearance>
    pub fn is_base_select(&self) -> bool {
        // For other elements the word means the same as `auto`.
        self.appearance_name == "base-select" && !self.appearance
    }

    /// That of the picker of such a `<select>`, if it opts in as well. Otherwise
    /// the host shows the options.
    pub fn base_picker(&self) -> Option<&Rc<Self>> {
        self.parts.as_ref()?.picker.as_ref().filter(|picker| picker.in_base_list)
    }

    /// The pseudo-element that has most of what is in an element inside of it.
    /// [`Document::is_first_part`] says which child is not in there.
    pub fn content_part(&self) -> Option<&Rc<Self>> {
        self.details_content().or_else(|| self.base_picker())
    }

    /// The custom properties that are not the same in another style and may
    /// have transitions: registered ones, or all if `any` may.
    pub fn custom_changes(&self, other: &Self, any: bool) -> Vec<Rc<str>> {
        self.custom.changes(&other.custom, any)
    }

    /// `root` is `None` when computing the root element itself.
    pub(crate) fn compute(
        cascaded: Cascaded,
        parent: &Self,
        root: Option<&Self>,
        viewport: Viewport,
        substitutions: &Substitutions,
        units: FontUnits,
        overlay: Option<&Overlay>,
    ) -> Self {
        let Cascaded { mut declarations, keys, containers, facts } = cascaded;
        let given = declarations;
        let facts = Facts { viewport: Some(viewport), ..facts };
        let whole = OnceCell::new();
        // Where the declarations were, if some are gone.
        let settled: Vec<(usize, &Declaration)>;
        let settled_refs: Vec<&Declaration>;
        let mut places: Option<&[(usize, &Declaration)]> = None;
        if declarations.iter().any(|d| rollback::is_special(d)) {
            let all: Vec<_> = declarations.iter().copied().enumerate().collect();
            settled = rollback::settle(&all, keys, whole.get_or_init(Whole::get));
            settled_refs = settled.iter().map(|(_, d)| *d).collect();
            (declarations, places) = (&settled_refs, Some(&settled[..]));
        }
        let mut style = Self::inheriting(parent);
        style.flex.justify_items = legacy(parent);
        let outer = &parent.custom;
        let ground = custom::Ground {
            declarations,
            given,
            keys,
            parent,
            is_root: root.is_none(),
            style: &|declarations| {
                let cascaded = Cascaded { declarations, keys: &[], containers, facts };
                let mut own = Self::compute(cascaded, parent, root, viewport, substitutions, units, None);
                if let Some(overlay) = overlay {
                    overlay.apply(&mut own, |p| custom::is_in_stage(p) || p == Longhand::LineHeight);
                }
                own
            },
            length: &|style, length| style.plain_length(length, root, viewport, units, containers),
        };
        let own = custom::compute(&ground, facts, overlay);
        (style.custom, style.copies_parent) = (own.custom, own.copies_parent);
        // The style that units are relative to in the height of lines, and in
        // most other properties. It is only for functions that have them.
        let stages: [OnceCell<Box<Self>>; 2] = Default::default();
        let compute: custom::Compute = &|property, sides, syntax, value| {
            let is_line = property == Longhand::LineHeight;
            let make = || {
                let is_wanted = |d: &&&Declaration| match d.property {
                    Longhand::Custom => true,
                    Longhand::LineHeight => !is_line,
                    property => custom::is_in_stage(property),
                };
                let some: Vec<_> = ground.declarations.iter().filter(is_wanted).copied().collect();
                Box::new((ground.style)(&some))
            };
            let needs = Needs::of(value);
            let is_relative =
                needs.font || needs.line || ground.is_root && (needs.root_font || needs.root_line);
            let style = match is_relative && !custom::is_in_stage(property) {
                true => stages[usize::from(is_line)].get_or_init(make),
                false => ground.parent,
            };
            syntax.compute(value, &Measure { length: &|length| (ground.length)(style, length), sides })
        };
        let compute = Some(compute);
        // Colors depend on this. What the page says stays, whichever value wins.
        let page = given.iter().find_map(|d| match &d.value {
            Value::ColorScheme(scheme) if root.is_none() && scheme.is_of_page() => Some(scheme.clone()),
            _ => None,
        });
        let page = page.unwrap_or_else(|| style.color_scheme.clone());
        style.color_scheme = style.color_scheme.on_page_of(&page);
        if let Some(winner) = declarations.iter().rev().find(|d| d.property == Longhand::ColorScheme) {
            match &substitutions
                .resolve(
                    winner,
                    &custom::Known { custom: &style.custom, parent: Some(outer), facts, compute },
                    Sides::default(),
                )
                .value
            {
                Value::ColorScheme(scheme) => style.color_scheme = scheme.on_page_of(&page),
                Value::Initial => style.color_scheme = ColorScheme::default().on_page_of(&page),
                _ => {}
            }
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, |property| property == Longhand::ColorScheme);
        }
        let zoomed;
        let mut parent = parent;
        let root_font_size = root.map_or(16.0, |root| root.font_size / root.scale);
        let mut copies_zoom = style.copies_parent;
        if let Some(winner) = declarations.iter().rev().find(|d| d.property == Longhand::Zoom) {
            let resolved = substitutions.resolve(
                winner,
                &custom::Known { custom: &style.custom, parent: Some(outer), facts, compute },
                Sides::default(),
            );
            let signed;
            let mut value = &resolved.value;
            if let Value::Unparsed(unparsed) = value {
                // Known gap: the own size of the font is not known yet.
                let context = Context {
                    parent,
                    font: parent.font(),
                    line_height: parent.line_height,
                    units,
                    root_font_size: root_font_size * parent.scale,
                    zoom: parent.scale,
                    root,
                    viewport,
                    is_vertical: parent.writing.is_vertical(),
                    containers,
                };
                signed = context.signed(unparsed, Longhand::Zoom, parent.font_size);
                value = &signed;
            }
            style.zoom = match value {
                Value::Number(zoom) => *zoom,
                Value::Inherit => {
                    copies_zoom = true;
                    parent.zoom
                }
                _ => 1.0,
            };
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, |property| property == Longhand::Zoom);
        }
        if style.zoom != 1.0 {
            zoomed = parent.zoomed(style.zoom);
            parent = &zoomed;
            style = Self {
                custom: style.custom,
                color_scheme: style.color_scheme,
                zoom: style.zoom,
                flex: style.flex,
                ..Self::inheriting(parent)
            };
        }
        style.copies_parent |= copies_zoom;
        style.dark = style.color_scheme.is_dark(viewport.dark);
        style.forced_colors = viewport.needs.forced_colors;
        if root.is_none() {
            style.is_root = true;
            style.color = canvas(style.dark)[1];
            style.written_color = None;
        }
        let mut context = Context {
            parent,
            font: parent.font(),
            line_height: parent.line_height,
            units,
            root_font_size: root_font_size * style.scale,
            zoom: style.scale,
            root,
            viewport,
            is_vertical: false,
            containers,
        };
        let resolved: Vec<_>;
        let substituted: Vec<_>;
        if declarations.iter().any(|d| matches!(d.value, Value::Unparsed(_))) {
            let custom = style.custom.clone();
            let known = custom::Known { custom: &custom, parent: Some(outer), facts, compute };
            let is_invalid =
                |d: &Declaration| matches!(d.value, Value::Unparsed(_)) && own.invalid.contains(&d.property);
            let settle = |style: &mut Self, property: Longhand, sides: Sides| {
                let Some(winner) = declarations.iter().rev().find(|d| d.property == property) else { return };
                let value = substitutions.resolve(winner, &known, sides);
                if !is_invalid(winner) && !rollback::is_special(&value) {
                    style.apply(&value, &context);
                }
            };
            // `AccentColor` is that of the parent in `accent-color` itself, and
            // in `color` that has the parent's color where it goes by the text.
            // Known gap: it does not know about animations of either.
            let accent = Longhand::Svg(SvgProperty::AccentColor);
            let of_accent = Sides { dark: style.dark, accent: parent.accent() };
            settle(&mut style, accent, of_accent);
            let of_color = style.sides();
            let mut of_others = of_color;
            if let Some(SvgValue::Color(SvgColor::Current | SvgColor::Derived(_))) =
                style.svg.get(SvgProperty::AccentColor)
            {
                let mut own = style.clone();
                settle(&mut own, Longhand::Color, of_color);
                settle(&mut own, accent, of_accent);
                of_others = own.sides();
            }
            let all = declarations.iter().map(|d| {
                let sides = match d.property {
                    Longhand::Color => of_color,
                    property if property == accent => of_accent,
                    _ => of_others,
                };
                match is_invalid(d) {
                    true => Cow::Owned(Declaration { value: Value::Unset, ..**d }),
                    false => substitutions.resolve(d, &known, sides),
                }
            });
            resolved = all.collect();
            // Only now some may turn out to go back.
            substituted = if resolved.iter().any(|d| rollback::is_special(d)) {
                let place = |at: usize| places.map_or(at, |places| places[at].0);
                let all: Vec<_> = resolved.iter().enumerate().map(|(at, d)| (place(at), &**d)).collect();
                let settled = rollback::settle(&all, keys, whole.get_or_init(Whole::get));
                settled.into_iter().map(|(_, d)| d).collect()
            } else {
                resolved.iter().map(|d| &**d).collect()
            };
            declarations = &substituted;
        }
        let mirrored: Vec<_>;
        let mirrored_refs: Vec<_>;
        for property in [Longhand::Direction, Longhand::WritingMode, Longhand::TextOrientation] {
            if let Some(winner) = declarations.iter().rev().find(|d| d.property == property) {
                style.apply(winner, &context);
            }
        }
        let (writing, rtl) = (style.writing, style.rtl);
        context.is_vertical = writing.is_vertical();
        if (rtl || writing.is_vertical()) && declarations.iter().any(|d| d.logical) {
            let mirror = declarations.iter().map(|d| match d.logical {
                true => Cow::Owned(d.placed(writing, rtl)),
                false => Cow::Borrowed(*d),
            });
            mirrored = mirror.collect::<Vec<_>>();
            mirrored_refs = mirrored.iter().map(|d| &**d).collect();
            declarations = &mirrored_refs;
        }
        // The depth in a formula decides about the size of its letters.
        if let Some(winner) = declarations.iter().rev().find(|d| d.property == Longhand::MathDepth) {
            style.apply(winner, &context);
        }
        // Font size first, as `em` lengths depend on it, then color for
        // `currentcolor`, then everything else.
        for pass in [Longhand::FontSize, Longhand::ForcedColorAdjust, Longhand::Color] {
            if let Some(winner) = declarations.iter().rev().find(|d| d.property == pass) {
                style.apply(winner, &context);
            }
            if root.is_none() {
                context.root_font_size = style.font_size;
            }
        }
        // Embedded SVG inherits the parent's used foreground, but keeps
        // explicit artwork colors. Resolve before other currentColor uses.
        if style.forced_colors && style.forced_color_adjust == "preserve-parent-color" && root.is_some() {
            let color = declarations.iter().rev().find(|d| d.property == Longhand::Color);
            if color.is_none_or(|d| matches!(d.value, Value::Inherit | Value::Unset | Value::CurrentColor)) {
                style.color = parent.text_paint();
                style.written_color = None;
            }
        }
        let is_font = |p: Longhand| {
            matches!(
                p,
                Longhand::FontFamily | Longhand::FontWeight | Longhand::FontStyle | Longhand::FontStretch
            )
        };
        for declaration in declarations.iter().filter(|d| is_font(d.property)) {
            style.apply(declaration, &context);
        }
        // Sizes that come from keywords are smaller for monospaced fonts.
        let is_mono = |style: &Self| *style.font_family == [FontFamily::Monospace];
        let size = declarations.iter().rev().find(|d| d.property == Longhand::FontSize);
        let resets = size.is_some_and(|size| matches!(size.value, Value::KeywordSize(_) | Value::Initial));
        let before = !resets && is_mono(parent);
        if style.keyword_size && before != is_mono(&style) {
            style.font_size *= if before { 16.0 / 13.0 } else { 13.0 / 16.0 };
            if root.is_none() {
                context.root_font_size = style.font_size;
            }
        }
        let is_early = |p: Longhand| matches!(p, Longhand::FontSize | Longhand::Color) || is_font(p);
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, is_early);
            if root.is_none() {
                context.root_font_size = style.font_size;
            }
        }
        context.font = style.font();
        // All that is measured in the font depends on this.
        if let Some(winner) = declarations.iter().rev().find(|d| d.property == Longhand::FontSizeAdjust) {
            style.apply(winner, &context);
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, |property| property == Longhand::FontSizeAdjust);
        }
        context.font = style.font();
        // The unit `lh` is that of the parent in `line-height` itself.
        if let Some(winner) = declarations.iter().rev().find(|d| d.property == Longhand::LineHeight) {
            context.line_height = match parent.line_height {
                LineHeight::Number(n) => LineHeight::Px(n * parent.font_size),
                LineHeight::Normal => {
                    LineHeight::Px(context.font_unit(FontUnit::Line, &parent.font(), LineHeight::Normal))
                }
                height => height,
            };
            style.apply(winner, &context);
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, |property| property == Longhand::LineHeight);
        }
        context.line_height = style.line_height;
        // Border colors follow `color` until something sets them.
        style.border_color = Edges::all(style.color);
        style.borders_follow = Edges::all(true);
        style.border_width = Edges::all(MEDIUM_BORDER * style.scale);
        style.told_border_width = style.border_width;
        for declaration in declarations {
            let property = declaration.property;
            let is_done = matches!(
                property,
                Longhand::FontSize
                    | Longhand::Color
                    | Longhand::LineHeight
                    | Longhand::Zoom
                    | Longhand::ForcedColorAdjust
                    | Longhand::FontSizeAdjust
            );
            if !is_done && !is_font(property) {
                style.apply(declaration, &context);
            }
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut style, |property| {
                !is_early(property)
                    && !matches!(property, Longhand::LineHeight | Longhand::Zoom | Longhand::FontSizeAdjust)
            });
        }
        for side in 0..4 {
            if matches!(style.border_style.get(side), BorderStyle::None | BorderStyle::Hidden) {
                *style.border_width.side(side) = 0.0;
            }
        }
        style.settle_clamp();
        if style.user_select != UserSelect::Auto {
            style.used_user_select = style.user_select;
        }
        style.is_item = parent.blockifies;
        style.is_in_space = parent.opens_space();
        if style.position.leaves_flow() || parent.display.is_math() {
            style.float = Float::None;
        }
        style.told_float = style.float;
        if style.is_item {
            style.float = Float::None;
        }
        if style.is_item || style.position.leaves_flow() || style.float != Float::None || root.is_none() {
            let display = style.display.blockify();
            style.was_inline = display != style.display;
            style.display = display;
            // The parts of ruby are plain blocks then.
            if style.role != Role::Ruby {
                style.role = Role::None;
            }
        } else if parent.inlinifies {
            style.display = style.display.inlinify();
        }
        // https://drafts.csswg.org/css-ruby/#anon-gen-inlinize
        style.inlinifies = style.role != Role::None
            || parent.inlinifies && matches!(style.display, Display::Inline | Display::Contents);
        if style.display == Display::Inline && style.writing != parent.writing {
            style.display = Display::InlineBlock;
        }
        if !style.display.is_grid_lanes() {
            if style.grid.columns.repeats_intrinsic() {
                style.grid_mut().columns = Default::default();
            }
            if style.grid.rows.repeats_intrinsic() {
                style.grid_mut().rows = Default::default();
            }
        }
        style.blockifies = match style.display {
            Display::Flex | Display::InlineFlex => true,
            display if display.is_grid() => true,
            Display::Contents => parent.blockifies,
            _ => false,
        };
        style.settle_old_box(parent);
        style.decorate();
        // It takes both properties, and the lines may be in an anonymous block.
        style.ellipsis = style.wants_ellipsis && style.overflow_x != Overflow::Visible;
        // Scrolling in one direction rules out plain overflow in the other. It can
        // still be cut off without ever scrolling.
        if style.overflow_x.scrolls() != style.overflow_y.scrolls() {
            for overflow in [&mut style.overflow_x, &mut style.overflow_y] {
                if *overflow == Overflow::Visible {
                    *overflow = Overflow::Auto;
                }
            }
        }
        if style.shows_pictures() {
            style.pass_parameters();
        }
        // Only absolutely positioned boxes know anchors.
        if !style.position.leaves_flow() && style.has_anchor_functions() {
            style.resolve_anchors(|_, _| None);
        }
        style
    }

    /// Whether there may be addresses of pictures in it.
    fn shows_pictures(&self) -> bool {
        self.list_image.is_some()
            || self.mask.is_some()
            || self.shape.is_some()
            || self.generated.content.is_some()
            || !self.background.images.is_empty()
    }

    /// Whether layout may start a picture request, including for a pseudo-element.
    pub fn uses_picture_url(&self) -> bool {
        let is_url = |image: &Image<LengthPercentage>| matches!(image.shown(), Image::Url(_));
        self.background.images.iter().any(is_url)
            || self.mask.as_ref().is_some_and(|mask| mask.images.iter().any(is_url))
            || self.shape.as_ref().and_then(|shape| shape.picture.as_ref()).is_some_and(is_url)
            || self.list_image.as_deref().is_some_and(is_url)
            || self
                .generated
                .content
                .as_ref()
                .is_some_and(|content| content.items.iter().any(|item| item.picture().is_some()))
            || self.parts.as_ref().is_some_and(|parts| {
                PARTS.iter().filter_map(|part| parts.get(*part)).any(|part| part.uses_picture_url())
            })
    }

    /// Notes what the element passes to its pictures in their addresses.
    #[inline(never)]
    fn pass_parameters(&mut self) {
        let element = link::of_element(self);
        let style = &*self;
        let pass = |address: &Rc<str>| link::pass(address, &element, style);
        let of_image = |image: &mut Image<LengthPercentage>| match image {
            Image::Url(address) => pass(address).is_some_and(|new| {
                *address = new;
                true
            }),
            Image::Set(set) => set.address().and_then(pass).is_some_and(|new| {
                Rc::make_mut(set).shown = Image::Url(new);
                true
            }),
            _ => false,
        };
        let is_other = |image: &Image<LengthPercentage>| match image.shown() {
            Image::Url(address) => link::is_passed(address, &element),
            _ => false,
        };
        let of_layers = |layers: &Rc<BackgroundStyle>| {
            layers.images.iter().any(is_other).then(|| {
                work::extra();
                let mut new = (**layers).clone();
                let changed = new.images.iter_mut().filter_map(|image| of_image(image).then_some(())).count();
                (changed > 0).then(|| Rc::new(new))
            })?
        };
        let background = of_layers(&style.background);
        let mask = style.mask.as_ref().and_then(of_layers);
        let list_image = style.list_image.as_ref().and_then(|image| {
            let mut image = (**image).clone();
            of_image(&mut image).then(|| Rc::new(image))
        });
        let shape = style.shape.as_ref().and_then(|shape| {
            let mut picture = shape.picture.as_ref().filter(|picture| is_other(picture))?.clone();
            of_image(&mut picture).then(|| Rc::new(FlowShape { picture: Some(picture), ..(**shape).clone() }))
        });
        let content = style.generated.content.as_ref().and_then(|content| {
            let items = &content.items;
            let is_image = |item: &ContentItem| item.picture().is_some();
            let new = items.iter().filter(|_| items.iter().any(is_image)).map(|item| match item {
                ContentItem::Image(address) => {
                    ContentItem::Image(pass(address).unwrap_or_else(|| address.clone()))
                }
                ContentItem::Set(set) => {
                    let mut set = set.clone();
                    if let Some(new) = set.address().and_then(pass) {
                        Rc::make_mut(&mut set).shown = Image::Url(new);
                    }
                    ContentItem::Set(set)
                }
                item => item.clone(),
            });
            let new: Vec<ContentItem> = new.collect();
            let alternative = content.alternative.clone();
            (!new.is_empty() && new != *items).then(|| Rc::new(Content { items: new, alternative }))
        });
        if let Some(background) = background {
            self.background = background;
        }
        // These stay as they are otherwise.
        self.mask = mask.or_else(|| self.mask.take());
        self.list_image = list_image.or_else(|| self.list_image.take());
        self.shape = shape.or_else(|| self.shape.take());
        if content.is_some() {
            Rc::make_mut(&mut self.generated).content = content;
        }
    }

    /// The physical property that a logical one stands for here.
    pub fn placed_name<'a>(&self, name: &'a str) -> Cow<'a, str> {
        placed_name(name, self.writing, self.rtl)
    }

    /// The style as text in this writing mode sees it: its lines go from left
    /// to right and from top to bottom. What only matters for painting stays.
    #[inline(never)]
    pub fn turned(self: &Rc<Self>, writing: WritingMode) -> Rc<Self> {
        let upright = self.upright.as_ref().unwrap_or(self);
        if !writing.is_vertical() {
            return upright.clone();
        }
        let mut style = Self::clone(upright);
        style.margin.turn(writing);
        style.padding.turn(writing);
        style.border_width.turn(writing);
        style.border_style.turn(writing);
        style.border_color.turn(writing);
        style.borders_follow.turn(writing);
        if let Some(made) = &mut style.made_colors {
            Rc::make_mut(made).borders.turn(writing);
        }
        style.inset.turn(writing);
        std::mem::swap(&mut style.width, &mut style.height);
        std::mem::swap(&mut style.min_width, &mut style.min_height);
        std::mem::swap(&mut style.max_width, &mut style.max_height);
        std::mem::swap(&mut style.overflow_x, &mut style.overflow_y);
        style.contain_intrinsic.reverse();
        style.remembers.reverse();
        style.remembered.reverse();
        style.aspect_ratio.ratio = style.aspect_ratio.ratio.map(|ratio| 1.0 / ratio);
        // Upright letters always go from top to bottom.
        style.rtl &= !(style.writing.stacks_letters() && style.text.orientation == Orientation::Upright);
        style.upright = Some(upright.clone());
        Rc::new(style)
    }

    /// Reads a length from an attribute, as it is for this element.
    pub fn read_length(
        &self,
        value: &str,
        root_font_size: f32,
        viewport: Viewport,
        units: FontUnits,
    ) -> Option<LengthPercentage> {
        let mut parsed = Vec::new();
        parse_property("margin-top", Cursor::new(&tokenize(value)), false, &mut parsed);
        let Some(Declaration { value: Value::Length(length), .. }) = parsed.first() else { return None };
        let context = Context {
            parent: self,
            font: self.font(),
            line_height: self.line_height,
            units,
            root_font_size,
            zoom: self.scale,
            root: None,
            viewport,
            is_vertical: self.writing.is_vertical(),
            containers: None,
        };
        Some(context.length(length, self.font_size))
    }

    /// The pixels of a length in the rules for a page or a container, whose
    /// style this is. `root` is `None` for the root element itself.
    pub(super) fn own_length(
        &self,
        length: &Length,
        root: Option<&Self>,
        root_font_size: f32,
        viewport: Viewport,
        units: FontUnits,
        containers: Option<&dyn Fn() -> [f32; 2]>,
    ) -> f32 {
        let context = Context {
            parent: self,
            font: self.font(),
            line_height: self.line_height,
            units,
            root_font_size,
            zoom: self.scale,
            root,
            viewport,
            is_vertical: self.writing.is_vertical(),
            containers,
        };
        context.length(length, self.font_size).resolve(0.0)
    }

    /// A length in this element before any zoom, which is how registered custom
    /// properties have it. `root` is `None` for the root element itself.
    pub(super) fn plain_length(
        &self,
        length: &Length,
        root: Option<&Self>,
        viewport: Viewport,
        units: FontUnits,
        containers: Option<&dyn Fn() -> [f32; 2]>,
    ) -> LengthPercentage {
        let context = Context {
            parent: self,
            font: self.font(),
            line_height: self.line_height,
            units,
            root_font_size: root.map_or(self.font_size, |root| root.font_size / root.scale * self.scale),
            zoom: self.scale,
            root,
            viewport,
            is_vertical: self.writing.is_vertical(),
            containers,
        };
        let length = context.length(length, self.font_size);
        if self.scale == 1.0 { length } else { length.zoomed(1.0 / self.scale) }
    }

    pub fn font(&self) -> FontRequest {
        FontRequest {
            families: self.font_family.clone(),
            weight: self.font_weight as u16,
            style: self.font_style,
            stretch: self.font_stretch as u16,
            options: self.font_options.clone(),
            language: self.text.language,
            size: self.font_size,
            letter_spacing: self.text.letter_spacing.resolve(self.font_size),
            word_spacing: self.text.word_spacing.resolve(self.font_size),
            vertical: Some(self.text.orientation)
                .filter(|value| self.writing.stacks_letters() && *value != Orientation::Sideways),
        }
    }

    /// The radii of a border box of this size, as `[horizontal, vertical]`
    /// pairs clockwise from the top left corner. They get smaller together if
    /// there is no room: <https://drafts.csswg.org/css-backgrounds/#corner-overlap>
    pub fn corner_radii(&self, width: f32, height: f32) -> Radii {
        self.radii_of([true; 4], width, height)
    }

    /// The same if it only has some of its corners.
    pub fn radii_of(&self, corners: [bool; 4], width: f32, height: f32) -> Radii {
        let mut lengths = self.border_radius.each_ref().map(|[x, y]| [x.resolve(width), y.resolve(height)]);
        for (radius, _) in lengths.iter_mut().zip(corners).filter(|(_, is_there)| !is_there) {
            *radius = [0.0; 2];
        }
        Radii::new(lengths, self.corner_shape).fitted([width, height])
    }

    pub(super) fn shape_mut(&mut self) -> &mut FlowShape {
        Rc::make_mut(self.shape.get_or_insert_default())
    }

    pub(super) fn outline(&self) -> Outline {
        let initial = || Outline { width: MEDIUM_BORDER * self.scale, ..Outline::default() };
        self.outline.as_deref().copied().unwrap_or_else(initial)
    }

    pub fn clips_overflow(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }

    /// How far inside of the border box content is cut off, if it is.
    /// `replaced` boxes never scroll, whatever their `overflow` is. Others that
    /// do show nothing past their padding, but the margin can cut off more.
    pub fn clip_insets(&self, border: Edges<f32>, width: f32, replaced: bool) -> Edges<f32> {
        let ClipMargin { area, by } = self.clip_margin;
        let scrolls = !replaced && (self.overflow_x.scrolls() || self.overflow_y.scrolls());
        if self.clip_margin == ClipMargin::default() || scrolls && area == BoxArea::Border {
            return border;
        }
        let Edges { top, right, bottom, left } = match area {
            BoxArea::Border => Edges::all(0.0),
            BoxArea::Content => {
                let padding = self.padding.each_ref().map(|side| side.resolve(width).max(0.0));
                Edges {
                    top: border.top + padding.top,
                    right: border.right + padding.right,
                    bottom: border.bottom + padding.bottom,
                    left: border.left + padding.left,
                }
            }
            _ => border,
        };
        let least = |side: f32| if scrolls { side } else { f32::NEG_INFINITY };
        Edges {
            top: (top - by).max(least(border.top)),
            right: (right - by).max(least(border.right)),
            bottom: (bottom - by).max(least(border.bottom)),
            left: (left - by).max(least(border.left)),
        }
    }

    pub fn is_inert(&self) -> bool {
        self.interactivity_inert == Some(true)
    }

    /// Leaves out what does not apply to the parts of ruby, which are laid out as
    /// boxes but are none: <https://drafts.csswg.org/css-contain/#containment-types>
    pub fn drop_box_effects(&mut self) {
        self.contain = Containment::default();
        self.container_type = ContainerType::default();
        self.content_visibility = ContentVisibility::Visible;
        (self.transform, self.origins) = (None, None);
    }

    /// Only interactivity follows the marker's generated parent here.
    pub fn marker_is_inert(&self, marker: &Self) -> bool {
        let group = self.parts.as_ref().and_then(|p| p.scroll_marker_group.as_deref());
        marker.interactivity_inert.unwrap_or_else(|| group.unwrap_or(self).is_inert())
    }

    /// The UA size containment of ::scroll-marker-group keeps the size of
    /// its contents from feeding back into the scroller's layout.
    pub fn contain_marker_group(&mut self) {
        self.contain.width = true;
        self.contain.height = true;
    }

    /// What the box keeps to itself. `replaced` is whether it shows a picture
    /// or the like.
    pub fn containment(&self, replaced: bool) -> Containment {
        self.declared_containment().on(self.display, replaced)
    }

    fn declared_containment(&self) -> Containment {
        let mut contain = self.contain;
        if self.content_visibility != ContentVisibility::Visible {
            contain = contain.and(self.content_visibility.containment(self.is_far));
        }
        if self.container_type != ContainerType::Normal {
            contain = contain.and(self.container_type.containment());
        }
        contain
    }

    /// Whether `body` keeps its background and `overflow` instead of handing
    /// them to the page.
    pub fn is_contained(&self) -> bool {
        self.declared_containment() != Containment::default()
    }

    /// Whether what sticks out of the box does not count as its content.
    pub fn is_layout_contained(&self) -> bool {
        self.containment(false).layout
    }

    /// How lines of a flex container follow each other. A `-webkit-box` only has
    /// one, whatever `flex-wrap` says.
    pub fn line_wrap(&self) -> FlexWrap {
        if self.legacy_box { FlexWrap::NoWrap } else { self.flex.wrap }
    }

    /// What `contain` says, without other properties.
    pub(crate) fn own_containment(&self) -> Containment {
        self.contain
    }

    /// The width or height of the content of a box that is sized as if it were
    /// empty.
    pub fn emptied_size(&self, axis: usize) -> Option<f32> {
        self.remembered[axis].or(self.contain_intrinsic[axis])
    }

    /// Whether the box remembers how large its content was.
    pub fn remembers_size(&self) -> bool {
        self.remembers != [false; 2]
    }

    /// Whether `content-visibility` can skip what is inside, which only holds
    /// for boxes that can be sized without that.
    fn can_skip(&self) -> bool {
        let contain = self.containment(false);
        contain.paint && contain.height
    }

    /// Whether what is inside does not show at all.
    pub fn skips_content(&self) -> bool {
        self.content_visibility == ContentVisibility::Hidden && self.can_skip()
    }

    /// Whether this is a `<details>` that only shows its summary, or a `<select>`
    /// that only shows its button.
    pub fn is_folded(&self) -> bool {
        let is_hidden = |content: &Rc<Self>| content.display == Display::None || content.skips_content();
        self.content_part().is_some_and(is_hidden)
    }

    /// Whether a child does not show because this is one.
    pub fn folds_away(&self, document: &Document, child: NodeId) -> bool {
        self.is_folded() && !document.is_first_part(child)
    }

    /// The same for the picture or the like that a box shows.
    pub fn skips_picture(&self) -> bool {
        self.content_visibility == ContentVisibility::Hidden && self.containment(true).paint
    }

    /// Whether what is inside does not count for now, as it is far away. It has
    /// boxes, but the one around them has the size of an empty one.
    pub fn is_far(&self) -> bool {
        self.is_far && self.can_skip()
    }

    /// Whether this is painted as a unit, with its own order of layers:
    /// <https://drafts.csswg.org/css-position/#stacking-context>
    pub fn is_stacking_context(&self) -> bool {
        self.opacity < 1.0
            || self.generated.view_name.is_some()
            || self.isolated
            || self.clip_path.is_some()
            || self.mask.as_ref().is_some_and(|mask| mask.is_visible())
            || self.will_change.stacks
            || self.blend_mode != BlendMode::Normal
            || self.is_filtered()
            || self.contains_fixed()
            || self.is_in_space && self.hides_back()
            || matches!(self.position, Position::Fixed | Position::Sticky)
            || ((self.z_index.is_some() || self.will_change.z_index)
                && (self.position != Position::Static || self.is_item))
    }

    fn is_filtered(&self) -> bool {
        self.filters.is_some() || self.backdrop_filters.is_some()
    }

    /// Whether this is all that backdrop filters inside see:
    /// <https://drafts.fxtf.org/filter-effects-2/#BackdropRoot>
    pub fn is_backdrop_root(&self) -> bool {
        self.opacity < 1.0
            || self.generated.view_name.is_some() && !self.is_root
            || self.clip_path.is_some()
            || self.mask.as_ref().is_some_and(|mask| mask.is_visible())
            || self.blend_mode != BlendMode::Normal
            || self.will_change.isolates
            || self.is_filtered()
    }

    /// Whether absolutely positioned descendants are placed relative to this.
    pub fn contains_absolute(&self) -> bool {
        self.position != Position::Static || self.will_change.is_placed || self.contains_fixed()
    }

    /// The same for `position: fixed`.
    pub fn contains_fixed(&self) -> bool {
        let contained = self.containment(false);
        contained.layout
            || contained.paint
            || (self.is_filtered() || self.will_change.is_filtered) && !self.is_root
            || ((self.is_transformed() || self.will_change.contains || self.holds_space())
                && self.display != Display::Inline)
    }

    /// Whether any transform applies. Inline boxes other than pictures ignore
    /// them.
    /// Makes this fit for a box on top of the page:
    /// <https://drafts.csswg.org/css-position-4/#top-styling>
    pub(super) fn lift(&mut self) {
        self.is_on_top = true;
        if !self.position.leaves_flow() {
            self.position = Position::Absolute;
        }
        (self.float, self.told_float) = (Float::None, Float::None);
        // Without a box, there would be nothing to show on top.
        if self.display == Display::Contents {
            (self.display, self.blockifies) = (Display::Block, false);
        }
        self.display = self.display.blockify();
    }

    pub fn is_transformed(&self) -> bool {
        self.route().is_some() || self.transform.as_ref().is_some_and(|transform| !transform.is_none())
    }

    fn apply(&mut self, declaration: &Declaration, context: &Context) {
        let property = declaration.property;
        if matches!(property, Longhand::Custom | Longhand::All) {
            return;
        }
        // What is left of these waits for the size of units.
        if let Value::Unparsed(unparsed) = &declaration.value {
            let size = if property == Longhand::FontSize { context.parent.font_size } else { self.font_size };
            let value = context.signed(unparsed, property, size);
            return self.apply(&Declaration { value, ..*declaration }, context);
        }
        let inherited = property.is_inherited();
        match &declaration.value {
            Value::Inherit => {
                self.copies_parent |= !inherited;
                if context.parent.anchor.as_ref().is_some_and(|anchor| anchor.has_functions) {
                    Rc::make_mut(self.anchor.get_or_insert_default()).has_functions = true;
                }
                self.copy(property, context.parent);
            }
            Value::Unset if inherited => self.copy(property, context.parent),
            Value::Initial | Value::Unset => {
                let mut initial = Self {
                    color: canvas(self.dark)[1],
                    border_color: Edges::all(self.color),
                    ..Self::default()
                };
                if self.scale != 1.0 {
                    initial = initial.zoomed(self.scale);
                }
                self.copy(property, &initial);
                if property == Longhand::JustifyItems {
                    self.flex.justify_items = legacy(context.parent);
                }
            }
            value => {
                match property {
                    Longhand::Float => self.told_by_lines[0] = declaration.logical,
                    Longhand::Clear => self.told_by_lines[1] = declaration.logical,
                    _ => {}
                }
                self.set(property, value, context);
            }
        }
    }

    fn set(&mut self, property: Longhand, value: &Value, context: &Context) {
        let font_size = self.font_size;
        if let Value::Length(length) = value
            && length.has_anchor()
        {
            Rc::make_mut(self.anchor.get_or_insert_default()).has_functions = true;
        }
        let size = || match value {
            Value::Length(length) => Size::Fixed(context.length(length, font_size)),
            Value::MinContent => Size::MinContent,
            Value::MaxContent => Size::MaxContent,
            Value::ContentSize => Size::Content,
            Value::FitContent => Size::FitContent,
            Value::FitContentLimit(limit) => Size::FitContentLimit(context.length(limit, font_size)),
            Value::AutoAtLeast(lengths) => {
                let lengths = lengths.iter().map(|length| context.length(length, font_size).resolve(0.0));
                Size::AutoAtLeast(lengths.fold(0.0, f32::max))
            }
            Value::Stretch => Size::Stretch,
            _ => Size::Auto,
        };
        let length = || match value {
            Value::Length(length) => context.length(length, font_size),
            _ => LengthPercentage::ZERO,
        };
        let color = || match value {
            Value::Color(color) | Value::SystemColor(color) => *color,
            Value::MixedColor(tokens) => mixed(tokens, self.color),
            _ => self.color,
        };
        let made = || match value {
            Value::MixedColor(tokens) => Some(tokens.clone()),
            _ => None,
        };
        match (property, value) {
            (Longhand::Color, _) => {
                self.system_text = matches!(value, Value::SystemColor(_))
                    || matches!(value, Value::CurrentColor) && context.parent.system_text;
                (self.color, self.written_color) = match value {
                    Value::Color(color) | Value::SystemColor(color) => (*color, None),
                    Value::MixedColor(tokens) => {
                        let current = context.parent.color;
                        let exact = parse_any(&mut Cursor::new(tokens), Some(current), 0);
                        let written = exact.and_then(AnyColor::text).map(Rc::from);
                        (exact.map_or(current, AnyColor::to_srgb), written)
                    }
                    _ => (context.parent.color, context.parent.written_color.clone()),
                };
            }
            (Longhand::BackgroundColor, _) => {
                self.background_color = color();
                self.system_background = matches!(value, Value::SystemColor(_));
                self.background_follows = *value == Value::CurrentColor;
                self.set_made(property, made());
            }
            (Longhand::BorderColor(side), _) => {
                *self.border_color.side(side) = color();
                *self.borders_follow.side(side) = *value == Value::CurrentColor;
                self.set_made(property, made());
            }
            (Longhand::FontSize, _) => {
                let parent = context.parent.font_size;
                self.keyword_size = match value {
                    Value::KeywordSize(_) => true,
                    Value::Length(Length::Em(_) | Length::Percent(_))
                    | Value::Smaller
                    | Value::Larger
                    | Value::MathSize => context.parent.keyword_size,
                    Value::Length(_) => false,
                    _ => true,
                };
                self.font_size = match value {
                    Value::KeywordSize(size) => *size * self.scale,
                    Value::Length(l) => context.length(l, parent).resolve(parent),
                    Value::Smaller => parent / 1.2,
                    Value::MathSize => {
                        let font = context.parent.font();
                        let scale = |unit| (context.units)(&font, unit);
                        let scales = || [scale(FontUnit::Script), scale(FontUnit::InnerScript)];
                        parent * math::scale(context.parent.math.depth, self.math.depth, scales)
                    }
                    Value::Larger => parent * 1.2,
                    _ => parent,
                }
                .clamp(0.0, 10_000.0);
            }
            (Longhand::FontWeight, Value::FontWeight(weight)) => self.font_weight = *weight,
            (Longhand::FontWeight, Value::Bolder) => {
                self.font_weight = match context.parent.font_weight {
                    ..350.0 => 400.0,
                    350.0..550.0 => 700.0,
                    weight => weight.max(900.0),
                };
            }
            (Longhand::FontWeight, Value::Lighter) => {
                self.font_weight = match context.parent.font_weight {
                    weight @ ..100.0 => weight,
                    100.0..550.0 => 100.0,
                    550.0..750.0 => 400.0,
                    _ => 700.0,
                };
            }
            (Longhand::FontStretch, Value::FontStretch(stretch)) => self.font_stretch = *stretch,
            (Longhand::FontFeatures(group), Value::FontSettings(features)) => {
                font::change(&mut self.font_options, |own| {
                    own.features[group as usize].clone_from(features);
                });
            }
            (Longhand::FontFeatures(_), Value::FontAlternates(alternates)) => {
                font::change(&mut self.font_options, |own| own.alternates.clone_from(alternates));
            }
            (Longhand::FontVariations, Value::FontSettings(variations)) => {
                // In the order of the axes, and the last of each wins.
                let variations: BTreeMap<_, _> = variations.iter().copied().collect();
                font::change(&mut self.font_options, |own| own.variations = variations.into_iter().collect());
            }
            (Longhand::FontLanguage, Value::FontLanguage(language)) => {
                font::change(&mut self.font_options, |own| own.language = *language);
            }
            (Longhand::FontPalette, Value::FontPalette(palette)) => {
                font::change(&mut self.font_options, |own| own.palette.clone_from(palette));
            }
            (Longhand::FontOpticalSizing, Value::Flag(on)) => {
                font::change(&mut self.font_options, |own| own.same_at_sizes = !on);
            }
            (Longhand::FontSizeAdjust, Value::FontSizeAdjust(adjust)) => {
                let adjust = adjust
                    .map(|(basis, size)| (basis, size.unwrap_or_else(|| context.aspect(basis)).to_bits()));
                font::change(&mut self.font_options, |own| own.adjust = adjust);
            }
            (Longhand::FontSmoothing, Value::FontSmoothing(smoothing)) => {
                font::change(&mut self.font_options, |own| own.smoothing = *smoothing);
            }
            (Longhand::FontSynthesis(kind), Value::Flag(on)) => {
                font::change(&mut self.font_options, |own| own.plain[kind as usize] = !on);
            }
            (Longhand::FontStyle, Value::FontStyle(style)) => self.font_style = *style,
            (Longhand::FontFamily, Value::FontFamily(families)) => self.font_family = families.clone(),
            (Longhand::LineHeight, Value::LineHeight(height)) => self.line_height = *height,
            (Longhand::LineHeight, _) => {
                self.line_height = LineHeight::Px(length().resolve(font_size).max(0.0))
            }
            (Longhand::Direction, Value::Flag(rtl)) => self.rtl = *rtl,
            (Longhand::WritingMode, Value::WritingMode(writing)) => self.writing = *writing,
            (Longhand::TextOrientation, Value::Orientation(value)) => self.text.orientation = *value,
            (Longhand::TextCombine, Value::Combine(value)) => self.text.combines = *value,
            (Longhand::UnicodeBidi, Value::UnicodeBidi(bidi)) => self.unicode_bidi = *bidi,
            (Longhand::TextAlign, Value::TextAlign(align)) => self.text_align = *align,
            (Longhand::TextAlign, Value::Auto) => {
                let around = context.parent.text_align;
                self.text_align = if around == TextAlign::Start { TextAlign::Center } else { around };
            }
            // There is no parent to match for the root element.
            (Longhand::TextAlign, Value::MatchParent) if context.root.is_none() => {
                self.text_align = TextAlign::Start;
            }
            (Longhand::TextAlign, Value::MatchParent) => {
                self.text_align = match (context.parent.text_align, context.parent.rtl) {
                    (TextAlign::Start, false) | (TextAlign::End, true) => TextAlign::Left,
                    (TextAlign::Start, true) | (TextAlign::End, false) => TextAlign::Right,
                    (align, _) => align,
                };
            }
            (Longhand::WhiteSpaceCollapse, Value::WhiteSpace(space)) => {
                self.white_space.spaces = space.spaces;
            }
            (Longhand::WhiteSpaceTrim, Value::WhiteSpaceTrim(trim)) => self.white_space_trim = *trim,
            (Longhand::TextWrapMode, Value::Flag(wraps)) => self.white_space.wraps = *wraps,
            (Longhand::TextWrapStyle, Value::TextWrapStyle(wrap_style)) => {
                self.text.wrap_style = *wrap_style;
            }
            (Longhand::LetterSpacing, _) => self.text.letter_spacing = length(),
            (Longhand::WordSpacing, _) => self.text.word_spacing = length(),
            (Longhand::TextTransform, Value::TextTransform(transform)) => self.text.transform = *transform,
            (Longhand::MathStyle, Value::Flag(compact)) => self.math.compact = *compact,
            (Longhand::MathShift, Value::Flag(compact)) => self.math.cramped = *compact,
            (Longhand::MathDepth, Value::MathDepth(depth)) => {
                self.math.depth = depth.within(context.parent.math);
            }
            (Longhand::TabSize, Value::Number(count)) => self.text.tab_size = TabSize::Spaces(*count),
            (Longhand::TabSize, _) => {
                self.text.tab_size = TabSize::Px(length().resolve(font_size).max(0.0));
            }
            (Longhand::OverflowWrap, Value::OverflowWrap(wrap)) => self.text.overflow_wrap = *wrap,
            (Longhand::WordBreak, Value::WordBreak(word)) => self.text.word_break = *word,
            (Longhand::LineBreak, Value::LineBreak(line_break)) => self.text.line_break = *line_break,
            (Longhand::TextAutospace, Value::TextAutospace(space)) => self.text.autospace = *space,
            (Longhand::Hyphens, Value::Hyphens(hyphens)) => self.text.hyphens = *hyphens,
            (Longhand::HyphenateCharacter, Value::ListStyle(ListStyle::Text(text))) => {
                self.text.hyphen = Some(text.clone());
            }
            (Longhand::HyphenateCharacter, _) => self.text.hyphen = None,
            (Longhand::TextJustify, Value::Justify(justify)) => self.text.justifies = *justify,
            (Longhand::TextAlignLast, Value::TextAlign(align)) => self.text.align_last = Some(*align),
            (Longhand::TextAlignLast, _) => self.text.align_last = None,
            (Longhand::ListStyle, Value::ListStyle(style)) => self.list_style = style.clone(),
            (Longhand::ListInside, Value::Flag(inside)) => self.list_inside = *inside,
            (Longhand::BorderCollapse, Value::Flag(collapse)) => self.table.collapse = *collapse,
            (Longhand::CaptionSide, Value::Flag(bottom)) => self.table.caption_bottom = *bottom,
            (Longhand::EmptyCells, Value::Flag(hide)) => self.table.hide_empty = *hide,
            (Longhand::TableLayout, Value::Flag(fixed)) => self.fixed_table = *fixed,
            (Longhand::BorderSpacing, Value::Spacing(spacing)) => {
                let pixels = |l: &Length| context.length(l, font_size).resolve(0.0).max(0.0);
                self.table.spacing = spacing.each_ref().map(pixels);
            }
            (Longhand::ListImage, Value::FlowPicture(image)) => {
                let image = image.map(self.color, &|l| context.length(l, font_size));
                self.list_image = (image != Image::None).then(|| image.into());
            }
            (Longhand::Quotes, Value::Quotes(quotes)) => self.quotes = quotes.clone(),
            (Longhand::Content, Value::Content(content)) => {
                let is_without = content.as_ref().is_some_and(|content| content.items.is_empty());
                let mut content = content.clone().filter(|_| !is_without);
                let is_set = |item: &ContentItem| matches!(item, ContentItem::Set(_));
                if let Some(content) = content.as_mut().filter(|content| content.items.iter().any(is_set)) {
                    for item in &mut Rc::make_mut(content).items {
                        if let ContentItem::Set(set) = item {
                            let length = |length: &Length| match context.length(length, font_size) {
                                LengthPercentage::Px(px) => Length::Px(px),
                                LengthPercentage::Percent(percent) => Length::Percent(percent),
                                LengthPercentage::Calc(calc) => Length::Calc(calc),
                            };
                            *set = set.map(self.color, &length).into();
                        }
                    }
                }
                let generated = self.generated_mut();
                (generated.content, generated.is_without) = (content, is_without);
            }
            (Longhand::ViewTransitionName, Value::ViewNames(names)) => {
                if names.first().is_some_and(|name| &**name == "root")
                    && SHARED.with(|shared| Rc::ptr_eq(&self.generated, &shared.generated))
                {
                    self.generated = ROOT_CONTENT.with(Rc::clone);
                } else {
                    self.generated_mut().view_name = names.first().cloned();
                }
            }
            (Longhand::ViewTransitionClass, Value::ViewNames(names)) => {
                self.generated_mut().view_classes = (!names.is_empty()).then(|| names.clone());
            }
            (Longhand::CounterReset, Value::CounterResets(list)) => {
                self.generated_mut().reset = Some(list.clone());
            }
            (Longhand::CounterIncrement, Value::Counters(list)) => {
                self.generated_mut().increment = Some(list.clone());
            }
            (Longhand::CounterSet, Value::Counters(list)) => self.generated_mut().set = Some(list.clone()),
            (Longhand::DecorationLine, Value::DecorationLines(lines)) => self.decoration_mut().lines = *lines,
            (Longhand::DecorationStyle, Value::DecorationStyle(style)) => {
                self.decoration_mut().style = *style
            }
            (Longhand::DecorationColor, Value::Color(color)) => self.decoration_mut().color = Some(*color),
            (Longhand::DecorationColor, _) => self.decoration_mut().color = None,
            (Longhand::DecorationThickness, value) => {
                self.decoration_mut().thickness = match value {
                    Value::Length(_) => Thickness::Length(length()),
                    Value::FromFont => Thickness::FromFont,
                    _ => Thickness::Auto,
                };
            }
            (Longhand::DecorationInset, value) => {
                self.decoration_mut().inset = match value {
                    Value::Auto => Inset::Auto,
                    Value::Spacing(ends) => Inset::By(ends.each_ref().map(|l| context.length(l, font_size))),
                    _ => Inset::default(),
                };
            }
            (Longhand::UnderlineOffset, value) => {
                self.text.underline_offset = matches!(value, Value::Length(_)).then(length);
            }
            (Longhand::UnderlinePosition, Value::UnderlinePosition(position, side)) => {
                self.text.underline_position = *position;
                self.text.underline_side = *side;
            }
            (Longhand::SkipInk, Value::Flag(skips)) => self.text.skips_ink = *skips,
            (Longhand::Ruby(_), Value::Ruby(setting)) => self.text.ruby.set(*setting),
            (Longhand::EmphasisStyle, Value::EmphasisStyle(mark)) => {
                self.text.emphasis_style = mark.computed(context.font.vertical.is_some());
            }
            (Longhand::EmphasisColor, _) => {
                self.text.emphasis_color = (*value != Value::CurrentColor).then(color);
            }
            (Longhand::EmphasisPosition, Value::EmphasisPosition(position)) => {
                self.text.emphasis_position = *position;
            }
            (Longhand::Display, Value::Display(display)) => {
                (self.display, self.legacy_box) = (*display, false);
                self.role = Role::None;
            }
            (Longhand::Display, Value::Role(role, is_block)) => {
                self.display = if *is_block { Display::Block } else { Display::Inline };
                (self.role, self.legacy_box) = (*role, false);
            }
            (Longhand::Display, Value::LegacyBox { inline }) => {
                self.display = if *inline { Display::InlineFlex } else { Display::Flex };
                (self.role, self.legacy_box) = (Role::None, true);
            }
            (Longhand::Filter | Longhand::BackdropFilter, Value::Filters(list)) => {
                let pixels = |length: &Length| context.length(length, font_size).resolve(0.0);
                let map = || list.iter().map(|filter| filter.map(pixels)).collect();
                let filters = (!list.is_empty()).then(map);
                match property {
                    Longhand::Filter => self.filters = filters,
                    _ => self.backdrop_filters = filters,
                }
            }
            (Longhand::MixBlendMode, Value::BlendMode(mode)) => self.blend_mode = *mode,
            (Longhand::BoxOrient, Value::Flag(vertical)) => self.vertical_box = *vertical,
            (Longhand::BoxAlign, Value::Align(align)) => self.old_box_mut().align = *align,
            (Longhand::BoxPack, Value::Align(pack)) => self.old_box_mut().pack = *pack,
            (Longhand::BoxDirection, Value::Flag(reverse)) => self.old_box_mut().reverse = *reverse,
            (Longhand::BoxFlex, Value::Number(flex)) => self.old_box_mut().flex = *flex,
            (Longhand::BoxGroup, Value::Number(group)) => self.old_box_mut().group = *group as i32,
            (Longhand::MaxLines, Value::MaxLines(lines, fits)) => {
                let clamp = self.clamp_mut();
                (clamp.lines, clamp.fits) = (*lines, *fits);
            }
            (Longhand::BlockEllipsis, Value::BlockEllipsis(ellipsis)) => {
                self.clamp_mut().ellipsis.clone_from(ellipsis);
            }
            (Longhand::Continue, Value::Continue(mode)) => self.clamp_mut().mode = *mode,
            (Longhand::BaselineSource, Value::BaselineSource(source)) => self.vertical_align.source = *source,
            (Longhand::AlignmentBaseline, Value::Baseline(line)) => self.vertical_align.line = *line,
            (Longhand::BaselineShift, Value::BaselineShift(shift)) => {
                self.vertical_align.shift = match shift {
                    Shift::By(by) => Shift::By(context.length(by, font_size)),
                    Shift::Sub => Shift::Sub,
                    Shift::Super => Shift::Super,
                    Shift::Top => Shift::Top,
                    Shift::Center => Shift::Center,
                    Shift::Bottom => Shift::Bottom,
                }
            }
            (Longhand::InitialLetter, Value::InitialLetter(letter)) => self.initial_letter = *letter,
            (Longhand::TextBoxTrim, Value::TextBoxTrim(trims)) => self.text_box_trim = *trims,
            (Longhand::MarginTrim, Value::MarginTrim(trims)) => self.margin_trim = *trims,
            (Longhand::TextBoxEdge, Value::TextBoxEdge(edges)) => self.text.box_edges = *edges,
            (Longhand::Margin(side), _) => *self.margin.side(side) = size(),
            (Longhand::Inset(side), _) => *self.inset.side(side) = size(),
            (Longhand::Padding(side), _) => *self.padding.side(side) = length().into_size(),
            (Longhand::BorderWidth(side), _) => {
                self.set_border_width(side, length().resolve(0.0).max(0.0));
            }
            (Longhand::BorderStyle(side), Value::BorderStyle(style)) => {
                *self.border_style.side(side) = *style;
            }
            (Longhand::BorderRadius(corner), Value::Radius(horizontal, vertical)) => {
                self.border_radius[usize::from(corner)] =
                    [horizontal, vertical].map(|radius| context.length(radius, font_size).into_size());
            }
            (Longhand::CornerShape(corner), Value::Number(k)) => self.corner_shape[usize::from(corner)] = *k,
            (Longhand::OverflowClipMargin, Value::ClipMargin(ClipMargin { area, by })) => {
                let by = context.length(by, font_size).resolve(0.0);
                self.clip_margin = ClipMargin { area: *area, by };
            }
            (Longhand::OverflowX, Value::Overflow(overflow)) => self.overflow_x = *overflow,
            (Longhand::OverflowY, Value::Overflow(overflow)) => self.overflow_y = *overflow,
            (Longhand::LinkParameters, Value::LinkParameters(all)) => self.link_parameters.clone_from(all),
            (Longhand::TextOverflow, Value::Flag(ellipsis)) => {
                self.wants_ellipsis = *ellipsis;
                self.overflow_marker = None;
            }
            (Longhand::TextOverflow, Value::OverflowMarker(marker)) => {
                self.wants_ellipsis = true;
                self.overflow_marker = Some(marker.clone());
            }
            (Longhand::Visibility, value) => {
                self.visible = *value == Value::Flag(true);
                self.table.collapsed = *value == Value::Auto;
            }
            (Longhand::Position, Value::Position(position)) => self.position = *position,
            (Longhand::ZIndex, Value::Number(n)) => self.z_index = Some(*n as i32),
            (Longhand::ZIndex, _) => self.z_index = None,
            (Longhand::Clip, Value::Clip(edges)) => {
                let px = |edge: &Option<Length>| {
                    edge.as_ref().map(|length| context.length(length, font_size).resolve(0.0))
                };
                self.clip = Some(edges.each_ref().map(px).into());
            }
            (Longhand::Clip, _) => self.clip = None,
            (Longhand::Opacity, Value::Number(n)) => self.opacity = n.clamp(0.0, 1.0),
            (Longhand::Background(part), Value::Layers(values)) => {
                let color = self.color;
                Rc::make_mut(&mut self.background)
                    .set(part, values, color, &|l| context.length(l, font_size));
            }
            (Longhand::Mask(part), Value::Layers(values)) => {
                let color = self.color;
                self.mask_mut().set(part, values, color, &|l| context.length(l, font_size));
            }
            (Longhand::Motion(part), Value::Motion(values)) => {
                let motion = Rc::make_mut(self.motion.get_or_insert_default());
                if values.has_lengths() {
                    let mut values = (**values).clone();
                    timeline::compute(&mut values, &|l| context.length(l, font_size));
                    motion.set(part, &values);
                } else {
                    motion.set(part, values);
                }
            }
            (Longhand::BoxShadow | Longhand::TextShadow, Value::Shadows(list)) => {
                let shadow = |shadow: &ShadowValue| {
                    let [x, y, blur, spread] =
                        shadow.lengths.each_ref().map(|l| context.length(l, font_size).resolve(0.0));
                    let made = shadow
                        .made
                        .as_ref()
                        .and_then(|tokens| parse_any(&mut Cursor::new(tokens), Some(self.color), 0));
                    Shadow {
                        color: made.map(AnyColor::to_srgb).or(shadow.color),
                        exact: made.filter(|color| color.is_modern()),
                        offset: [x, y],
                        blur: blur.max(0.0),
                        spread,
                        inset: shadow.inset,
                    }
                };
                let shadows = (!list.is_empty()).then(|| list.iter().map(shadow).collect());
                if property == Longhand::BoxShadow {
                    self.shadows = shadows;
                } else {
                    self.text_shadows = shadows;
                }
            }
            (Longhand::ObjectFit, Value::ObjectFit(fit)) => self.object_fit = *fit,
            (Longhand::Anchor(_), Value::Anchor(value)) => {
                Rc::make_mut(self.anchor.get_or_insert_default()).set(value);
            }
            (Longhand::BorderImage(_), Value::BorderImage(value)) => {
                let color = self.color;
                Rc::make_mut(self.border_image.get_or_insert_default())
                    .set(value, color, &|l| context.length(l, font_size));
            }
            (property, Value::Point(at)) => {
                let at = at.each_ref().map(|l| context.length(l, font_size));
                match property {
                    Longhand::ObjectPosition => self.object_position = Some(at.into()),
                    Longhand::OffsetAnchor => self.edit_origins(|o| o.anchor = OffsetPosition::At(at)),
                    Longhand::OffsetPosition => self.edit_origins(|o| o.offset = OffsetPosition::At(at)),
                    Longhand::PerspectiveOrigin => self.edit_origins(|o| o.perspective = at),
                    _ => debug_assert!(false, "{property:?} cannot be a position"),
                }
            }
            (Longhand::OffsetAnchor, Value::Auto) => self.edit_origins(|o| o.anchor = OffsetPosition::Auto),
            (Longhand::OffsetPosition, Value::Auto) => self.edit_origins(|o| o.offset = OffsetPosition::Auto),
            (Longhand::OffsetPath, Value::Route(route)) => {
                let compute = |route: &Rc<Route<Length>>| {
                    let mut route = route.map(&|l| context.length(l, font_size));
                    if context.zoom != 1.0 {
                        route.zoom_path(context.zoom);
                    }
                    route
                };
                let route = route.as_ref().map(compute);
                self.edit_origins(|o| o.route = route);
            }
            (Longhand::OffsetRotate, Value::Facing(facing)) => self.edit_origins(|o| o.facing = *facing),
            (Longhand::OffsetDistance, _) => self.edit_origins(|o| o.distance = length()),
            (Longhand::ColumnCount, Value::Number(n)) => self.columns_mut().count = Some(*n as u32),
            (Longhand::ColumnCount, _) => self.columns_mut().count = None,
            (Longhand::ColumnWidth, value) => {
                self.columns_mut().width = (*value != Value::Auto).then(|| length().resolve(0.0).max(0.0));
            }
            (Longhand::ColumnHeight, value) => {
                self.columns_mut().height = (*value != Value::Auto).then(|| length().resolve(0.0).max(0.0));
            }
            (Longhand::ColumnWrap, Value::ColumnWrap(wrap)) => self.columns_mut().wrap = *wrap,
            (Longhand::ColumnFill, Value::ColumnFill(fill)) => self.columns_mut().fill = *fill,
            (Longhand::DecorationBreak, Value::Flag(clones)) => self.breaks.clones = *clones,
            (Longhand::ColumnSpan, Value::Flag(spans)) => self.breaks.spans = *spans,
            (Longhand::RuleInset(i), _) => {
                *self.columns_mut().inset_mut(i) = matches!(value, Value::Length(_)).then(length)
            }
            (Longhand::ColumnRuleWidth | Longhand::RowRuleWidth, Value::RuleList(values)) => {
                let widths = values.map(|v| {
                    crate::values::columns::gaps::snapped(match v {
                        Value::Length(l) => context.length(l, font_size).resolve(0.),
                        _ => MEDIUM_BORDER * self.scale,
                    })
                });
                let columns = self.columns_mut();
                if property == Longhand::RowRuleWidth {
                    columns.row_rule.width = widths;
                } else {
                    columns.rule.width = widths;
                }
            }
            (Longhand::ColumnRuleStyle | Longhand::RowRuleStyle, Value::RuleList(values)) => {
                let styles = values.map(|v| match v {
                    Value::BorderStyle(s) => *s,
                    _ => BorderStyle::None,
                });
                let columns = self.columns_mut();
                if property == Longhand::RowRuleStyle {
                    columns.row_rule.style = styles;
                } else {
                    columns.rule.style = styles;
                }
            }
            (Longhand::ColumnRuleColor | Longhand::RowRuleColor, Value::RuleList(values)) => {
                let colors = values.map(|v| crate::values::columns::gaps::computed_color(v, self.color));
                let columns = self.columns_mut();
                if property == Longhand::RowRuleColor {
                    columns.row_rule.color = colors;
                } else {
                    columns.rule.color = colors;
                }
            }
            (Longhand::ColumnRuleBreak, Value::RuleKeyword(v)) => self.columns_mut().rule.breaks = v,
            (Longhand::RowRuleBreak, Value::RuleKeyword(v)) => self.columns_mut().row_rule.breaks = v,
            (Longhand::ColumnRuleVisibility, Value::RuleKeyword(v)) => self.columns_mut().rule.visibility = v,
            (Longhand::RowRuleVisibility, Value::RuleKeyword(v)) => {
                self.columns_mut().row_rule.visibility = v
            }
            (Longhand::RuleOverlap, Value::Flag(v)) => self.columns_mut().column_over_row = *v,
            (Longhand::BreakBefore, Value::Break(at)) => self.breaks.before = *at,
            (Longhand::BreakAfter, Value::Break(at)) => self.breaks.after = *at,
            (Longhand::BreakInside, Value::Break(at)) => self.breaks.inside = *at,
            (Longhand::Page, Value::PageName(name)) => {
                self.page = name.clone().or_else(|| context.parent.page.clone());
                self.breaks.names_page = name.is_some();
            }
            (Longhand::Orphans, Value::Number(n)) => self.together.orphans = *n as u32,
            (Longhand::Widows, Value::Number(n)) => self.together.widows = *n as u32,
            (Longhand::OutlineWidth, _) => {
                self.outline_mut().width = crate::values::columns::gaps::snapped(length().resolve(0.0));
            }
            (Longhand::OutlineStyle, Value::BorderStyle(style)) => {
                let outline = self.outline_mut();
                (outline.style, outline.is_auto) = (*style, false);
            }
            (Longhand::OutlineStyle, Value::Auto) => {
                let outline = self.outline_mut();
                (outline.style, outline.is_auto) = (BorderStyle::Solid, true);
            }
            (Longhand::OutlineColor, _) => {
                self.outline_mut().color = (*value != Value::CurrentColor).then(color);
            }
            (Longhand::OutlineOffset, _) => self.outline_mut().offset = length().resolve(0.0),
            (Longhand::Transform, Value::Transforms(list)) => {
                let transform = |transform: &Transform<Length>| {
                    let mut transform = transform.map(&|l| context.length(l, font_size));
                    if context.zoom != 1.0 {
                        transform.zoom_matrices(context.zoom);
                    }
                    transform
                };
                self.transform_mut().list = list.iter().map(transform).collect();
            }
            (Longhand::TransformOrigin, Value::TransformOrigin(at)) => {
                self.transform_mut().origin = Some(at.each_ref().map(|l| context.length(l, font_size)));
            }
            (Longhand::Translate | Longhand::Rotate | Longhand::Scale, Value::Transform(value)) => {
                let value = value.as_ref().map(|t| t.map(&|l| context.length(l, font_size)));
                let transform = self.transform_mut();
                match property {
                    Longhand::Translate => transform.translate = value,
                    Longhand::Rotate => transform.rotate = value,
                    _ => transform.scale = value,
                }
            }
            (Longhand::Perspective, value) => {
                let distance = (*value != Value::Auto).then(|| length().resolve(0.0).max(0.0));
                self.edit_origins(|o| o.viewer = distance);
            }
            (Longhand::TransformStyle, Value::Flag(keeps)) => self.edit_origins(|o| o.keeps_depth = *keeps),
            (Longhand::BackfaceVisibility, Value::Flag(shown)) => self.transform_mut().backface = *shown,
            (Longhand::Isolation, Value::Flag(on)) => self.isolated = *on,
            (Longhand::ShapeOutside, Value::ClipPath(shape)) => {
                let mut shape = shape.as_ref().map(|shape| shape.map(&|l| context.length(l, font_size)));
                shape.iter_mut().filter(|_| context.zoom != 1.0).for_each(|own| own.zoom_path(context.zoom));
                (self.shape_mut().shape, self.shape_mut().picture) = (shape, None);
            }
            (Longhand::ShapeOutside, Value::FlowPicture(picture)) => {
                let picture = picture.map(self.color, &|l| context.length(l, font_size));
                (self.shape_mut().shape, self.shape_mut().picture) = (None, Some(picture));
            }
            (Longhand::ShapeMargin, Value::Length(margin)) => {
                self.shape_mut().margin = context.length(margin, font_size);
            }
            (Longhand::ShapeImageThreshold, Value::Number(n)) => {
                self.shape_mut().threshold = n.clamp(0.0, 1.0);
            }
            (Longhand::ObjectViewBox, Value::ClipPath(shape)) => {
                let shape = shape.as_ref().map(|shape| shape.map(&|l| context.length(l, font_size)));
                self.object_view_box = shape.map(Rc::new);
            }
            (Longhand::ClipPath, Value::ClipPath(clip)) => {
                let compute = |clip: &Rc<ClipPath<Length>>| {
                    let mut clip = clip.map(&|l| context.length(l, font_size));
                    if context.zoom != 1.0 {
                        clip.zoom_path(context.zoom);
                    }
                    Rc::new(clip)
                };
                self.clip_path = clip.as_ref().map(compute);
            }
            (Longhand::Contain, Value::Contain(contain)) => self.contain = *contain,
            (Longhand::ContainerType, Value::ContainerType(value)) => self.container_type = *value,
            (Longhand::ContainerName, Value::ContainerName(names)) => self.container_name.clone_from(names),
            (Longhand::ContentVisibility, Value::ContentVisibility(value)) => {
                self.content_visibility = *value;
            }
            (
                Longhand::ContainIntrinsicWidth | Longhand::ContainIntrinsicHeight,
                Value::ContainIntrinsic(remembers, size),
            ) => {
                let axis = usize::from(property == Longhand::ContainIntrinsicHeight);
                self.remembers[axis] = *remembers;
                self.contain_intrinsic[axis] =
                    size.as_ref().map(|size| context.length(size, font_size).resolve(0.0).max(0.0));
            }
            (Longhand::WillChange, Value::WillChange { does, text }) => {
                self.will_change = *does;
                self.will_change_text = Some(text.clone()).filter(|text| **text != *"auto");
            }
            // This was the first thing to do.
            (Longhand::ForcedColorAdjust, Value::RuleKeyword(mode)) => self.forced_color_adjust = mode,
            (Longhand::ColorScheme | Longhand::Zoom, _) => {}
            (Longhand::PointerEvents, Value::PointerEvents(events)) => self.pointer_events = *events,
            (Longhand::TouchAction, Value::RuleKeyword(action)) => self.touch_action = action,
            (Longhand::Resize, Value::RuleKeyword(axes)) => self.resize = axes,
            (Longhand::Interactivity, Value::Flag(inert)) => self.interactivity_inert = Some(*inert),
            (Longhand::UserSelect, Value::UserSelect(value)) => self.user_select = *value,
            (Longhand::Appearance, Value::Appearance(name)) => {
                (self.appearance, self.appearance_name) = (*name != "none", *name);
            }
            (Longhand::FieldSizing, Value::Flag(on)) => self.field_sizing_content = *on,
            (Longhand::InterpolateSize, Value::Flag(on)) => self.interpolate_size = *on,
            (Longhand::Cursor, Value::Cursor(cursor, pictures)) => {
                (self.cursor, self.cursor_pictures) = (*cursor, pictures.clone());
            }
            (Longhand::Float, Value::Float(float)) => self.float = *float,
            (Longhand::Clear, Value::Clear(clear)) => self.clear = *clear,
            (Longhand::TextIndent, Value::TextIndent(indent)) => {
                self.text_indent = TextIndent {
                    length: context.length(&indent.length, font_size),
                    hanging: indent.hanging,
                    each_line: indent.each_line,
                    continues: false,
                };
            }
            (Longhand::TextIndent, _) => {
                self.text_indent = TextIndent { length: length(), ..TextIndent::default() };
            }
            (Longhand::Width, _) => self.width = size(),
            (Longhand::Height, _) => self.height = size(),
            (Longhand::MinWidth, _) => self.min_width = size(),
            (Longhand::MinHeight, _) => self.min_height = size(),
            (Longhand::MaxWidth, _) => self.max_width = size(),
            (Longhand::MaxHeight, _) => self.max_height = size(),
            (Longhand::AspectRatio, Value::AspectRatio(ratio)) => self.aspect_ratio = *ratio,
            (Longhand::BoxSizing, Value::BorderBox(border_box)) => self.border_box = *border_box,
            (Longhand::FlexDirection, Value::FlexDirection { column, reverse }) => {
                (self.flex.column, self.flex.reverse) = (*column, *reverse);
            }
            (Longhand::FlexWrap, Value::FlexWrap(wrap, balance)) => {
                (self.flex.wrap, self.flex.balance) = (*wrap, *balance);
            }
            (Longhand::FlexLineCount, Value::Number(n)) => self.flex.line_count = *n as u32,
            (Longhand::FlexGrow, Value::Number(n)) => self.flex.grow = *n,
            (Longhand::FlexShrink, Value::Number(n)) => self.flex.shrink = *n,
            (Longhand::FlexBasis, _) => self.flex.basis = size(),
            (Longhand::Order, Value::Number(n)) => self.flex.order = *n as i32,
            (Longhand::ReadingOrder, Value::Number(n)) => self.flex.reading_order = *n as i32,
            (Longhand::ReadingFlow, Value::ReadingFlow(flow)) => self.flex.reading_flow = *flow,
            (Longhand::ScrollMarkerGroup, Value::ScrollMarkerGroup(group)) => {
                Rc::make_mut(&mut self.scroll).marker_group = *group;
            }
            (Longhand::GridLanesDirection, Value::LaneDirection(direction)) => {
                self.grid_mut().lane_direction = *direction;
            }
            (Longhand::GridLanesPack, Value::Flag(dense)) => self.grid_mut().lane_dense = *dense,
            (Longhand::FitTolerance, value) => {
                use crate::grid::FitTolerance;
                self.grid_mut().fit_tolerance = match value {
                    Value::Auto => FitTolerance::Normal,
                    Value::Infinite => FitTolerance::Infinite,
                    _ => FitTolerance::Length(length()),
                };
            }
            (Longhand::RowGap, value) => {
                self.flex.normal_gap[0] = *value == Value::Auto;
                self.flex.row_gap = if *value == Value::Auto { LengthPercentage::ZERO } else { length() };
            }
            (Longhand::ColumnGap, value) => {
                self.flex.normal_gap[1] = *value == Value::Auto;
                self.flex.column_gap = if *value == Value::Auto { LengthPercentage::ZERO } else { length() };
            }
            (Longhand::JustifyContent, Value::Align(align)) => self.flex.justify_content = *align,
            (Longhand::AlignContent, Value::Align(align)) => self.flex.align_content = *align,
            (Longhand::AlignItems, Value::Align(align)) => self.flex.align_items = *align,
            (Longhand::AlignSelf, Value::Align(align)) => self.flex.align_self = *align,
            (Longhand::JustifyItems, Value::Align(align)) => {
                let is_plain = align.legacy && align.place == Place::Normal;
                self.flex.justify_items = if is_plain { legacy(context.parent) } else { *align };
            }
            (Longhand::JustifySelf, Value::Align(align)) => self.flex.justify_self = *align,
            (Longhand::GridTemplateColumns, Value::GridTemplate(template)) => {
                self.grid_mut().columns = template.map(&|l| positive(context.length(l, font_size)));
            }
            (Longhand::GridTemplateRows, Value::GridTemplate(template)) => {
                self.grid_mut().rows = template.map(&|l| positive(context.length(l, font_size)));
            }
            (Longhand::GridTemplateAreas, Value::GridAreas(areas)) => {
                self.grid_mut().areas = (**areas).clone();
            }
            (Longhand::GridAutoColumns, Value::GridTracks(tracks)) => {
                self.grid_mut().auto_columns =
                    tracks.iter().map(|t| t.map(&|l| positive(context.length(l, font_size)))).collect();
            }
            (Longhand::GridAutoRows, Value::GridTracks(tracks)) => {
                self.grid_mut().auto_rows =
                    tracks.iter().map(|t| t.map(&|l| positive(context.length(l, font_size)))).collect();
            }
            (Longhand::GridAutoFlow, Value::GridFlow { by_column, dense }) => {
                let grid = self.grid_mut();
                (grid.by_column, grid.dense) = (*by_column, *dense);
            }
            (Longhand::GridLine(edge), Value::GridLine(line)) => {
                *grid_edge(self.grid_mut(), edge) = line.clone();
            }
            (Longhand::Svg(property), Value::Svg(value)) => {
                let value = value.compute(property, self.color, |l| context.length(l, font_size));
                self.svg.set(property, Some(value));
            }
            (Longhand::Scroll(ScrollPart::BarColor), Value::Scroll(ScrollValue::BarColor(colors))) => {
                let used = |value: &Value| match value {
                    Value::Color(color) => *color,
                    Value::MixedColor(tokens) => mixed(tokens, self.color),
                    _ => self.color,
                };
                self.scrollbar_color = colors.as_ref().map(|colors| colors.each_ref().map(used).into());
            }
            (Longhand::Scroll(ScrollPart::NoSteps), Value::Flag(hides)) => self.hides_steps = *hides,
            (Longhand::Scroll(part), value) => {
                Rc::make_mut(&mut self.scroll).set(part, value, &|l| context.length(l, font_size));
            }
            // The parser never pairs a property with another property's value.
            _ => debug_assert!(false, "{property:?} cannot be {value:?}"),
        }
    }

    pub(super) fn mask_mut(&mut self) -> &mut BackgroundStyle {
        Rc::make_mut(self.mask.get_or_insert_with(|| BackgroundStyle::mask().into()))
    }

    /// Excludes lines propagated from surrounding boxes, which do not extend
    /// into a video's independently painted WebVTT cues.
    pub fn own_decoration(&self) -> Option<&TextDecoration> {
        self.decoration.as_deref()
    }

    pub(super) fn decoration_mut(&mut self) -> &mut TextDecoration {
        Rc::make_mut(self.decoration.get_or_insert_default())
    }

    /// <https://drafts.csswg.org/css-text-decor/#line-decoration>
    fn decorate(&mut self) {
        let is_apart = match self.display {
            Display::Contents => return,
            Display::InlineBlock
            | Display::InlineFlex
            | Display::InlineGrid
            | Display::InlineGridLanes
            | Display::InlineGridLanesPair
            | Display::InlineTable => true,
            _ => self.float != Float::None || self.position.leaves_flow() || self.role.is_text(),
        };
        if is_apart {
            self.decorations = None;
        }
        let Some(own) = self.decoration.as_ref().filter(|own| own.lines != Lines::default()) else { return };
        let own = AppliedDecoration {
            lines: own.lines,
            style: own.style,
            color: own.color.unwrap_or(self.color),
            thickness: own.thickness.clone(),
            offset: self.text.underline_offset.clone(),
            position: self.text.underline_position,
            side: self.text.underline_side,
            skips_ink: self.text.skips_ink,
            inset: own.inset.clone(),
            font: self.font(),
        };
        let outer = self.decorations.iter().flat_map(|list| list.iter().cloned());
        // Elements can be nested very deep, all of them with lines.
        self.decorations = Some(outer.take(MAX_DECORATIONS).chain([own]).collect());
    }

    /// Says which language the text is in, which is only known once the rest is. The
    /// lines of the element itself go by that as well.
    pub(super) fn speak(&mut self, language: Language) {
        self.text.language = language;
        let has_lines = self.decoration.as_ref().is_some_and(|own| own.lines != Lines::default());
        if has_lines
            && self.display != Display::Contents
            && let Some(all) = &mut self.decorations
            && let Some(own) = Rc::make_mut(all).last_mut()
        {
            own.font.language = language;
        }
    }

    /// What the properties of flexible boxes say, even if others count instead.
    pub(crate) fn declared_flex(&self) -> &FlexStyle {
        self.declared_flex.as_deref().unwrap_or(&self.flex)
    }

    fn clamp_mut(&mut self) -> &mut LineClamp {
        Rc::make_mut(self.clamp.get_or_insert_default())
    }

    /// <https://drafts.csswg.org/css-overflow-4/#webkit-line-clamp>
    fn settle_clamp(&mut self) {
        let boxed = self.legacy_box && self.vertical_box;
        self.declared_clamp.clone_from(&self.clamp);
        let mode = self.clamp.as_ref().map_or(Continue::Normal, |clamp| clamp.mode);
        if mode == Continue::Normal || (mode == Continue::Legacy && !boxed) {
            self.clamp = None;
        } else if boxed {
            // These are blocks after all.
            let inline = self.display == Display::InlineFlex;
            self.display = if inline { Display::InlineBlock } else { Display::FlowRoot };
        }
    }

    pub(super) fn columns_mut(&mut self) -> &mut ColumnStyle {
        let scale = self.scale;
        Rc::make_mut(self.columns.get_or_insert_with(|| initial_columns(scale).into()))
    }

    pub(crate) fn columns(&self) -> ColumnStyle {
        self.columns.as_deref().cloned().unwrap_or_else(|| initial_columns(self.scale))
    }

    pub(super) fn outline_mut(&mut self) -> &mut Outline {
        let scale = self.scale;
        let initial = || Rc::new(Outline { width: MEDIUM_BORDER * scale, ..Outline::default() });
        Rc::make_mut(self.outline.get_or_insert_with(initial))
    }

    pub(super) fn transform_mut(&mut self) -> &mut TransformStyle {
        Rc::make_mut(self.transform.get_or_insert_default())
    }

    pub(crate) fn origins(&self) -> Cow<'_, Origins> {
        self.origins.as_deref().map_or_else(|| Cow::Owned(Origins::default()), Cow::Borrowed)
    }

    /// Resets and animations that return to the initial values should
    /// compare equal to a style that never set these properties.
    pub(super) fn edit_origins<T>(&mut self, edit: impl FnOnce(&mut Origins) -> T) -> T {
        let mut initial = Origins::default();
        let own = self.origins.as_mut().map(Rc::make_mut).unwrap_or(&mut initial);
        let result = edit(own);
        if *own == Origins::default() {
            self.origins = None;
        } else if self.origins.is_none() {
            self.origins = Some(initial.into());
        }
        if self.route().is_some() {
            // What a path does is a transform for everybody else.
            self.transform.get_or_insert_default();
        }
        result
    }

    /// The path that this is placed along, and all that says where.
    pub fn route(&self) -> Option<(&Route<LengthPercentage>, &Origins)> {
        let origins = self.origins.as_deref()?;
        Some((origins.route.as_ref()?, origins))
    }

    /// How far away the viewer of the children is.
    pub fn viewer(&self) -> Option<f32> {
        self.origins.as_ref()?.viewer
    }

    /// Whether this asks for children to be somewhere in 3D.
    pub fn holds_space(&self) -> bool {
        self.origins.as_ref().is_some_and(|origins| origins.viewer.is_some() || origins.keeps_depth)
    }

    /// Whether those that have this one's box around them are somewhere in 3D.
    fn opens_space(&self) -> bool {
        match self.display {
            Display::Contents => self.is_in_space,
            Display::Inline => false,
            _ => self.holds_space(),
        }
    }

    /// Whether the element around it has it in a 3D space.
    pub fn is_in_space(&self) -> bool {
        self.is_in_space
    }

    /// Whether children share a 3D space with this:
    /// <https://drafts.csswg.org/css-transforms-2/#grouping-property-values>
    pub fn keeps_depth(&self) -> bool {
        let is_open = |overflow| matches!(overflow, Overflow::Visible | Overflow::Clip);
        self.origins.as_ref().is_some_and(|origins| origins.keeps_depth)
            && !self.is_backdrop_root()
            && !self.isolated
            && is_open(self.overflow_x)
            && is_open(self.overflow_y)
            && !self.containment(false).paint
    }

    /// Whether this does not show when seen from behind.
    pub fn hides_back(&self) -> bool {
        self.transform.as_ref().is_some_and(|transform| !transform.backface)
    }

    /// The perspective origin in the element's reference box, in layout pixels.
    pub fn perspective_origin(&self, [width, height]: [f32; 2]) -> [f32; 2] {
        let origins = self.origins();
        let [x, y] = &origins.perspective;
        [x.resolve(width), y.resolve(height)]
    }

    fn generated_mut(&mut self) -> &mut GeneratedStyle {
        Rc::make_mut(&mut self.generated)
    }

    pub(super) fn grid_mut(&mut self) -> &mut GridStyle {
        Rc::make_mut(&mut self.grid)
    }

    /// What the color of the background or of a border is made of, if there is
    /// more to it than what is shown.
    pub(super) fn made(&self, property: Longhand) -> Option<&Rc<[Token]>> {
        let made = self.made_colors.as_deref()?;
        match property {
            Longhand::BackgroundColor => made.background.as_ref(),
            Longhand::BorderColor(side) => made.borders.get(side).as_ref(),
            _ => None,
        }
    }

    pub(super) fn set_made(&mut self, property: Longhand, tokens: Option<Rc<[Token]>>) {
        // Hardly any page has such colors.
        if self.made(property) == tokens.as_ref() {
            return;
        }
        let nothing = || Rc::new(MadeColors { background: None, borders: Edges::all(None) });
        let made = Rc::make_mut(self.made_colors.get_or_insert_with(nothing));
        match property {
            Longhand::BackgroundColor => made.background = tokens,
            Longhand::BorderColor(side) => *made.borders.side(side) = tokens,
            _ => {}
        }
    }

    /// The color of the text, of the background or of a border, in the color
    /// space that it is in.
    pub(crate) fn exact_color(&self, property: Longhand) -> AnyColor {
        let read = |tokens: &[Token]| parse_any(&mut Cursor::new(tokens), Some(self.color), 0);
        let text = || {
            let written = self.written_color.as_deref().and_then(|text| read(&tokenize(text)));
            written.unwrap_or_else(|| self.color.into())
        };
        if property == Longhand::Color {
            return text();
        }
        match (self.made(property), self.own_color(property)) {
            (Some(tokens), (color, _)) => read(tokens).unwrap_or_else(|| color.into()),
            (None, (color, true)) if color == self.color => text(),
            (None, (color, _)) => color.into(),
        }
    }

    /// Sets one of those to a color that does not follow the text.
    pub(super) fn set_exact_color(&mut self, property: Longhand, color: AnyColor) {
        let written = color.text();
        let made = |text: &String| Rc::from(tokenize(text));
        match property {
            Longhand::Color => {
                (self.color, self.written_color) = (color.to_srgb(), written.map(Rc::from));
            }
            Longhand::BorderColor(side) => {
                *self.border_color.side(side) = color.to_srgb();
                *self.borders_follow.side(side) = false;
                self.set_made(property, written.as_ref().map(made));
            }
            _ => {
                (self.background_color, self.background_follows) = (color.to_srgb(), false);
                self.set_made(property, written.as_ref().map(made));
            }
        }
    }

    /// The color of the text as scripts see it.
    pub(crate) fn text_color_text(&self) -> String {
        self.written_color.as_deref().map_or_else(|| color_text(self.color), str::to_owned)
    }

    /// The color of the background or of a border as scripts see it.
    pub(crate) fn made_color_text(&self, property: Longhand) -> String {
        let (color, follows) = self.own_color(property);
        if let Some(tokens) = self.made(property) {
            let exact = parse_any(&mut Cursor::new(tokens), Some(self.color), 0);
            return exact.and_then(AnyColor::text).unwrap_or_else(|| color_text(color));
        }
        if follows && color == self.color { self.text_color_text() } else { color_text(color) }
    }

    /// The color of the background or of a border, and whether it is that of
    /// the text.
    fn own_color(&self, property: Longhand) -> (Color, bool) {
        match property {
            Longhand::BorderColor(side) => (*self.border_color.get(side), *self.borders_follow.get(side)),
            _ => (self.background_color, self.background_follows),
        }
    }

    /// The color of the background or of a border of another style, with the
    /// color of this one's text in place of `currentcolor`.
    fn color_like(&self, property: Longhand, from: &Self) -> Color {
        let (color, follows) = from.own_color(property);
        match from.made(property) {
            Some(tokens) => mixed(tokens, self.color),
            None if follows => self.color,
            None => color,
        }
    }

    /// Whether the user can change the width and the height, if the box cuts off
    /// what does not fit: <https://drafts.csswg.org/css-ui/#resize>
    pub fn resizes(&self) -> [bool; 2] {
        let is_vertical = self.writing.is_vertical();
        match self.resize {
            "both" => [true; 2],
            "horizontal" => [true, false],
            "vertical" => [false, true],
            "block" => [is_vertical, !is_vertical],
            "inline" => [!is_vertical, is_vertical],
            _ => [false; 2],
        }
    }

    /// Whether the corner for that is at the bottom left, where lines end or the
    /// last of them is.
    pub fn resizes_on_left(&self) -> bool {
        if self.writing.is_vertical() { self.writing.side(2) == 3 } else { self.rtl }
    }

    /// Sets the width of a border before it is known whether that shows.
    pub(super) fn set_border_width(&mut self, side: u8, width: f32) {
        *self.told_border_width.side(side) = width;
        *self.border_width.side(side) = width;
    }

    /// Takes the value of a property from another style.
    pub fn copy(&mut self, property: Longhand, from: &Self) {
        match property {
            Longhand::Display => {
                (self.display, self.role) = (from.display, from.role);
                self.legacy_box = from.legacy_box;
            }
            Longhand::Filter => self.filters = from.filters.clone(),
            Longhand::BackdropFilter => self.backdrop_filters = from.backdrop_filters.clone(),
            Longhand::MixBlendMode => self.blend_mode = from.blend_mode,
            Longhand::BoxOrient => self.vertical_box = from.vertical_box,
            Longhand::BoxAlign => self.old_box_mut().align = from.old_box().align,
            Longhand::BoxPack => self.old_box_mut().pack = from.old_box().pack,
            Longhand::BoxDirection => self.old_box_mut().reverse = from.old_box().reverse,
            Longhand::BoxFlex => self.old_box_mut().flex = from.old_box().flex,
            Longhand::BoxGroup => self.old_box_mut().group = from.old_box().group,
            Longhand::MaxLines => {
                let declared = from.declared_clamp.as_deref().cloned().unwrap_or_default();
                let clamp = self.clamp_mut();
                (clamp.lines, clamp.fits) = (declared.lines, declared.fits);
            }
            Longhand::BlockEllipsis => {
                self.clamp_mut().ellipsis =
                    from.declared_clamp.as_ref().and_then(|clamp| clamp.ellipsis.clone());
            }
            Longhand::Continue => {
                self.clamp_mut().mode =
                    from.declared_clamp.as_ref().map_or(Continue::Normal, |clamp| clamp.mode);
            }
            Longhand::Zoom => self.zoom = from.zoom,
            Longhand::Color => {
                self.color = from.color;
                self.written_color.clone_from(&from.written_color);
                self.system_text = from.system_text;
            }
            Longhand::BackgroundColor => {
                self.background_color = self.color_like(property, from);
                self.system_background = from.system_background;
                self.background_follows = from.background_follows;
                self.set_made(property, from.made(property).cloned());
            }
            Longhand::FontSize => {
                self.font_size = from.font_size;
                self.keyword_size = from.keyword_size;
            }
            Longhand::FontWeight => self.font_weight = from.font_weight,
            Longhand::FontStyle => self.font_style = from.font_style,
            Longhand::FontStretch => self.font_stretch = from.font_stretch,
            Longhand::FontFeatures(_)
            | Longhand::FontVariations
            | Longhand::FontPalette
            | Longhand::FontLanguage
            | Longhand::FontOpticalSizing
            | Longhand::FontSizeAdjust
            | Longhand::FontSmoothing
            | Longhand::FontSynthesis(_) => {
                let from = from.font_options.as_deref().cloned().unwrap_or_default();
                font::change(&mut self.font_options, |own| match property {
                    Longhand::FontFeatures(font::FeatureGroup::Alternates) => {
                        own.alternates = from.alternates
                    }
                    Longhand::FontFeatures(group) => {
                        own.features[group as usize].clone_from(&from.features[group as usize]);
                    }
                    Longhand::FontSynthesis(kind) => own.plain[kind as usize] = from.plain[kind as usize],
                    Longhand::FontLanguage => own.language = from.language,
                    Longhand::FontPalette => own.palette = from.palette,
                    Longhand::FontOpticalSizing => own.same_at_sizes = from.same_at_sizes,
                    Longhand::FontSizeAdjust => own.adjust = from.adjust,
                    Longhand::FontSmoothing => own.smoothing = from.smoothing,
                    _ => own.variations = from.variations,
                });
            }
            Longhand::FontFamily => self.font_family = from.font_family.clone(),
            Longhand::LineHeight => self.line_height = from.line_height,
            Longhand::Direction => self.rtl = from.rtl,
            Longhand::WritingMode => self.writing = from.writing,
            Longhand::TextOrientation => self.text.orientation = from.text.orientation,
            Longhand::TextCombine => self.text.combines = from.text.combines,
            Longhand::UnicodeBidi => self.unicode_bidi = from.unicode_bidi,
            Longhand::TextAlign => self.text_align = from.text_align,
            Longhand::DecorationLine
            | Longhand::DecorationStyle
            | Longhand::DecorationColor
            | Longhand::DecorationThickness
            | Longhand::DecorationInset => {
                let from = from.decoration.as_deref().cloned().unwrap_or_default();
                let own = self.decoration_mut();
                match property {
                    Longhand::DecorationLine => own.lines = from.lines,
                    Longhand::DecorationStyle => own.style = from.style,
                    Longhand::DecorationColor => own.color = from.color,
                    Longhand::DecorationInset => own.inset = from.inset,
                    _ => own.thickness = from.thickness,
                }
            }
            Longhand::UnderlineOffset => self.text.underline_offset = from.text.underline_offset.clone(),
            Longhand::UnderlinePosition => {
                self.text.underline_position = from.text.underline_position;
                self.text.underline_side = from.text.underline_side;
            }
            Longhand::SkipInk => self.text.skips_ink = from.text.skips_ink,
            Longhand::Ruby(part) => self.text.ruby.set(from.text.ruby.get(part)),
            Longhand::EmphasisStyle => self.text.emphasis_style = from.text.emphasis_style.clone(),
            Longhand::EmphasisColor => self.text.emphasis_color = from.text.emphasis_color,
            Longhand::EmphasisPosition => self.text.emphasis_position = from.text.emphasis_position,
            Longhand::BaselineSource => self.vertical_align.source = from.vertical_align.source,
            Longhand::AlignmentBaseline => self.vertical_align.line = from.vertical_align.line,
            Longhand::BaselineShift => self.vertical_align.shift = from.vertical_align.shift.clone(),
            Longhand::InitialLetter => self.initial_letter = from.initial_letter,
            Longhand::TextBoxTrim => self.text_box_trim = from.text_box_trim,
            Longhand::MarginTrim => self.margin_trim = from.margin_trim,
            Longhand::TextBoxEdge => self.text.box_edges = from.text.box_edges,
            Longhand::WhiteSpaceCollapse => self.white_space.spaces = from.white_space.spaces,
            Longhand::WhiteSpaceTrim => self.white_space_trim = from.white_space_trim,
            Longhand::TextWrapMode => self.white_space.wraps = from.white_space.wraps,
            Longhand::TextWrapStyle => self.text.wrap_style = from.text.wrap_style,
            Longhand::LetterSpacing => self.text.letter_spacing = from.text.letter_spacing.clone(),
            Longhand::WordSpacing => self.text.word_spacing = from.text.word_spacing.clone(),
            Longhand::TextTransform => self.text.transform = from.text.transform,
            Longhand::MathStyle => self.math.compact = from.math.compact,
            Longhand::MathShift => self.math.cramped = from.math.cramped,
            Longhand::MathDepth => self.math.depth = from.math.depth,
            Longhand::TabSize => self.text.tab_size = from.text.tab_size,
            Longhand::OverflowWrap => self.text.overflow_wrap = from.text.overflow_wrap,
            Longhand::WordBreak => self.text.word_break = from.text.word_break,
            Longhand::LineBreak => self.text.line_break = from.text.line_break,
            Longhand::TextAutospace => self.text.autospace = from.text.autospace,
            Longhand::Hyphens => self.text.hyphens = from.text.hyphens,
            Longhand::HyphenateCharacter => self.text.hyphen = from.text.hyphen.clone(),
            Longhand::TextJustify => self.text.justifies = from.text.justifies,
            Longhand::TextAlignLast => self.text.align_last = from.text.align_last,
            Longhand::ListStyle => self.list_style = from.list_style.clone(),
            Longhand::ListInside => self.list_inside = from.list_inside,
            Longhand::BorderCollapse => self.table.collapse = from.table.collapse,
            Longhand::BorderSpacing => self.table.spacing = from.table.spacing,
            Longhand::CaptionSide => self.table.caption_bottom = from.table.caption_bottom,
            Longhand::EmptyCells => self.table.hide_empty = from.table.hide_empty,
            Longhand::TableLayout => self.fixed_table = from.fixed_table,
            Longhand::ListImage => self.list_image = from.list_image.clone(),
            Longhand::Quotes => self.quotes = from.quotes.clone(),
            Longhand::Content => {
                let generated = self.generated_mut();
                generated.content = from.generated.content.clone();
                generated.is_without = from.generated.is_without;
            }
            Longhand::CounterReset => self.generated_mut().reset = from.generated.reset.clone(),
            Longhand::ViewTransitionName => self.generated_mut().view_name = from.generated.view_name.clone(),
            Longhand::ViewTransitionClass => {
                self.generated_mut().view_classes = from.generated.view_classes.clone()
            }
            Longhand::CounterIncrement => self.generated_mut().increment = from.generated.increment.clone(),
            Longhand::CounterSet => self.generated_mut().set = from.generated.set.clone(),
            Longhand::Margin(side) => *self.margin.side(side) = from.margin.get(side).clone(),
            Longhand::Inset(side) => *self.inset.side(side) = from.inset.get(side).clone(),
            Longhand::Named(id) => {
                if let Some(name) = id.name() {
                    let value = from.custom.get(&name).cloned();
                    self.custom = self.custom.with([(name, value)].into_iter().collect());
                }
            }
            Longhand::Custom | Longhand::All => {}
            Longhand::Svg(property) => self.svg.set(property, from.svg.get(property).cloned()),
            Longhand::Scroll(ScrollPart::BarColor) => {
                self.scrollbar_color.clone_from(&from.scrollbar_color);
            }
            Longhand::Scroll(ScrollPart::NoSteps) => self.hides_steps = from.hides_steps,
            Longhand::Scroll(part) => Rc::make_mut(&mut self.scroll).copy(part, &from.scroll),
            Longhand::Padding(side) => *self.padding.side(side) = from.padding.get(side).clone(),
            Longhand::BorderWidth(side) => {
                self.set_border_width(side, *from.told_border_width.get(side));
            }
            Longhand::BorderStyle(side) => {
                *self.border_style.side(side) = *from.border_style.get(side);
            }
            Longhand::BorderColor(side) => {
                *self.border_color.side(side) = self.color_like(property, from);
                *self.borders_follow.side(side) = *from.borders_follow.get(side);
                self.set_made(property, from.made(property).cloned());
            }
            Longhand::BorderRadius(corner) => {
                self.border_radius[usize::from(corner)] = from.border_radius[usize::from(corner)].clone();
            }
            Longhand::CornerShape(corner) => {
                self.corner_shape[usize::from(corner)] = from.corner_shape[usize::from(corner)];
            }
            Longhand::OverflowClipMargin => self.clip_margin = from.clip_margin,
            Longhand::OverflowX => self.overflow_x = from.overflow_x,
            Longhand::OverflowY => self.overflow_y = from.overflow_y,
            Longhand::LinkParameters => self.link_parameters.clone_from(&from.link_parameters),
            Longhand::TextOverflow => {
                self.wants_ellipsis = from.wants_ellipsis;
                self.overflow_marker.clone_from(&from.overflow_marker);
            }
            Longhand::Visibility => {
                self.visible = from.visible;
                self.table.collapsed = from.table.collapsed;
            }
            Longhand::Position => self.position = from.position,
            Longhand::ZIndex => self.z_index = from.z_index,
            Longhand::Clip => self.clip = from.clip.clone(),
            Longhand::Opacity => self.opacity = from.opacity,
            Longhand::Background(part) => Rc::make_mut(&mut self.background).copy(part, &from.background),
            Longhand::Mask(part) => match &from.mask {
                Some(mask) => self.mask_mut().copy(part, mask),
                None if self.mask.is_some() => self.mask_mut().copy(part, &BackgroundStyle::mask()),
                None => {}
            },
            Longhand::Motion(part) => {
                let values = from
                    .motion
                    .as_deref()
                    .map_or_else(|| MotionStyle::default().get(part), |own| own.get(part));
                Rc::make_mut(self.motion.get_or_insert_default()).set(part, &values);
            }
            Longhand::ObjectFit => self.object_fit = from.object_fit,
            Longhand::Anchor(part) => {
                if self.anchor.is_some() || from.anchor.is_some() {
                    let from = from.anchor.clone().unwrap_or_default();
                    Rc::make_mut(self.anchor.get_or_insert_default()).copy(part, &from);
                }
            }
            Longhand::BorderImage(BorderImagePart::All) => self.border_image.clone_from(&from.border_image),
            Longhand::BorderImage(part) => match &from.border_image {
                Some(image) => Rc::make_mut(self.border_image.get_or_insert_default()).copy(part, image),
                None => {
                    if let Some(own) = &mut self.border_image {
                        Rc::make_mut(own).copy(part, &BorderImageStyle::default());
                    }
                }
            },
            Longhand::ObjectPosition => self.object_position = from.object_position.clone(),
            Longhand::ObjectViewBox => self.object_view_box.clone_from(&from.object_view_box),
            Longhand::OffsetAnchor
            | Longhand::OffsetPosition
            | Longhand::OffsetDistance
            | Longhand::OffsetPath
            | Longhand::OffsetRotate
            | Longhand::PerspectiveOrigin
            | Longhand::Perspective
            | Longhand::TransformStyle => {
                if self.origins.is_some() || from.origins.is_some() {
                    let from = from.origins();
                    self.edit_origins(|to| match property {
                        Longhand::OffsetAnchor => to.anchor.clone_from(&from.anchor),
                        Longhand::OffsetPosition => to.offset.clone_from(&from.offset),
                        Longhand::OffsetDistance => to.distance.clone_from(&from.distance),
                        Longhand::OffsetPath => to.route.clone_from(&from.route),
                        Longhand::OffsetRotate => to.facing = from.facing,
                        Longhand::Perspective => to.viewer = from.viewer,
                        Longhand::TransformStyle => to.keeps_depth = from.keeps_depth,
                        _ => to.perspective.clone_from(&from.perspective),
                    });
                }
            }
            Longhand::BoxShadow => self.shadows = from.shadows.clone(),
            Longhand::TextShadow => self.text_shadows = from.text_shadows.clone(),
            Longhand::ColumnCount => self.columns_mut().count = from.columns().count,
            Longhand::ColumnWidth => self.columns_mut().width = from.columns().width,
            Longhand::ColumnHeight => self.columns_mut().height = from.columns().height,
            Longhand::ColumnWrap => self.columns_mut().wrap = from.columns().wrap,
            Longhand::ColumnFill => self.columns_mut().fill = from.columns().fill,
            Longhand::DecorationBreak => self.breaks.clones = from.breaks.clones,
            Longhand::ColumnSpan => self.breaks.spans = from.breaks.spans,
            Longhand::RuleInset(i) => *self.columns_mut().inset_mut(i) = from.columns().inset(i).clone(),
            Longhand::ColumnRuleWidth => self.columns_mut().rule.width = from.columns().rule.width,
            Longhand::ColumnRuleStyle => self.columns_mut().rule.style = from.columns().rule.style,
            Longhand::ColumnRuleColor => self.columns_mut().rule.color = from.columns().rule.color,
            Longhand::ColumnRuleBreak => self.columns_mut().rule.breaks = from.columns().rule.breaks,
            Longhand::ColumnRuleVisibility => {
                self.columns_mut().rule.visibility = from.columns().rule.visibility
            }
            Longhand::RowRuleWidth => self.columns_mut().row_rule.width = from.columns().row_rule.width,
            Longhand::RowRuleStyle => self.columns_mut().row_rule.style = from.columns().row_rule.style,
            Longhand::RowRuleColor => self.columns_mut().row_rule.color = from.columns().row_rule.color,
            Longhand::RowRuleBreak => self.columns_mut().row_rule.breaks = from.columns().row_rule.breaks,
            Longhand::RowRuleVisibility => {
                self.columns_mut().row_rule.visibility = from.columns().row_rule.visibility
            }
            Longhand::RuleOverlap => self.columns_mut().column_over_row = from.columns().column_over_row,
            Longhand::BreakBefore => self.breaks.before = from.breaks.before,
            Longhand::BreakAfter => self.breaks.after = from.breaks.after,
            Longhand::BreakInside => self.breaks.inside = from.breaks.inside,
            Longhand::Page => {
                if from.breaks.names_page {
                    self.page = from.page.clone();
                }
                self.breaks.names_page = from.breaks.names_page;
            }
            Longhand::Orphans => self.together.orphans = from.together.orphans,
            Longhand::Widows => self.together.widows = from.together.widows,
            Longhand::OutlineWidth => self.outline_mut().width = from.outline().width,
            Longhand::OutlineStyle => {
                let (outline, from) = (self.outline_mut(), from.outline());
                (outline.style, outline.is_auto) = (from.style, from.is_auto);
            }
            Longhand::OutlineColor => self.outline_mut().color = from.outline().color,
            Longhand::OutlineOffset => self.outline_mut().offset = from.outline().offset,
            Longhand::Transform
            | Longhand::TransformOrigin
            | Longhand::Translate
            | Longhand::Rotate
            | Longhand::Scale
            | Longhand::BackfaceVisibility => {
                let from = from.transform.as_deref().cloned().unwrap_or_default();
                let to = self.transform_mut();
                match property {
                    Longhand::Transform => to.list = from.list,
                    Longhand::TransformOrigin => to.origin = from.origin,
                    Longhand::Translate => to.translate = from.translate,
                    Longhand::Rotate => to.rotate = from.rotate,
                    Longhand::Scale => to.scale = from.scale,
                    _ => to.backface = from.backface,
                }
            }
            Longhand::Isolation => self.isolated = from.isolated,
            Longhand::ClipPath => self.clip_path.clone_from(&from.clip_path),
            Longhand::ShapeOutside => {
                self.shape_mut().shape = from.shape.as_ref().and_then(|shape| shape.shape.clone());
                self.shape_mut().picture = from.shape.as_ref().and_then(|shape| shape.picture.clone());
            }
            Longhand::ShapeMargin => {
                self.shape_mut().margin =
                    from.shape.as_ref().map_or(LengthPercentage::ZERO, |shape| shape.margin.clone());
            }
            Longhand::ShapeImageThreshold => {
                self.shape_mut().threshold = from.shape.as_ref().map_or(0.0, |shape| shape.threshold);
            }
            Longhand::Contain => self.contain = from.contain,
            Longhand::ContainerType => self.container_type = from.container_type,
            Longhand::ContainerName => self.container_name.clone_from(&from.container_name),
            Longhand::ContentVisibility => self.content_visibility = from.content_visibility,
            Longhand::ContainIntrinsicWidth | Longhand::ContainIntrinsicHeight => {
                let axis = usize::from(property == Longhand::ContainIntrinsicHeight);
                self.contain_intrinsic[axis] = from.contain_intrinsic[axis];
                self.remembers[axis] = from.remembers[axis];
            }
            Longhand::WillChange => {
                self.will_change = from.will_change;
                self.will_change_text.clone_from(&from.will_change_text);
            }
            Longhand::PointerEvents => self.pointer_events = from.pointer_events,
            Longhand::TouchAction => self.touch_action = from.touch_action,
            Longhand::Resize => self.resize = from.resize,
            Longhand::Interactivity => self.interactivity_inert = from.interactivity_inert,
            Longhand::UserSelect => self.user_select = from.user_select,
            Longhand::ColorScheme => {
                self.color_scheme = from.color_scheme.on_page_of(&self.color_scheme);
            }
            Longhand::ForcedColorAdjust => self.forced_color_adjust = from.forced_color_adjust,
            Longhand::Appearance => {
                (self.appearance, self.appearance_name) = (from.appearance, from.appearance_name);
            }
            Longhand::FieldSizing => self.field_sizing_content = from.field_sizing_content,
            Longhand::InterpolateSize => self.interpolate_size = from.interpolate_size,
            Longhand::Cursor => {
                (self.cursor, self.cursor_pictures) = (from.cursor, from.cursor_pictures.clone());
            }
            Longhand::Float => {
                self.float = from.told_float;
                self.told_by_lines[0] = from.told_by_lines[0];
            }
            Longhand::Clear => {
                self.clear = from.clear;
                self.told_by_lines[1] = from.told_by_lines[1];
            }
            Longhand::TextIndent => self.text_indent = from.text_indent.clone(),
            Longhand::Width => self.width = from.width.clone(),
            Longhand::Height => self.height = from.height.clone(),
            Longhand::MinWidth => self.min_width = from.min_width.clone(),
            Longhand::MinHeight => self.min_height = from.min_height.clone(),
            Longhand::MaxWidth => self.max_width = from.max_width.clone(),
            Longhand::MaxHeight => self.max_height = from.max_height.clone(),
            Longhand::AspectRatio => self.aspect_ratio = from.aspect_ratio,
            Longhand::BoxSizing => self.border_box = from.border_box,
            Longhand::FlexDirection => {
                (self.flex.column, self.flex.reverse) =
                    (from.declared_flex().column, from.declared_flex().reverse);
            }
            Longhand::FlexGrow => self.flex.grow = from.declared_flex().grow,
            Longhand::FlexShrink => self.flex.shrink = from.declared_flex().shrink,
            Longhand::FlexBasis => self.flex.basis = from.declared_flex().basis.clone(),
            Longhand::JustifyContent => self.flex.justify_content = from.declared_flex().justify_content,
            Longhand::AlignContent => self.flex.align_content = from.declared_flex().align_content,
            Longhand::AlignItems => self.flex.align_items = from.declared_flex().align_items,
            Longhand::AlignSelf => self.flex.align_self = from.declared_flex().align_self,
            Longhand::RowGap => {
                self.flex.normal_gap[0] = from.declared_flex().normal_gap[0];
                self.flex.row_gap = from.declared_flex().row_gap.clone();
            }
            Longhand::ColumnGap => {
                self.flex.normal_gap[1] = from.declared_flex().normal_gap[1];
                self.flex.column_gap = from.declared_flex().column_gap.clone();
            }
            Longhand::Order => self.flex.order = from.declared_flex().order,
            Longhand::ReadingOrder => self.flex.reading_order = from.declared_flex().reading_order,
            Longhand::ReadingFlow => self.flex.reading_flow = from.declared_flex().reading_flow,
            Longhand::ScrollMarkerGroup => {
                Rc::make_mut(&mut self.scroll).marker_group = from.scroll.marker_group;
            }
            Longhand::FlexWrap => {
                (self.flex.wrap, self.flex.balance) =
                    (from.declared_flex().wrap, from.declared_flex().balance);
            }
            Longhand::FlexLineCount => self.flex.line_count = from.declared_flex().line_count,
            Longhand::JustifyItems => self.flex.justify_items = from.declared_flex().justify_items,
            Longhand::JustifySelf => self.flex.justify_self = from.declared_flex().justify_self,
            Longhand::GridTemplateColumns => self.grid_mut().columns = from.grid.columns.clone(),
            Longhand::FitTolerance => self.grid_mut().fit_tolerance = from.grid.fit_tolerance.clone(),
            Longhand::GridLanesDirection => self.grid_mut().lane_direction = from.grid.lane_direction,
            Longhand::GridLanesPack => self.grid_mut().lane_dense = from.grid.lane_dense,
            Longhand::GridTemplateRows => self.grid_mut().rows = from.grid.rows.clone(),
            Longhand::GridTemplateAreas => self.grid_mut().areas = from.grid.areas.clone(),
            Longhand::GridAutoColumns => self.grid_mut().auto_columns = from.grid.auto_columns.clone(),
            Longhand::GridAutoRows => self.grid_mut().auto_rows = from.grid.auto_rows.clone(),
            Longhand::GridAutoFlow => {
                let grid = self.grid_mut();
                (grid.by_column, grid.dense) = (from.grid.by_column, from.grid.dense);
            }
            Longhand::GridLine(edge) => {
                let line = grid_edge(&mut (*from.grid).clone(), edge).clone();
                *grid_edge(self.grid_mut(), edge) = line;
            }
        }
    }
}

/// A color that is made from the current one.
fn mixed(tokens: &[Token], current: Color) -> Color {
    Color::parse_with(&mut Cursor::new(tokens), current).unwrap_or(current)
}

/// Edges count as in [`Longhand::GridLine`].
pub(super) fn grid_edge(grid: &mut GridStyle, edge: u8) -> &mut GridLine {
    let lines = if edge < 2 { &mut grid.row } else { &mut grid.column };
    &mut lines[usize::from(edge % 2)]
}

/// What `justify-items` is without a value of its own:
/// <https://drafts.csswg.org/css-align/#valdef-justify-items-legacy>
fn legacy(parent: &ComputedStyle) -> Alignment {
    let around = parent.flex.justify_items;
    if around.legacy { around } else { Alignment::NORMAL }
}
