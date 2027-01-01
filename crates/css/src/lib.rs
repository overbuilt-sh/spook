//! CSS: syntax, selectors, the cascade and computed values.
//!
//! References: <https://drafts.csswg.org/css-syntax/>,
//! <https://drafts.csswg.org/selectors/>, <https://drafts.csswg.org/css-cascade/>
//!
//! Known gaps: containers and scopes. Declarations and rules that
//! use them are dropped, as the specs require for anything unsupported.

mod cascade;
mod corners;
mod cssom;
pub mod hash;
mod selectors;
mod source_set;
mod syntax;
pub mod typed;
mod values;

pub use cascade::{
    AnchorUse, Around, BarLook, Changes, ComputedStyle, CounterStyles, CueClasses, CueStyle, Edges, Effect,
    Effects, FirstLines, FontRequest, FontUnits, GaugeLook, HighlightPaint, Keyframe, Mixed, Moving, Needs,
    Outline, Owned, PARTS, PageStyle, Parts, PictureMotion, StyleEngine, StyleInput, StyleMap, Styles,
    TableStyle, ViewBox, ViewGroup, Viewport, tree_at,
};
pub use corners::{Radii, fit_corners, is_in_corners};
pub use cssom::{
    DeclarationText, FunctionText, IN_FUNCTION, ImportText, PAGED, RuleKind, RuleText, SCOPED, color_text,
    container_text, current_name, declaration_reads, declaration_texts, declarations_for, declared_names,
    easing_text, feature_families_text, find_sided, font_face_declaration_texts, font_face_value_text,
    font_style, font_style_with, function_declaration_texts, function_text, function_value_text, import_text,
    import_with_media, inner_rule_text, is_canvas_filter, is_property, join_values, keyframe_selector_text,
    keyframe_text, lone_style, media_matches, media_text, namespace_rules, namespace_text,
    navigation_types_of, page_selector_text, part_names, remove_declaration, rule_text, rule_text_with,
    rule_texts, scope_text, selector_text, share, side_names, unquoted, value_text, write_declarations,
    write_rule,
};
pub use selectors::{
    PseudoElement, SelectorList, Specificity, Tree as SelectorTree, named_view_pseudo, parse_selector_list,
    pseudo_element_name, valid_view_type,
};
pub use source_set::{SourceChoice, choose_source, choose_source_with_width, is_picture_type};
pub use syntax::{
    Import, Stylesheet, imports, parse_font_face, parse_stylesheet, parse_stylesheet_at, supports,
    value_without_quirks, without_quirks,
};
pub use typed::{
    Base, ColorChannel, ColorExpr, MathExpr, NumericType, TransformExpr, UnparsedPart, canonical, convert,
    number_text, parse_color, parse_numeric_text, parse_transform_list, parse_unparsed, single_ident,
    split_value_list, valid_unit,
};
pub use values::counter_style::{counter_descriptor, counter_style_name};
pub use values::{
    Align, AspectRatio, BorderStyle, Clear, ClipMargin, Color, Declaration, Display, Distribute, FlexStyle,
    FlexWrap, Float, FontFamily, FontStyle, FontUnit, Gauge, Language, LengthPercentage, LineHeight,
    ListStyle, Longhand, MarkerMode, MouseCursor, Overflow, PointerEvents, Position, ReadingFlow,
    ScrollMarkerGroup, Size, TextAlign, TextStyle, UnicodeBidi, UserSelect, VerticalAlign, WhiteSpace,
    WritingMode, align, anchor, background, border_image, clamp, color_space, columns, container, content,
    decoration, easing, emphasis, filter, font, grid, image, inline, link, longhands, math, mix, motion,
    names, page, path, position_try, registered, route, ruby, scheme, scroll, shape, svg, text, timeline,
    transform, writing,
};
