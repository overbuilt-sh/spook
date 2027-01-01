//! What scripts ask for: declarations as text, computed values and media
//! queries. <https://drafts.csswg.org/cssom/>

mod border_image;
mod calculation;
mod colors;
mod filters;
mod flexes;
mod generated;
mod gradients;
mod grids;
mod layers;
mod motion;
mod parts;
mod rules;
mod shapes;
mod sums;
mod transforms;

pub(crate) use calculation::simplify as simplify_sums;
pub use motion::easing as easing_text;
pub use parts::{
    declared_names, find_sided, join_sides, join_values, part_names, remove_declaration, side_names,
};
pub(crate) use rules::declared_namespaces;
pub use rules::{
    FunctionText, IN_FUNCTION, ImportText, PAGED, RuleKind, RuleText, SCOPED, container_text,
    feature_families_text, font_face_declaration_texts, font_face_value_text, function_declaration_texts,
    function_text, function_value_text, import_text, import_with_media, inner_rule_text,
    keyframe_selector_text, keyframe_text, namespace_rules, namespace_text, navigation_types_of,
    page_selector_text, rule_text, rule_text_with, rule_texts, scope_text, selector_text, unquoted,
    write_declarations, write_rule,
};
pub(crate) use transforms::functions as transform_functions;

use crate::cascade::{ComputedStyle, FontUnits, Substitutions, Viewport};
use crate::corners;
use crate::syntax::{Cursor, MediaQueryList, Token, is_image_set, parse_declarations, seen_query, tokenize};
use crate::values::anchor;
use crate::values::background::{BackgroundStyle, BoxArea, Shadow};
use crate::values::clamp::LineClamp;
use crate::values::columns::{BREAKS, Break, ColumnFill, ColumnStyle, ColumnWrap};
use crate::values::contain;
use crate::values::container::ContainerType;
use crate::values::decoration::{self, Inset, LineStyle, Thickness};
use crate::values::emphasis::{self, Style as EmphasisStyle};
use crate::values::font::{self, Alternate, FeatureGroup, Palette, Smoothing, Synthesis};
use crate::values::grid::GridLine;
use crate::values::image::{Image, ImageSet, ObjectFit};
use crate::values::inline::write as inline;
use crate::values::link;
use crate::values::position_try;
use crate::values::route;
use crate::values::ruby::{self, Role};
use crate::values::shape::ShapeBox;
use crate::values::svg::{self, SvgProperty, SvgValue};
use crate::values::text::{Case, OverflowWrap, Spaces, TabSize, TextWrapStyle, WhiteSpaceTrim, WordBreak};
use crate::values::transform::{OffsetPosition, Transform, TransformStyle, is_only_a_look, largest};
use crate::values::typed::resolved;
use crate::values::writing::{Combine, Orientation};
use crate::values::{
    BorderStyle, ClipMargin, Color, Declaration, Display, FlexWrap, Float, FontFamily, FontStyle,
    LengthPercentage, LineHeight, Longhand, Overflow, Position, Size, TextAlign, UnicodeBidi, Value,
    WIDE_KEYWORDS, WritingMode, longhands, parse_property, placed, without_prefix,
};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::rc::Rc;

/// Whether a media query is true. An empty one is.
pub fn media_matches(query: &str, viewport: Viewport) -> bool {
    MediaQueryList::parse(Cursor::new(&tokenize(query))).matches(viewport)
}

/// A media query as scripts see it.
pub fn media_text(query: &str) -> String {
    let tokens = tokenize(query);
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    if cursor.is_empty() {
        return String::new();
    }
    let one = |query: Cursor| {
        let Some(query) = seen_query(query) else { return "not all".to_owned() };
        let lower = |token: &Token| match token {
            Token::Ident(word) if !word.starts_with("--") => Token::Ident(word.to_ascii_lowercase()),
            other => other.clone(),
        };
        let mut tokens: Vec<Token> = query.tokens().iter().map(lower).collect();
        close(&mut tokens);
        let text = write_tokens(&tokens).replace(" :", ":").replace(": ", ":").replace(':', ": ");
        // Ratios have spaces around the slash.
        if text.contains("aspect-ratio") { text.replace(" / ", "/").replace('/', " / ") } else { text }
    };
    cursor.split_commas().into_iter().map(one).collect::<Vec<_>>().join(", ")
}

/// One declaration as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclarationText {
    pub name: String,
    pub value: String,
    pub important: bool,
}

thread_local! {
    static READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many texts with declarations scripts have had read so far. Tests use this
/// to see that changing one property does not read all of a style again.
pub fn declaration_reads() -> u64 {
    READS.get()
}

/// The valid declarations in a `style` attribute. The last one for a property
/// counts.
pub fn declaration_texts(css: &str) -> Vec<DeclarationText> {
    READS.set(READS.get() + 1);
    declarations_in(Cursor::new(&tokenize(css)))
}

fn declarations_in(mut cursor: Cursor) -> Vec<DeclarationText> {
    let mut found: Vec<DeclarationText> = Vec::new();
    while !cursor.is_empty() {
        let mut item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        item.skip_whitespace();
        let Some(Token::Ident(name)) = item.next() else { continue };
        item.skip_whitespace();
        if !item.eat(&Token::Colon) {
            continue;
        }
        let value = item.take_until(|t| *t == Token::Delim('!'));
        let important = item.next().is_some();
        if important {
            item.trim();
            let is_important =
                matches!(item.next(), Some(Token::Ident(w)) if w.eq_ignore_ascii_case("important"));
            if !is_important || !item.is_empty() {
                continue;
            }
        }
        let name = if name.starts_with("--") { name.clone() } else { name.to_ascii_lowercase() };
        let name = current_name(&name).to_owned();
        if let Some(value) = checked(&name, value) {
            let new = DeclarationText { name, value, important };
            // Important ones that came earlier win.
            let is_kept = |d: &DeclarationText| d.important && !new.important;
            if found.iter().any(|d| is_kept(d) && (d.name == new.name || d.value_of(&new.name).is_some())) {
                continue;
            }
            found.retain(|d| d.name != new.name && (is_kept(d) || !new.is_whole_of(&d.name)));
            // What `all` says already needs no other declaration.
            let is_same = |d: &DeclarationText| d.important == new.important && d.value == new.value;
            let shares = |d: &DeclarationText| {
                d.name != "all" && (d.value_of(&new.name).is_some() || new.value_of(&d.name).is_some())
            };
            let is_said = found.iter().any(|d| d.is_whole_of(&new.name) && is_same(d));
            if !is_said || found.iter().any(shares) {
                found.push(new);
            }
        }
    }
    grids::merge(&mut found);
    parts::settle_sides(&mut found);
    parts::merge_pairs(&mut found);
    found
}

/// The name that a property goes by now, which some had another one before:
/// <https://drafts.csswg.org/css-align/#gap-legacy>,
/// <https://drafts.csswg.org/css-ui/#appearance-switching>,
/// <https://compat.spec.whatwg.org/#css-simple-aliases>
pub fn current_name(name: &str) -> &str {
    match name {
        "grid-gap" => "gap",
        "grid-row-gap" => "row-gap",
        "grid-column-gap" | "-webkit-column-gap" => "column-gap",
        "-webkit-appearance" => "appearance",
        "word-wrap" => "overflow-wrap",
        name => without_prefix(name).unwrap_or(name),
    }
}

/// A value for a property as scripts see it, or `None` if it is not valid.
pub fn value_text(name: &str, value: &str) -> Option<String> {
    value_from_tokens(name, &tokenize(value))
}

pub(crate) fn value_from_tokens(name: &str, tokens: &[Token]) -> Option<String> {
    let is_outside = |t: &Token| matches!(t, Token::Semicolon | Token::Delim('!'));
    let mut all = Cursor::new(tokens);
    all.take_until(is_outside);
    if all.is_empty() { checked(name, Cursor::new(tokens)) } else { None }
}

/// Reads a number or a percentage, as a part of one, that says nothing about
/// any element.
pub fn share(text: &str) -> Option<f64> {
    let tokens = tokenize(text);
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let share = crate::values::calc::share(&mut cursor)?;
    cursor.is_empty().then_some(f64::from(share))
}

/// What a value sets, or nothing if it is not valid.
pub fn declarations_for(name: &str, value: &str) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    if value_text(name, value).is_some() {
        parse_property(name, Cursor::new(&tokenize(value)), false, &mut declarations);
    }
    declarations
}

/// The style of text that a `font` value asks for, or `None` if it is not
/// valid: <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-font>
pub fn font_style(font: &str, units: FontUnits) -> Option<ComputedStyle> {
    font_style_with(font, "", 10.0, units)
}

/// The same with other declarations after the font, and in an element whose own font has a size.
pub fn font_style_with(font: &str, others: &str, size: f32, units: FontUnits) -> Option<ComputedStyle> {
    value_text("font", font)?;
    let is_keyword = WIDE_KEYWORDS.contains(&font.trim());
    if is_keyword || crate::cascade::has_references(&tokenize(font)) {
        return None;
    }
    let declarations = parse_declarations(&format!("font: {font};{others}"));
    let mut parent = ComputedStyle::default();
    parent.font_size = size;
    let viewport = Viewport::screen(0.0, 0.0);
    let all: Vec<_> = declarations.iter().collect();
    let none = Substitutions::default();
    Some(ComputedStyle::compute(all[..].into(), &parent, Some(&parent), viewport, &none, units, None))
}

/// Whether a canvas can have a filter: <https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-filter>
pub fn is_canvas_filter(text: &str) -> bool {
    value_text("filter", text).is_some()
        && !WIDE_KEYWORDS.iter().any(|word| text.trim().eq_ignore_ascii_case(word))
        && !crate::cascade::has_references(&tokenize(text))
}

/// What declarations make of an element that is nowhere.
pub fn lone_style(declarations: &[Declaration]) -> ComputedStyle {
    let parent = ComputedStyle::default();
    let all: Vec<_> = declarations.iter().collect();
    let none = Substitutions::default();
    // Without a font this is what characters measure.
    let units = |font: &crate::cascade::FontRequest, _| font.size / 2.0;
    ComputedStyle::compute(
        all[..].into(),
        &parent,
        Some(&parent),
        Viewport::screen(0.0, 0.0),
        &none,
        &units,
        None,
    )
}

/// The canonical value of a white-space shorthand.
fn white_space_value(spaces: Spaces, wraps: bool, trim: WhiteSpaceTrim) -> String {
    let spaces_name = match spaces {
        Spaces::Collapse => "collapse",
        Spaces::Discard => "discard",
        Spaces::PreserveBreaks => "preserve-breaks",
        Spaces::Preserve => "preserve",
        Spaces::PreserveSpaces => "preserve-spaces",
        Spaces::BreakSpaces => "break-spaces",
    };
    if trim.is_none() {
        let legacy = match (spaces, wraps) {
            (Spaces::Collapse, true) => Some("normal"),
            (Spaces::Collapse, false) => Some("nowrap"),
            (Spaces::Preserve, false) => Some("pre"),
            (Spaces::Preserve, true) => Some("pre-wrap"),
            (Spaces::PreserveBreaks, true) => Some("pre-line"),
            (Spaces::BreakSpaces, true) => Some("break-spaces"),
            _ => None,
        };
        if let Some(name) = legacy {
            return name.to_owned();
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    if spaces != Spaces::Collapse {
        parts.push(spaces_name);
    }
    if !wraps {
        parts.push("nowrap");
    }
    parts.extend(trim.words());
    parts.join(" ")
}

/// The canonical value of a text-wrap shorthand.
fn text_wrap_value(wraps: bool, style: TextWrapStyle) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if style == TextWrapStyle::Auto {
        parts.push(if wraps { "wrap" } else { "nowrap" });
    } else {
        if !wraps {
            parts.push("nowrap");
        }
        parts.push(style.name());
    }
    parts.join(" ")
}

fn emphasis_style(style: &EmphasisStyle) -> String {
    match style {
        EmphasisStyle::None => "none".into(),
        EmphasisStyle::String(text) => quoted(text),
        EmphasisStyle::Keyword { open, shape: None } => (if *open { "open" } else { "filled" }).into(),
        EmphasisStyle::Keyword { open: false, shape: Some(shape) } => shape.name().into(),
        EmphasisStyle::Keyword { open: true, shape: Some(shape) } => format!("open {}", shape.name()),
    }
}

fn emphasis_parts(value: Cursor) -> Option<[String; 2]> {
    let (mark, color) = emphasis::parts(value)?;
    let color = if color.is_empty() { "currentcolor".into() } else { checked("text-emphasis-color", color)? };
    Some([emphasis_style(&mark), color])
}

/// The line, thickness, style and color of a `text-decoration`.
fn decoration_parts(value: &str) -> Option<[String; 4]> {
    let names = ["line", "style", "color", "thickness"].map(|part| format!("text-decoration-{part}"));
    let [mut lines, mut style, mut color, mut thickness] =
        ["none", "solid", "currentcolor", "auto"].map(str::to_owned);
    for word in parts::words(value) {
        let (at, text) =
            names.iter().enumerate().find_map(|(at, name)| Some((at, value_text(name, word)?)))?;
        match at {
            0 if lines != "none" => lines = format!("{lines} {text}"),
            _ => *[&mut lines, &mut style, &mut color, &mut thickness][at] = text,
        }
    }
    Some([decoration_lines(&lines), thickness, style, color])
}

/// Lines on text in the order of their grammar.
fn decoration_lines(value: &str) -> String {
    let mut lines = parts::words(value);
    lines.sort_by_key(|line| {
        ["underline", "overline", "line-through"].iter().position(|l| l == line).unwrap_or(3)
    });
    lines.join(" ")
}

/// A `text-decoration` with only what is not as usual.
fn decoration_text(parts: &[String; 4]) -> String {
    let usual = ["none", "auto", "solid", "currentcolor"];
    let set = parts.iter().zip(usual).filter(|(part, usual)| part != usual);
    let words: Vec<&str> = set.map(|(part, _)| part.as_str()).collect();
    if words.is_empty() { "none".to_owned() } else { words.join(" ") }
}

/// Shadows with their color first and `inset` last.
fn shadow_text(tokens: &[Token]) -> String {
    let one = |mut shadow: Cursor| {
        shadow.trim();
        let text = write_tokens(shadow.tokens());
        let mut words: Vec<(u8, String)> = parts::words(&text)
            .into_iter()
            .map(|word| match word {
                "none" => (1, word.to_owned()),
                "0" => (1, "0px".to_owned()),
                "inset" => (2, word.to_owned()),
                _ => value_text("color", word).map_or_else(|| (1, word.to_owned()), |color| (0, color)),
            })
            .collect();
        words.sort_by_key(|(place, _)| *place);
        words.into_iter().map(|(_, word)| word).collect::<Vec<_>>().join(" ")
    };
    Cursor::new(tokens).split_commas().into_iter().map(one).collect::<Vec<_>>().join(", ")
}

/// What `font-variant-alternates` asks for, in the order of its grammar.
fn alternates_text(alternates: &[Alternate]) -> String {
    let one = |asked: &Alternate| match asked.names.as_slice() {
        [] => asked.kind.word().to_owned(),
        names => {
            let ident = |name: &Rc<str>| write_tokens(&[Token::Ident(name.to_string())]);
            format!("{}({})", asked.kind.word(), list(names, ident))
        }
    };
    if alternates.is_empty() {
        return "normal".to_owned();
    }
    alternates.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// `font-variant`, from the text of each of its longhands.
fn variant_text(words: impl IntoIterator<Item = String>) -> String {
    let words: Vec<String> = words.into_iter().filter(|word| word != "normal").collect();
    if words.is_empty() { "normal".to_owned() } else { words.join(" ") }
}

/// The canonical form of a shorthand whose longhands are known, if they are.
fn shorthand_text(name: &str, declarations: &[Declaration]) -> Option<String> {
    match name {
        "grid-area" | "grid-row" | "grid-column" | "grid-row-start" | "grid-row-end"
        | "grid-column-start" | "grid-column-end" => {
            let lines = declarations
                .iter()
                .map(|declaration| match &declaration.value {
                    Value::GridLine(line) => Some(line),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some(placement(&lines))
        }
        "font-variant" | "font-variant-alternates" => {
            let one = |declaration: &Declaration| match (declaration.property, &declaration.value) {
                (_, Value::FontAlternates(alternates)) => Some(alternates_text(alternates)),
                (Longhand::FontFeatures(group), Value::FontSettings(features)) => {
                    Some(crate::values::font::features_text(group, features))
                }
                _ => None,
            };
            Some(variant_text(declarations.iter().map(one).collect::<Option<Vec<_>>>()?))
        }
        "grid-template-areas" => match declarations {
            [Declaration { value: Value::GridAreas(areas), .. }] => Some(grids::areas(areas)),
            _ => None,
        },
        "grid-auto-flow" => match declarations {
            [Declaration { value: Value::GridFlow { by_column, dense }, .. }] => {
                Some(grids::flow(*by_column, *dense))
            }
            _ => None,
        },
        "white-space" => {
            let (mut spaces, mut wraps, mut trim) = (Spaces::Collapse, true, WhiteSpaceTrim::NONE);
            for declaration in declarations {
                match (declaration.property, &declaration.value) {
                    (Longhand::WhiteSpaceCollapse, Value::WhiteSpace(space)) => spaces = space.spaces,
                    (Longhand::TextWrapMode, Value::Flag(value)) => wraps = *value,
                    (Longhand::WhiteSpaceTrim, Value::WhiteSpaceTrim(value)) => trim = *value,
                    _ => return None,
                }
            }
            Some(white_space_value(spaces, wraps, trim))
        }
        "white-space-trim" => match declarations {
            [Declaration { value: Value::WhiteSpaceTrim(trim), .. }] => {
                let trimmed: Vec<&str> = trim.words().collect();
                Some(if trimmed.is_empty() { "none".to_owned() } else { trimmed.join(" ") })
            }
            _ => None,
        },
        "touch-action" => match &declarations.first()?.value {
            Value::RuleKeyword(action) => Some((*action).to_owned()),
            _ => None,
        },
        "text-autospace" => match &declarations.first()?.value {
            Value::TextAutospace(space) => Some(space.text()),
            _ => None,
        },
        "display" => match declarations.first()?.value {
            Value::Role(role, is_block) => Some(role_name(role, is_block)?.to_owned()),
            // These have other names, but are the same.
            Value::Display(value @ (Display::Flex | Display::InlineFlex)) => Some(display(value).to_owned()),
            _ => None,
        },
        "ruby-position" | "ruby-align" | "ruby-merge" | "ruby-overhang" => {
            match declarations.first()?.value {
                Value::Ruby(setting) => Some(setting.name().to_owned()),
                _ => None,
            }
        }
        "text-emphasis-style" => match &declarations.first()?.value {
            Value::EmphasisStyle(mark) => Some(emphasis_style(mark)),
            _ => None,
        },
        "text-emphasis-position" => match &declarations.first()?.value {
            Value::EmphasisPosition(position) => Some(position.name().to_owned()),
            _ => None,
        },
        "text-wrap" => {
            let (mut wraps, mut style) = (true, TextWrapStyle::Auto);
            for declaration in declarations {
                match (declaration.property, &declaration.value) {
                    (Longhand::TextWrapMode, Value::Flag(value)) => wraps = *value,
                    (Longhand::TextWrapStyle, Value::TextWrapStyle(value)) => style = *value,
                    _ => return None,
                }
            }
            Some(text_wrap_value(wraps, style))
        }
        _ => None,
    }
}

/// Values with the numbers that they leave out, and in the order of their
/// grammar. Math stays as it is written.
fn implied(tokens: &[Token], declarations: &[Declaration]) -> Option<String> {
    let [Declaration { property, value, .. }] = declarations else { return None };
    let is_math = |token: &Token| matches!(token, Token::Function(name) if name != "reversed");
    if tokens.iter().any(is_math) {
        return None;
    }
    match (property, value) {
        (_, Value::AspectRatio(ratio)) => {
            let [width, height] = ratio.written?;
            let auto = if ratio.auto { "auto " } else { "" };
            Some(format!("{auto}{} / {}", number(width), number(height)))
        }
        (_, Value::Counters(changes)) => Some(generated::changes(Some(changes))),
        (_, Value::CounterResets(resets)) => Some(generated::resets(Some(resets))),
        (Longhand::FontFeatures(FeatureGroup::Settings), Value::FontSettings(settings)) => {
            let one = |(tag, value): &([u8; 4], u32)| {
                let tag = quoted(&String::from_utf8_lossy(tag));
                if *value == 1 { tag } else { format!("{tag} {value}") }
            };
            Some(if settings.is_empty() { "normal".to_owned() } else { list(settings, one) })
        }
        (Longhand::FontFeatures(group), Value::FontSettings(settings)) if *group != FeatureGroup::Kerning => {
            Some(font::features_text(*group, settings))
        }
        _ => None,
    }
}

fn checked(name: &str, mut value: Cursor) -> Option<String> {
    value.trim();
    let mut declarations = Vec::new();
    parse_property(name, value, false, &mut declarations);
    if declarations.is_empty() {
        return None;
    }
    // What is worked out for a line stays as it was written.
    let is_math = name.starts_with("grid-") && value.tokens().iter().any(|t| matches!(t, Token::Function(_)));
    if !is_math && let Some(text) = shorthand_text(name, &declarations) {
        return Some(text);
    }
    if name.starts_with("--") {
        return Some(write_tokens(value.tokens()));
    }
    let has_references = crate::cascade::has_references(value.tokens());
    // What it means shows only once the references are replaced, and their names
    // keep their capitals: <https://drafts.csswg.org/css-variables/#serializing-custom-props>
    if has_references {
        let mut tokens = value.tokens().to_vec();
        close(&mut tokens);
        return Some(write_all(&tokens, true));
    }
    if (name.ends_with("opacity") || name.ends_with("shape-image-threshold"))
        && let [Token::Percentage(percent)] = value.tokens()
    {
        return Some(number(percent / 100.0));
    }
    if let Some(Declaration { value: Value::ScrollMarkerGroup(group), .. }) = declarations.first() {
        return Some(group.text());
    }
    if let Some(Declaration { value: Value::FontFamily(families), .. }) = declarations.first()
        && name == "font-family"
    {
        let one = |(own, mut written): (&FontFamily, Cursor)| {
            written.trim();
            match written.tokens() {
                // Some systems have a word of their own for this.
                [Token::Ident(word)] if *own == FontFamily::SystemUi && word.starts_with(['-', 'B', 'b']) => {
                    word.clone()
                }
                _ => family(own),
            }
        };
        return Some(list(families.iter().zip(value.split_commas()), one));
    }
    if name == "paint-order"
        && let Some(Declaration { value: Value::Svg(SvgValue::Word(order)), .. }) = declarations.first()
    {
        return Some((*order).to_owned());
    }
    let functional_rule = name.ends_with("rule-color")
        && value.tokens().iter().any(|t| {
            matches!(t,Token::Function(s) if s=="color-mix"||s=="color")
                || matches!(t,Token::Ident(s) if s=="from")
        });
    let is_color = !functional_rule && (name.contains("color") || matches!(name, "fill" | "stroke"));
    if is_color && let Some(text) = colors::specified(value) {
        return Some(text);
    }
    // Names that authors make up keep their capitals.
    let has_names = [
        "font",
        "content",
        "counter",
        "grid",
        "list-style",
        "animation",
        "transition",
        "container",
        "timeline",
        "will-change",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name == "page";
    let lower = |token: &Token| match token {
        Token::Ident(word) if !has_names && !word.starts_with("--") => {
            Token::Ident(word.to_ascii_lowercase())
        }
        other => other.clone(),
    };
    let mut tokens: Vec<Token> = value.tokens().iter().map(lower).collect();
    close(&mut tokens);
    tokens = calculation::simplify(&tokens);
    tokens = image_sets(&tokens);
    simplify_alignment(name, &mut tokens);
    link::order_modifiers(&mut tokens);
    if !has_references {
        anchor::order_functions(&mut tokens);
    }
    if let Some(text) = implied(&tokens, &declarations) {
        return Some(text);
    }
    let own = name.strip_prefix("-webkit-").unwrap_or(name);
    let axis = matches!(own, "background-position-x" | "background-position-y");
    if axis || is_position_property(own) {
        return layers::positions(&tokens, axis);
    }
    let is_list = ["margin", "padding", "inset", "gap", "border-radius", "border-width"].contains(&name)
        || name.starts_with("scroll-margin")
        || name.starts_with("scroll-padding")
        || corners::side_radii(name).is_some();
    if takes_length(name)
        && (tokens.len() == 1 || is_list)
        && !tokens.iter().any(|t| matches!(t, Token::Function(_)))
    {
        let mut lengths = tokens.clone();
        for token in lengths.iter_mut().filter(|t| **t == Token::Number(0.0)) {
            *token = Token::Dimension(0.0, "px".to_owned());
        }
        // Properties like `font-size-adjust` only take numbers.
        let mut read = Vec::new();
        if lengths != tokens {
            parse_property(name, Cursor::new(&lengths), false, &mut read);
        }
        if !read.is_empty() {
            tokens = lengths;
        }
    }
    let text = write_tokens(&tokens);
    if own.contains("rule-inset")
        && let Some(values) = parts::inset_parts(own, &tokens)
    {
        return Some(parts::join_insets(own, &values));
    }
    if matches!(own, "column-rule" | "row-rule" | "rule") && !WIDE_KEYWORDS.contains(&text.as_str()) {
        return parts::rules(&text, None).or(Some(text));
    }
    match own {
        "grid-template-rows" | "grid-template-columns" | "grid-auto-rows" | "grid-auto-columns" => {
            return Some(grids::tracks(&tokens));
        }
        "grid-template" | "grid" if !WIDE_KEYWORDS.iter().any(|word| text.eq_ignore_ascii_case(word)) => {
            let parts = grids::split(&tokens);
            return Some(parts.and_then(|parts| grids::all(&parts)).unwrap_or(text));
        }
        "flex" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            return Some(flexes::split(&text).map_or(text, |parts| parts.join(" ")));
        }
        "flex-wrap" if !WIDE_KEYWORDS.contains(&text.as_str()) => return Some(flexes::wrap(&text)),
        "flex-flow" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            return Some(flexes::flow(flexes::split_flow(&text)));
        }
        "text-emphasis" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            let [mark, color] = emphasis_parts(Cursor::new(&tokens))?;
            return Some(match (mark.as_str(), color.as_str()) {
                (_, "currentcolor") => mark,
                ("none", _) => color,
                _ => format!("{mark} {color}"),
            });
        }
        "text-decoration" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            return Some(decoration_parts(&text).map_or(text, |parts| decoration_text(&parts)));
        }
        "text-decoration-line" => return Some(decoration_lines(&text)),
        "color-scheme" => {
            if let Some(Declaration { value: Value::ColorScheme(scheme), .. }) = declarations.first() {
                return Some(scheme.text().to_owned());
            }
        }
        "text-underline-position" => {
            let mut words = parts::words(&text);
            words.sort_by_key(|word| matches!(*word, "left" | "right"));
            return Some(words.join(" "));
        }
        "box-shadow" | "text-shadow" => return Some(shadow_text(&tokens)),
        "shape-outside" | "list-style-image"
            if matches!(declarations.first(), Some(Declaration { value: Value::FlowPicture(_), .. })) =>
        {
            return Some(layers::longhand("mask-image", &text).unwrap_or(text));
        }
        "offset-rotate" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            let mut words = parts::words(&text);
            words.sort_by_key(|word| !matches!(*word, "auto" | "reverse"));
            return Some(words.join(" "));
        }
        "offset" => {
            return Some(parts::offset(&text).map_or(text, |values| parts::join_offset(&values)));
        }
        "clip-path" | "shape-outside" | "offset-path" | "object-view-box" => {
            shapes::with_units(&mut tokens);
            let usual = if own == "shape-outside" { "margin-box" } else { "border-box" };
            return Some(shapes::specified(&tokens, usual));
        }
        "border-radius" => return Some(parts::order_corners(&text)),
        _ if corners::side_radii(own).is_some() => {
            return Some(parts::side_corners(&text).map_or(text, parts::join_side_corners));
        }
        "max-lines" => {
            if let Some(&Value::MaxLines(lines, fits)) = declarations.first().map(|d| &d.value) {
                return Some(LineClamp { lines, fits, ..LineClamp::default() }.lines_text());
            }
        }
        "line-clamp" => {
            if let [lines, ellipsis, mode] = &declarations[..]
                && let Value::MaxLines(lines, fits) = lines.value
                && let Value::BlockEllipsis(ellipsis) = &ellipsis.value
                && let Value::Continue(mode) = mode.value
            {
                let clamp = LineClamp { lines, fits, ellipsis: ellipsis.clone(), mode };
                return Some(clamp.text(name != own));
            }
        }
        "translate" | "rotate" | "scale" | "transform-origin" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            return Some(transforms::specified(own, &text));
        }
        "scroll-snap-type" => {
            return Some(text.strip_suffix(" proximity").map_or_else(|| text.clone(), str::to_owned));
        }
        "overflow" | "scroll-snap-align" if !has_references => {
            if let [first, second] = parts::words(&text)[..]
                && first == second
            {
                return Some(first.to_owned());
            }
        }
        "contain" if !matches!(text.as_str(), "strict" | "content") => {
            if let Some(Value::Contain(contain)) = declarations.first().map(|d| &d.value) {
                return Some(contain.words());
            }
        }
        "contain-intrinsic-size" if !WIDE_KEYWORDS.contains(&text.as_str()) => {
            let words = parts::words(&text);
            let first = if words[0] == "auto" { 2 } else { 1 };
            if first < words.len() {
                return Some(contain::join_sizes(&words[..first].join(" "), &words[first..].join(" ")));
            }
        }
        "scrollbar-gutter" if text == "both-edges stable" => return Some("stable both-edges".to_owned()),
        "overflow-clip-margin"
            if matches!(declarations.first(), Some(Declaration { value: Value::ClipMargin(_), .. })) =>
        {
            let Some(Value::ClipMargin(margin)) = declarations.first().map(|d| &d.value) else {
                return None;
            };
            let words = parts::words(&text);
            let by = words.into_iter().find(|word| !word.to_ascii_lowercase().ends_with("-box"));
            return Some(clip_margin(
                margin.area,
                by.filter(|by| !matches!(*by, "0" | "0px")).map(str::to_owned),
            ));
        }
        "text-indent" if matches!(declarations.first().map(|d| &d.value), Some(Value::TextIndent(_))) => {
            let mut words = parts::words(&text);
            words.sort_by_key(|word| match *word {
                "hanging" => 1,
                "each-line" => 2,
                _ => 0,
            });
            if let Some(zero) = words.first_mut().filter(|word| **word == "0") {
                *zero = "0px";
            }
            return Some(words.join(" "));
        }
        "position-area" => return Some(anchor::area_text(&text).unwrap_or(text)),
        "position-try" | "position-try-fallbacks" | "position-try-order" | "position-visibility" => {
            return Some(position_try::specified(own, &text).unwrap_or(text));
        }
        _ if own.starts_with("border-image") => return Some(border_image::specified(own, &text)),
        "filter" | "backdrop-filter" => return Some(filters::specified(&tokens)),
        "font-language-override" => {
            if let [Token::String(tag)] = &tokens[..] {
                return Some(quoted(tag.trim_end_matches(' ')));
            }
        }
        "container" => {
            let parts: Vec<&str> = text.split('/').map(str::trim).collect();
            return Some(match parts[..] {
                [name, kind] if !kind.eq_ignore_ascii_case("normal") => format!("{name} / {kind}"),
                _ => parts[0].to_owned(),
            });
        }
        "stroke-dasharray" => {
            let mut words = layers::pieces(&text);
            words.retain(|word| word != ",");
            return Some(words.join(", "));
        }
        "d" => {
            if let Some(Value::Svg(SvgValue::Path { data, .. })) = declarations.first().map(|d| &d.value) {
                return Some(format!("path({})", quoted(data)));
            }
        }
        _ => {}
    }
    if motion::has(own) {
        return Some(motion::specified(own, text, &declarations));
    }
    let text = layers::longhand(name, &text).unwrap_or(text);
    match declarations.iter().map(|declaration| &declaration.value).collect::<Vec<_>>()[..] {
        [Value::TextBoxTrim(trims), Value::TextBoxEdge(edges)] => {
            return Some(inline::text_box(*trims, *edges));
        }
        [Value::InitialLetter(Some(_))] => {
            // The number comes first.
            if let [word @ ("drop" | "raise"), size] = parts::words(&text)[..] {
                return Some(format!("{size} {word}"));
            }
        }
        [Value::TextBoxEdge(edges)] => return Some(inline::edges(*edges)),
        [Value::MarginTrim(trims)] => return Some(inline::margin_trim(*trims).to_owned()),
        [Value::Spacing(_)] if name == "text-decoration-inset" => {
            let with_unit = |word: &str| if word == "0" { "0px" } else { word }.to_owned();
            if let [first, second] = parts::words(&text)[..] {
                return Some(two(with_unit(first), with_unit(second)));
            }
        }
        [Value::FontSizeAdjust(_)] => {
            let short = text.strip_prefix("ex-height ").map(str::to_owned);
            return Some(short.unwrap_or(text));
        }
        _ if name == "vertical-align" => {
            let [source, line, shift] = inline::vertical_align_parts(&parts::words(&text));
            return Some(inline::vertical_align(source, line, shift));
        }
        _ => {}
    }
    if parts::is_line(name) || name == "outline" {
        return Some(parts::order_line(&text));
    }
    if let Some(sides) = parts::side_names(name) {
        let words = parts::words(&text);
        if words.len() == sides.len() {
            return Some(join_sides(words.into_iter().map(str::to_owned).collect()));
        }
        // Three values are only needed if the first and the last are not the same.
        if let [top, side, bottom] = words[..] {
            return Some(join_sides([top, side, bottom, side].map(str::to_owned).to_vec()));
        }
        if let [first, second] = words[..] {
            return Some(two(first.to_owned(), second.to_owned()));
        }
    }
    Some(text)
}

/// `first baseline` is the same as `baseline`, and one value does for both
/// directions if they are the same.
fn simplify_alignment(name: &str, tokens: &mut Vec<Token>) {
    if !["align-", "justify-", "place-"].iter().any(|start| name.starts_with(start)) {
        return;
    }
    if name.starts_with("place-")
        && let Some(targets) = longhands(name)
        && let Some((length, [first, second])) = placed(Cursor::new(tokens), &targets)
        && first == second
    {
        tokens.truncate(length);
    }
    while let Some(at) = tokens.iter().position(|t| matches!(t, Token::Ident(word) if word == "first")) {
        tokens.drain(at..(at + 2).min(tokens.len()));
    }
    // `legacy` comes before its side.
    if let [.., side @ Token::Ident(_), Token::Whitespace, last @ Token::Ident(_)] = &mut tokens[..]
        && matches!(name, "justify-items" | "place-items")
        && matches!(last, Token::Ident(word) if word == "legacy")
        && (name == "justify-items"
            || matches!(side, Token::Ident(word) if word == "left" || word == "right"))
    {
        std::mem::swap(side, last);
    }
}

/// Ends the blocks that the end of a style sheet left open.
pub(crate) fn close(tokens: &mut Vec<Token>) {
    let mut open = Vec::new();
    for token in &*tokens {
        match token {
            Token::Function(_) | Token::OpenParen => open.push(Token::CloseParen),
            Token::OpenSquare => open.push(Token::CloseSquare),
            Token::OpenCurly => open.push(Token::CloseCurly),
            token if open.last() == Some(token) => _ = open.pop(),
            _ => {}
        }
    }
    tokens.extend(open.into_iter().rev());
}

/// Whether a bare zero for a property is a length.
fn takes_length(name: &str) -> bool {
    let is_number = name.contains("grow")
        || name.starts_with("border-image")
        || name.contains("shrink")
        || matches!(
            name,
            "flex"
                | "order"
                | "reading-order"
                | "z-index"
                | "zoom"
                | "line-height"
                | "scale"
                | "tab-size"
                | "orphans"
                | "flex-line-count"
                | "widows"
                | "column-count"
                | "math-depth"
                | "shape-image-threshold"
        )
        || name.ends_with("opacity")
        || matches!(name, "stroke-width" | "stroke-dasharray" | "stroke-dashoffset" | "stroke-miterlimit");
    !is_number
}

/// Whether there is a property of this name.
pub fn is_property(name: &str) -> bool {
    let mut declarations = Vec::new();
    parse_property(name, Cursor::new(&[Token::Ident("inherit".to_owned())]), false, &mut declarations);
    !declarations.is_empty()
}

/// Properties for which a single list item can be a CSS `<position>`.
pub fn is_position_property(name: &str) -> bool {
    matches!(
        name,
        "background-position"
            | "mask-position"
            | "object-position"
            | "offset-anchor"
            | "offset-position"
            | "perspective-origin"
    )
}

fn write_ident(name: &str, out: &mut String) {
    for (index, c) in name.chars().enumerate() {
        let is_name = c.is_ascii_alphabetic() || c == '_' || c == '-' || !c.is_ascii();
        if is_name || (c.is_ascii_digit() && index > 0) {
            out.push(c);
        } else if c.is_ascii_digit() || c.is_ascii_control() {
            _ = write!(out, "\\{:x} ", u32::from(c));
        } else {
            _ = write!(out, "\\{c}");
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => _ = write!(out, "\\{c}"),
            c if c.is_ascii_control() => _ = write!(out, "\\{:x} ", u32::from(c)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub(crate) fn write_tokens(tokens: &[Token]) -> String {
    write_all(tokens, false)
}

/// Keeps white space as it is around commas and in parentheses if `exact`.
fn write_all(tokens: &[Token], exact: bool) -> String {
    let mut out = String::new();
    for token in tokens {
        match token {
            Token::Ident(name) => write_ident(name, &mut out),
            Token::Function(name) => _ = write!(out, "{}(", function_name(name)),
            Token::AtKeyword(name) => {
                out.push('@');
                write_ident(name, &mut out);
            }
            Token::Hash(name, _) => _ = write!(out, "#{name}"),
            Token::String(text) => write_string(text, &mut out),
            Token::Url(address) => {
                out.push_str("url(");
                write_string(address, &mut out);
                out.push(')');
            }
            Token::BadString | Token::BadUrl | Token::HtmlComment => {}
            Token::Number(n) => out.push_str(&number(*n)),
            Token::Percentage(n) => _ = write!(out, "{}%", number(*n)),
            Token::Dimension(n, unit) => _ = write!(out, "{}{unit}", number(*n)),
            Token::UnicodeRange(first, last) => _ = write!(out, "U+{first:X}-{last:X}"),
            Token::Whitespace => out.push(' '),
            Token::Colon => out.push(':'),
            Token::Semicolon => out.push(';'),
            Token::Comma if exact => out.push(','),
            Token::CloseParen if exact => out.push(')'),
            Token::Comma => {
                out.truncate(out.trim_end().len());
                out.push_str(", ");
            }
            Token::OpenParen => out.push('('),
            Token::CloseParen => {
                out.truncate(out.trim_end().len());
                out.push(')');
            }
            Token::OpenSquare => out.push('['),
            Token::CloseSquare => out.push(']'),
            Token::OpenCurly => out.push('{'),
            Token::CloseCurly => out.push('}'),
            Token::Delim(c) => out.push(*c),
        }
        while !exact && (out.ends_with("  ") || out.ends_with("( ")) {
            out.pop();
        }
    }
    out.trim().to_owned()
}

/// At most six digits after the point, and no more than needed.
pub(crate) fn number(n: f32) -> String {
    // Most are whole, and writing all digits of the others takes long.
    if n.fract() == 0.0 && n.abs() < 1e6 {
        return (n as i32).to_string();
    }
    let text = format!("{:.6}", f64::from(n));
    // What was written with few digits is shown with few digits.
    let short = n.to_string();
    let text = if short.len() < text.len() && !short.contains('e') { short } else { text };
    if !text.contains('.') {
        return text;
    }
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if matches!(text, "-0" | "") { "0".to_owned() } else { text.to_owned() }
}

pub fn color_text(Color { r, g, b, a }: Color) -> String {
    if a == 255 {
        return format!("rgb({r}, {g}, {b})");
    }
    // Two digits if they are enough to tell which alpha this is.
    let exact = f32::from(a) / 255.0;
    let short = (exact * 100.0).round() / 100.0;
    let alpha =
        if (short * 255.0).round() == f32::from(a) { short } else { (exact * 1000.0).round() / 1000.0 };
    format!("rgba({r}, {g}, {b}, {})", number(alpha))
}

impl crate::color_space::AnyColor {
    /// The color as a function of its own space:
    /// <https://drafts.csswg.org/css-color/#serializing-color-function-values>
    pub fn function_text(self) -> String {
        use crate::color_space::Space;
        let color =
            if matches!(self.space, Space::Hsl | Space::Hwb) { self.convert(Space::Srgb) } else { self };
        let part = |value: f64| if value.is_nan() { "none".to_owned() } else { number(value as f32) };
        let [a, b, c] = color.values.map(part);
        let alpha = if color.alpha == 1.0 { String::new() } else { format!(" / {}", part(color.alpha)) };
        let name = color.space.name();
        if matches!(color.space, Space::Lab | Space::Lch | Space::Oklab | Space::Oklch) {
            return format!("{name}({a} {b} {c}{alpha})");
        }
        format!("color({name} {a} {b} {c}{alpha})")
    }
}

fn px(n: f32) -> String {
    format!("{}px", number(n))
}

/// The name of a function as scripts see it. Tokens have those that are not from
/// pages in lower case.
fn function_name(name: &str) -> &str {
    const AXES: [&str; 11] = [
        "rotateX",
        "rotateY",
        "rotateZ",
        "scaleX",
        "scaleY",
        "scaleZ",
        "skewX",
        "skewY",
        "translateX",
        "translateY",
        "translateZ",
    ];
    if !name.ends_with(['x', 'y', 'z']) {
        return name;
    }
    AXES.into_iter().find(|known| known.eq_ignore_ascii_case(name)).unwrap_or(name)
}

/// Only what is needed of an `overflow-clip-margin`.
fn clip_margin(area: BoxArea, by: Option<String>) -> String {
    let area = match area {
        BoxArea::Border => "border-box",
        BoxArea::Content => "content-box",
        _ => return by.unwrap_or_else(|| "0px".to_owned()),
    };
    by.map_or_else(|| area.to_owned(), |by| format!("{area} {by}"))
}

/// A length in a computed value.
pub(crate) fn length_text(value: &LengthPercentage) -> String {
    length(value)
}

/// The same for one that can have more in it than a sum.
pub(crate) fn length_percentage_text(value: &LengthPercentage) -> String {
    sums::coordinates([[value]]).unwrap_or_else(|| length(value))
}

/// A length as it was written, with math in as few terms as possible.
pub(crate) fn write_calculated(tokens: &[Token]) -> String {
    write_tokens(&calculation::simplify(tokens))
}

impl crate::HighlightPaint {
    /// The shadows of highlighted text in an element whose text has this color.
    pub fn shadow_text(&self, own: Color) -> String {
        shadows(self.shadows.as_deref(), self.ink.unwrap_or(own), true)
    }

    /// A computed value of the lines that a highlight adds.
    pub fn line_text(&self, name: &str) -> Option<String> {
        let own = match name {
            "text-underline-offset" => {
                let own = self.underline_offset.as_ref().and_then(Option::as_ref);
                return Some(own.map_or_else(|| "auto".to_owned(), shapes::length));
            }
            "text-decoration-thickness" => match self.decoration.as_ref().map(|own| &own.thickness) {
                Some(Thickness::Length(thickness)) => Some(thickness),
                Some(Thickness::FromFont) => return Some("from-font".to_owned()),
                _ => None,
            },
            _ => return None,
        };
        Some(own.map_or_else(|| "auto".to_owned(), length))
    }
}

fn length(length: &LengthPercentage) -> String {
    match length {
        LengthPercentage::Px(n) => px(*n),
        LengthPercentage::Percent(n) => format!("{}%", number(*n)),
        // Sums of a length and a percentage, which is what most of these are.
        LengthPercentage::Calc(_) => {
            let fixed = length.resolve(0.0);
            let percent = length.resolve(100.0) - fixed;
            let sign = if fixed < 0.0 { '-' } else { '+' };
            format!("calc({}% {sign} {})", number(percent), px(fixed.abs()))
        }
    }
}

fn size(value: &Size, auto: &str) -> String {
    match value {
        Size::Interpolated(mix) => {
            let (basis, fixed, share) = &**mix;
            format!(
                "calc-size({}, size * {} + {} * {})",
                size(basis, auto),
                1.0 - share,
                size(fixed, auto),
                share
            )
        }
        Size::Auto => auto.to_owned(),
        Size::MinContent => "min-content".to_owned(),
        Size::MaxContent => "max-content".to_owned(),
        Size::FitContent => "fit-content".to_owned(),
        Size::Content => "content".to_owned(),
        Size::FitContentLimit(limit) => format!("fit-content({})", length(limit)),
        Size::AutoAtLeast(least) => format!("calc-size(auto, max(size, {}))", px(*least)),
        Size::Stretch => "stretch".to_owned(),
        Size::Fixed(fixed) => length(fixed),
    }
}

/// A size that cannot be negative, whatever `calc()` makes of it.
fn limit(value: &Size, auto: &str) -> String {
    match value {
        Size::Fixed(LengthPercentage::Px(n)) if *n < 0.0 => px(0.0),
        value => size(value, auto),
    }
}

fn list<T>(items: impl IntoIterator<Item = T>, write: impl Fn(T) -> String) -> String {
    let items: Vec<String> = items.into_iter().map(write).collect();
    if items.is_empty() { "none".to_owned() } else { items.join(", ") }
}

pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::new();
    write_string(text, &mut out);
    out
}

/// Writes every option of an `image-set()` in one way: an address, how many
/// pixels it has, and its type.
fn image_sets(tokens: &[Token]) -> Vec<Token> {
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::with_capacity(tokens.len());
    while let Some(token) = cursor.next() {
        if !is_image_set(token) {
            out.push(token.clone());
            continue;
        }
        out.push(Token::Function("image-set".to_owned()));
        for (index, mut option) in cursor.block(&Token::CloseParen).split_commas().into_iter().enumerate() {
            if index > 0 {
                out.push(Token::Comma);
            }
            let [mut own, mut kind] = [Vec::new(), Vec::new()];
            let mut count = 0;
            while let Some(token) = option.next() {
                if *token == Token::Whitespace {
                    continue;
                }
                let is_kind = matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("type"));
                let part = if is_kind { &mut kind } else { &mut own };
                count += usize::from(!is_kind);
                part.push(Token::Whitespace);
                match token {
                    Token::String(address) => part.push(Token::Url(address.clone())),
                    token => part.push(token.clone()),
                }
                if let Token::Function(_) = token {
                    part.extend_from_slice(option.block(&Token::CloseParen).tokens());
                    part.push(Token::CloseParen);
                }
            }
            if count == 1 {
                own.extend([Token::Whitespace, Token::Dimension(1.0, "x".to_owned())]);
            }
            out.extend(own.into_iter().skip(1).chain(kind));
        }
        out.push(Token::CloseParen);
    }
    out
}

/// An address in a computed value.
fn url_text(address: &str) -> String {
    let (address, own) = link::written(address);
    format!("url({}{own})", quoted(address))
}

/// The `display` of a part of ruby.
fn role_name(role: Role, is_block: bool) -> Option<&'static str> {
    if role == Role::Ruby && is_block { Some("block ruby") } else { role.name() }
}

fn display(display: Display) -> &'static str {
    match display {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::InlineBlock => "inline-block",
        Display::FlowRoot => "flow-root",
        Display::ListItem => "list-item",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Grid => "grid",
        Display::InlineGrid => "inline-grid",
        Display::GridLanes => "grid-lanes",
        Display::InlineGridLanes => "inline-grid-lanes",
        Display::InlineGridLanesPair => "inline grid-lanes",
        Display::Table => "table",
        Display::InlineTable => "inline-table",
        Display::RowGroup => "table-row-group",
        Display::HeaderGroup => "table-header-group",
        Display::FooterGroup => "table-footer-group",
        Display::Row => "table-row",
        Display::Cell => "table-cell",
        Display::ColumnGroup => "table-column-group",
        Display::Column => "table-column",
        Display::Caption => "table-caption",
        Display::Contents => "contents",
        Display::Math => "block math",
        Display::InlineMath => "math",
    }
}

fn overflow(overflow: Overflow) -> &'static str {
    match overflow {
        Overflow::Visible => "visible",
        Overflow::Clip => "clip",
        Overflow::Hidden => "hidden",
        Overflow::Auto => "auto",
        Overflow::Scroll => "scroll",
    }
}

fn border_style(style: BorderStyle) -> &'static str {
    match style {
        BorderStyle::None => "none",
        BorderStyle::Hidden => "hidden",
        BorderStyle::Solid => "solid",
        BorderStyle::Dashed => "dashed",
        BorderStyle::Dotted => "dotted",
        BorderStyle::Double => "double",
        BorderStyle::Groove => "groove",
        BorderStyle::Ridge => "ridge",
        BorderStyle::Inset => "inset",
        BorderStyle::Outset => "outset",
    }
}

fn text_align(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Start => "start",
        TextAlign::Center => "center",
        TextAlign::End => "end",
        TextAlign::Left => "left",
        TextAlign::Right => "right",
        TextAlign::Justify => "justify",
        TextAlign::JustifyAll => "justify-all",
        TextAlign::BlocksLeft => "-webkit-left",
        TextAlign::BlocksCenter => "-webkit-center",
        TextAlign::BlocksRight => "-webkit-right",
    }
}

fn family(family: &FontFamily) -> String {
    match family {
        FontFamily::Named(name) if font::needs_quotes(name) => quoted(name),
        FontFamily::Named(name) => name.clone(),
        FontFamily::Serif => "serif".to_owned(),
        FontFamily::SansSerif => "sans-serif".to_owned(),
        FontFamily::Monospace => "monospace".to_owned(),
        FontFamily::Cursive => "cursive".to_owned(),
        FontFamily::Fantasy => "fantasy".to_owned(),
        FontFamily::Math => "math".to_owned(),
        FontFamily::SystemUi => "system-ui".to_owned(),
        FontFamily::UiSerif => "ui-serif".to_owned(),
        FontFamily::UiSansSerif => "ui-sans-serif".to_owned(),
        FontFamily::UiMonospace => "ui-monospace".to_owned(),
        FontFamily::UiRounded => "ui-rounded".to_owned(),
    }
}

fn image(image: &Image<LengthPercentage>) -> String {
    match image {
        Image::None => "none".to_owned(),
        Image::Url(address) => url_text(address),
        Image::Gradient(gradient) => gradients::text(gradient),
        Image::Set(set) => image_set(set),
    }
}

fn image_set(set: &ImageSet<LengthPercentage>) -> String {
    let options = list(&set.options, |option| {
        let kind = option.kind.as_ref().map(|kind| format!(" type({})", quoted(kind)));
        format!("{} {}dppx{}", image(&option.image), number(option.density), kind.unwrap_or_default())
    });
    format!("image-set({options})")
}

fn shadows(shadows: Option<&[Shadow]>, own: Color, is_text: bool) -> String {
    list(shadows.unwrap_or_default(), |s| {
        let mut out = format!(
            "{} {} {} {}",
            s.exact.and_then(|color| color.text()).unwrap_or_else(|| color_text(s.color.unwrap_or(own))),
            px(s.offset[0]),
            px(s.offset[1]),
            px(s.blur)
        );
        if !is_text {
            _ = write!(out, " {}{}", px(s.spread), if s.inset { " inset" } else { "" });
        }
        out
    })
}

fn grid_line(line: &GridLine) -> String {
    let ident = |name: &str| {
        let mut text = String::new();
        write_ident(name, &mut text);
        text
    };
    let named = |n: i32, name: &Option<std::rc::Rc<str>>| match name {
        Some(name) => format!("{n} {}", ident(name)),
        None => n.to_string(),
    };
    match line {
        GridLine::Auto => "auto".to_owned(),
        GridLine::Name(name) => ident(name),
        GridLine::Line(n, name) => named(*n, name),
        GridLine::Span(1, Some(name)) => format!("span {}", ident(name)),
        GridLine::Span(n, name) => format!("span {}", named(i32::from(*n), name)),
    }
}

/// An omitted end copies a bare name, but defaults to auto for a numbered
/// line or a span. The column start in grid-area defaults from the row start.
fn placement(lines: &[&GridLine]) -> String {
    let mut count = lines.len();
    while count > 1 {
        let source = lines[count.saturating_sub(3)];
        let default = if matches!(source, GridLine::Name(_)) { source } else { &GridLine::Auto };
        if lines[count - 1] != default {
            break;
        }
        count -= 1;
    }
    lines[..count].iter().map(|line| grid_line(line)).collect::<Vec<_>>().join(" / ")
}

/// One value if all sides are the same, and so on.
fn four([top, right, bottom, left]: [String; 4]) -> String {
    if left != right {
        format!("{top} {right} {bottom} {left}")
    } else if top != bottom {
        format!("{top} {right} {bottom}")
    } else if top != right {
        format!("{top} {right}")
    } else {
        top
    }
}

fn break_text(at: Break) -> String {
    BREAKS.iter().find(|(_, value)| *value == at).map(|(name, _)| (*name).to_owned()).unwrap_or_default()
}

fn two(first: String, second: String) -> String {
    if first == second { first } else { format!("{first} {second}") }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

impl ComputedStyle {
    /// CSS Grid resolved values include implicit tracks and the names on
    /// either side of each repeat boundary, in source order.
    pub fn used_template(
        &self,
        rows: bool,
        sizes: &[f32],
        before: usize,
        repeats: usize,
        inherited: bool,
    ) -> String {
        if sizes.is_empty() {
            return "none".into();
        }
        let template = if rows { &self.grid.rows } else { &self.grid.columns };
        if let Some(lines) = &template.subgrid {
            if !inherited {
                return "none".into();
            }
            let mut text = String::from("subgrid");
            let names = lines.lines(sizes.len() + 1);
            for line in 0..=sizes.len() {
                text.push_str(" [");
                for (j, name) in names.get(&line).into_iter().flatten().enumerate() {
                    if j > 0 {
                        text.push(' ');
                    }
                    write_ident(name, &mut text);
                }
                text.push(']');
            }
            return text;
        }
        let mut text = String::new();
        let mut sizes = sizes.iter();
        for size in sizes.by_ref().take(before) {
            text.push_str(&px(*size / self.scale));
            text.push(' ');
        }
        let mut named = false;
        let mut section = |section: &crate::grid::Section<LengthPercentage>| {
            for (i, line) in section.names.iter().enumerate() {
                if i > 0 {
                    let Some(size) = sizes.next() else { break };
                    if named {
                        text.push_str("] ");
                        named = false;
                    }
                    text.push_str(&px(*size / self.scale));
                    text.push(' ');
                }
                for name in line {
                    text.push(if named { ' ' } else { '[' });
                    write_ident(name, &mut text);
                    named = true;
                }
            }
        };
        for run in template.before.runs() {
            (0..run.times).for_each(|_| section(&run.section));
        }
        if let Some(repeated) = &template.repeated {
            (0..repeats).for_each(|_| section(&repeated.section));
        }
        for run in template.after.runs() {
            (0..run.times).for_each(|_| section(&run.section));
        }
        if named {
            text.push_str("] ");
        }
        for size in sizes {
            text.push_str(&px(*size / self.scale));
            text.push(' ');
        }
        text.pop();
        text
    }

    /// The names of all custom properties.
    pub fn custom_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.custom.all().keys().map(|name| name.to_string()).collect();
        names.sort();
        names
    }

    /// How many times as large as its box something can be on the way to or from
    /// the value of a property here. `None` if it may be somewhere else.
    pub fn largest(&self, property: Longhand) -> Option<f32> {
        let of = |one: fn(&TransformStyle) -> &[Transform<LengthPercentage>]| {
            self.transform.as_deref().map_or(Some(1.0), |style| largest(one(style)))
        };
        match property {
            Longhand::Transform => of(|style| &style.list),
            Longhand::Rotate => of(|style| style.rotate.as_slice()),
            Longhand::Scale => of(|style| style.scale.as_slice()),
            _ => is_only_a_look(property).then_some(1.0),
        }
    }

    /// The value of `transform` in a box of this size.
    pub fn transform_text(&self, size: [f32; 2]) -> String {
        match &self.transform {
            Some(transform) if !transform.list.is_empty() => transforms::matrix(&transform.list_matrix(size)),
            _ => "none".to_owned(),
        }
    }

    /// The value of `font`, or nothing if that cannot say all of it:
    /// <https://drafts.csswg.org/css-fonts-4/#font-prop>
    fn font_shorthand(&self) -> String {
        const WIDTHS: [(f32, &str); 9] = [
            (50.0, "ultra-condensed"),
            (62.5, "extra-condensed"),
            (75.0, "condensed"),
            (87.5, "semi-condensed"),
            (100.0, "normal"),
            (112.5, "semi-expanded"),
            (125.0, "expanded"),
            (150.0, "extra-expanded"),
            (200.0, "ultra-expanded"),
        ];
        const RESET: [(&str, &str); 10] = [
            ("font-variant-ligatures", "normal"),
            ("font-variant-alternates", "normal"),
            ("font-variant-numeric", "normal"),
            ("font-variant-east-asian", "normal"),
            ("font-variant-position", "normal"),
            ("font-size-adjust", "none"),
            ("font-kerning", "auto"),
            ("font-optical-sizing", "auto"),
            ("font-feature-settings", "normal"),
            ("font-variation-settings", "normal"),
        ];
        let text = |name: &str| self.value_text(name).unwrap_or_default();
        let width = WIDTHS.iter().find(|(width, _)| *width == self.font_stretch).map(|(_, name)| *name);
        let caps = text("font-variant-caps");
        let (Some(width), "normal" | "small-caps") = (width, &*caps) else { return String::new() };
        if RESET.iter().any(|(name, value)| text(name) != *value) {
            return String::new();
        }
        let weight = if self.font_weight == 400.0 { "normal".to_owned() } else { number(self.font_weight) };
        let mut all = String::new();
        for part in [&*text("font-style"), &caps, &weight, width] {
            if part != "normal" {
                all = all + part + " ";
            }
        }
        all += &px(self.font_size);
        if self.line_height != LineHeight::Normal {
            all = all + " / " + &text("line-height");
        }
        all + " " + &text("font-family")
    }

    fn declared_clamp(&self) -> LineClamp {
        self.declared_clamp.as_deref().cloned().unwrap_or_default()
    }

    /// The computed value of a property as text. Where the used value counts,
    /// layout has to tell. `None` for properties that do not exist.
    pub fn value_text(&self, name: &str) -> Option<String> {
        if name.starts_with("--") {
            let tokens = self.custom.get(name)?;
            let syntax = self.custom.registered(name).map(|registered| &registered.syntax);
            let resolved = syntax.and_then(|syntax| resolved(syntax, tokens, self.color));
            return Some(write_tokens(resolved.as_deref().unwrap_or(tokens)));
        }
        if let Some(value) = self.sided(name) {
            return Some(value);
        }
        let word = str::to_owned;
        let on = |is_on: bool, yes: &str, no: &str| (if is_on { yes } else { no }).to_owned();
        let (text, flex, grid, table) = (&self.text, self.declared_flex(), &self.grid, &self.table);
        Some(match name {
            "display" if self.is_old_box() => {
                on(self.display == Display::InlineFlex, "-webkit-inline-box", "-webkit-box")
            }
            "display" => {
                let role = role_name(self.role, self.display == Display::Block);
                word(
                    role.filter(|_| !matches!(self.display, Display::None | Display::Contents))
                        .unwrap_or_else(|| display(self.display)),
                )
            }
            "clip-path" => self
                .clip_path
                .as_ref()
                .map_or_else(|| word("none"), |clip| shapes::text(clip, ShapeBox::Border)),
            "shape-outside" => {
                if let Some(picture) = self.shape.as_ref().and_then(|shape| shape.picture.as_ref()) {
                    return Some(image(picture));
                }
                let shape = self.shape.as_ref().and_then(|shape| shape.shape.as_ref());
                shape.map_or_else(|| word("none"), |shape| shapes::text(shape, ShapeBox::Margin))
            }
            "shape-margin" => {
                self.shape.as_ref().map_or_else(|| px(0.0), |shape| layers::positive(&shape.margin))
            }
            "shape-image-threshold" => number(self.shape.as_ref().map_or(0.0, |shape| shape.threshold)),
            "filter" | "-webkit-filter" => filters::computed(self.filters.as_deref(), self.color),
            "backdrop-filter" | "-webkit-backdrop-filter" => {
                filters::computed(self.backdrop_filters.as_deref(), self.color)
            }
            "color" => self.text_color_text(),
            "background-color" => self.made_color_text(Longhand::BackgroundColor),
            _ if let Some(part) = name.strip_prefix("background-") => {
                return layers::computed(&self.background, part);
            }
            _ if let Some(mask) = name.trim_start_matches("-webkit-").strip_prefix("mask")
                && mask != "-type" =>
            {
                let initial;
                let style = match &self.mask {
                    Some(mask) => mask,
                    None => {
                        initial = BackgroundStyle::mask();
                        &initial
                    }
                };
                return match mask.strip_prefix('-') {
                    Some(part) => layers::computed(style, part),
                    None => layers::computed_mask(style),
                };
            }
            _ if let own = name.trim_start_matches("-webkit-")
                && motion::has(own) =>
            {
                return motion::computed(&self.motion.as_deref().cloned().unwrap_or_default(), own);
            }
            "object-fit" => word(match self.object_fit {
                ObjectFit::Fill => "fill",
                ObjectFit::Contain => "contain",
                ObjectFit::Cover => "cover",
                ObjectFit::None => "none",
                ObjectFit::ScaleDown => "scale-down",
            }),
            _ if let own = name.trim_start_matches("-webkit-")
                && own.starts_with("border-image") =>
            {
                return border_image::computed(&self.border_image.clone().unwrap_or_default(), own);
            }
            _ if let Some((_, part)) = anchor::PROPERTIES.iter().find(|(own, _)| *own == name) => {
                return Some(self.anchor.clone().unwrap_or_default().text(*part));
            }
            "position-try" => {
                let anchor = self.anchor.clone().unwrap_or_default();
                let order = anchor.order.map(|_| anchor.text(anchor::AnchorPart::Order) + " ");
                return Some(order.unwrap_or_default() + &anchor.text(anchor::AnchorPart::Tries));
            }
            "object-position" => match &self.object_position {
                Some(at) => sums::coordinates([at.each_ref()])?,
                None => word("50% 50%"),
            },
            "object-view-box" => self
                .object_view_box
                .as_ref()
                .map_or_else(|| word("none"), |shape| shapes::text(shape, ShapeBox::Border)),
            "offset-anchor" | "offset-position" => {
                let origins = self.origins();
                let position = if name == "offset-anchor" { &origins.anchor } else { &origins.offset };
                match position {
                    OffsetPosition::Auto => word("auto"),
                    OffsetPosition::Normal => word("normal"),
                    OffsetPosition::At(at) => sums::coordinates([at.each_ref()])?,
                }
            }
            "offset-path" => self.route().map_or_else(|| word("none"), |(route, _)| shapes::route(route)),
            "offset-rotate" => shapes::facing(self.origins().facing),
            "offset" => {
                let values = route::PARTS.iter().map(|name| self.value_text(name));
                parts::join_offset(&values.collect::<Option<Vec<_>>>()?)
            }
            "offset-distance" => sums::coordinates([[&self.origins().distance]])?,
            "perspective-origin" => sums::coordinates([self.origins().perspective.each_ref()])?,
            "font-size" => px(self.font_size),
            "font-weight" => number(self.font_weight),
            "font-style" => match self.font_style {
                FontStyle::Normal => word("normal"),
                FontStyle::Italic => word("italic"),
                FontStyle::Oblique(None) => word("oblique"),
                style => format!("oblique {}deg", number(style.angle())),
            },
            "font-family" => list(self.font_family.iter(), family),
            "line-height" => match self.line_height {
                LineHeight::Normal => word("normal"),
                LineHeight::Number(n) => px(n * self.font_size),
                LineHeight::Px(n) => px(n),
            },
            "direction" => word(if self.rtl { "rtl" } else { "ltr" }),
            "writing-mode" => word(match self.writing {
                WritingMode::HorizontalTb => "horizontal-tb",
                WritingMode::VerticalRl => "vertical-rl",
                WritingMode::VerticalLr => "vertical-lr",
                WritingMode::SidewaysRl => "sideways-rl",
                WritingMode::SidewaysLr => "sideways-lr",
            }),
            "text-orientation" => word(match self.text.orientation {
                Orientation::Mixed => "mixed",
                Orientation::Upright => "upright",
                Orientation::Sideways => "sideways",
            }),
            "glyph-orientation-vertical" => word(match self.text.orientation {
                Orientation::Mixed => "auto",
                Orientation::Upright => "0deg",
                Orientation::Sideways => "90deg",
            }),
            "text-combine-upright" => match self.text.combines {
                Combine::None => word("none"),
                Combine::All => word("all"),
                Combine::Digits(most) => format!("digits {most}"),
            },
            "unicode-bidi" => word(match self.unicode_bidi {
                UnicodeBidi::Normal => "normal",
                UnicodeBidi::Embed => "embed",
                UnicodeBidi::Isolate => "isolate",
                UnicodeBidi::Override => "bidi-override",
                UnicodeBidi::IsolateOverride => "isolate-override",
                UnicodeBidi::Plaintext => "plaintext",
            }),
            "text-align" => word(text_align(self.text_align)),
            "text-align-last" => word(text.align_last.map_or("auto", text_align)),
            "text-decoration" => {
                let part = |name: &str| self.value_text(&format!("text-decoration-{name}"));
                let color = match self.decoration.as_ref().and_then(|own| own.color) {
                    Some(color) => color_text(color),
                    None => word("currentcolor"),
                };
                decoration_text(&[part("line")?, part("thickness")?, part("style")?, color])
            }
            "text-decoration-line" => {
                let own = self.decoration.as_ref().map(|own| own.lines).unwrap_or_default();
                let lines = [
                    (own.under, "underline"),
                    (own.over, "overline"),
                    (own.through, "line-through"),
                    (own.blink, "blink"),
                    (own.spelling, "spelling-error"),
                    (own.grammar, "grammar-error"),
                ];
                let set: Vec<&str> = lines.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
                if set.is_empty() { word("none") } else { set.join(" ") }
            }
            "text-decoration-style" => word(match self.decoration.as_ref().map(|own| own.style) {
                None | Some(LineStyle::Solid) => "solid",
                Some(LineStyle::Double) => "double",
                Some(LineStyle::Dotted) => "dotted",
                Some(LineStyle::Dashed) => "dashed",
                Some(LineStyle::Wavy) => "wavy",
            }),
            "text-decoration-color" => {
                color_text(self.decoration.as_ref().and_then(|own| own.color).unwrap_or(self.color))
            }
            "text-emphasis" => {
                let mark = emphasis_style(&text.emphasis_style);
                let color = color_text(text.emphasis_color.unwrap_or(self.color));
                format!("{mark} {color}")
            }
            "ruby-position" => word(text.ruby.get(ruby::Part::Position).name()),
            "ruby-align" => word(text.ruby.get(ruby::Part::Align).name()),
            "ruby-merge" => word(text.ruby.get(ruby::Part::Merge).name()),
            "ruby-overhang" => word(text.ruby.get(ruby::Part::Overhang).name()),
            "text-emphasis-style" => emphasis_style(&text.emphasis_style),
            "text-emphasis-color" => color_text(text.emphasis_color.unwrap_or(self.color)),
            "text-emphasis-position" => word(text.emphasis_position.name()),
            "vertical-align" => {
                let align = &self.vertical_align;
                let shift = inline::shift(&align.shift, length);
                inline::vertical_align(inline::source(align.source), inline::baseline(align.line), &shift)
            }
            "baseline-source" => word(inline::source(self.vertical_align.source)),
            "alignment-baseline" => word(inline::baseline(self.vertical_align.line)),
            "baseline-shift" => inline::shift(&self.vertical_align.shift, length),
            "initial-letter" => inline::initial_letter(self.initial_letter),
            "text-box" => inline::text_box(self.text_box_trim, self.text.box_edges),
            "text-box-trim" => word(inline::trim(self.text_box_trim)),
            "text-box-edge" => inline::edges(self.text.box_edges),
            "margin-trim" => word(inline::margin_trim(self.margin_trim)),
            "white-space" => {
                white_space_value(self.white_space.spaces, self.white_space.wraps, self.white_space_trim)
            }
            "white-space-collapse" => word(match self.white_space.spaces {
                Spaces::Collapse => "collapse",
                Spaces::Discard => "discard",
                Spaces::PreserveBreaks => "preserve-breaks",
                Spaces::Preserve => "preserve",
                Spaces::PreserveSpaces => "preserve-spaces",
                Spaces::BreakSpaces => "break-spaces",
            }),
            "white-space-trim" => {
                let words: Vec<&str> = self.white_space_trim.words().collect();
                if words.is_empty() { word("none") } else { words.join(" ") }
            }
            "text-wrap" => text_wrap_value(self.white_space.wraps, text.wrap_style),
            "text-wrap-mode" => on(self.white_space.wraps, "wrap", "nowrap"),
            "text-wrap-style" => word(text.wrap_style.name()),
            "letter-spacing" => match length(&text.letter_spacing) {
                zero if zero == "0px" => word("normal"),
                other => other,
            },
            "word-spacing" => length(&text.word_spacing),
            "text-transform" => {
                let case = text.transform.case.map(|case| match case {
                    Case::Upper => "uppercase",
                    Case::Lower => "lowercase",
                    Case::Capitalize => "capitalize",
                });
                let parts = [
                    case,
                    text.transform.full_width.then_some("full-width"),
                    text.transform.full_size_kana.then_some("full-size-kana"),
                    text.transform.is_math.then_some("math-auto"),
                ];
                let set: Vec<&str> = parts.into_iter().flatten().collect();
                if set.is_empty() { word("none") } else { set.join(" ") }
            }
            "math-style" => on(self.math.compact, "compact", "normal"),
            "math-shift" => on(self.math.cramped, "compact", "normal"),
            "math-depth" => self.math.depth.to_string(),
            "tab-size" => match text.tab_size {
                TabSize::Spaces(n) => number(n),
                TabSize::Px(n) => px(n),
            },
            "font-language-override" => {
                let language = self.font_options.as_ref().and_then(|options| options.language);
                let tag = language.map(|tag| String::from_utf8_lossy(&tag).trim_end().to_owned());
                tag.map_or_else(|| "normal".to_owned(), |tag| quoted(&tag))
            }
            "font-optical-sizing" => {
                let is_same = self.font_options.as_ref().is_some_and(|options| options.same_at_sizes);
                word(if is_same { "none" } else { "auto" })
            }
            "font-size-adjust" => match self.font_options.as_ref().and_then(|options| options.adjust) {
                Some((basis, size)) => format!("{}{}", basis.prefix(), number(f32::from_bits(size))),
                None => word("none"),
            },
            "-webkit-font-smoothing" => {
                word(match self.font_options.as_ref().map(|options| options.smoothing).unwrap_or_default() {
                    Smoothing::Auto => "auto",
                    Smoothing::None => "none",
                    Smoothing::Antialiased => "antialiased",
                    Smoothing::Subpixel => "subpixel-antialiased",
                })
            }
            "overflow-wrap" | "word-wrap" => word(match text.overflow_wrap {
                OverflowWrap::Normal => "normal",
                OverflowWrap::BreakWord => "break-word",
                OverflowWrap::Anywhere => "anywhere",
            }),
            "word-break" => word(match text.word_break {
                WordBreak::Normal => "normal",
                WordBreak::BreakAll => "break-all",
                WordBreak::KeepAll => "keep-all",
                WordBreak::Manual => "manual",
                WordBreak::BreakWord => "break-word",
            }),
            "line-break" => word(text.line_break.name()),
            "text-autospace" => text.autospace.text(),
            "hyphens" => word(text.hyphens.name()),
            "hyphenate-character" | "-webkit-hyphenate-character" => {
                text.hyphen.as_ref().map_or_else(|| word("auto"), |own| quoted(own))
            }
            "text-justify" => word(text.justifies.name()),
            "text-indent" => {
                let indent = &self.text_indent;
                let words = [(indent.hanging, " hanging"), (indent.each_line, " each-line")];
                let words = words.into_iter().filter(|(is_set, _)| *is_set).map(|(_, word)| word);
                std::iter::once(length(&indent.length).as_str()).chain(words).collect()
            }
            "text-shadow" => shadows(self.text_shadows.as_deref(), self.color, true),
            "link-parameters" => link::text(self.link_parameters.as_deref()),
            "text-overflow" => match &self.overflow_marker {
                Some(marker) => quoted(marker),
                None => on(self.wants_ellipsis, "ellipsis", "clip"),
            },
            "list-style" => ["position", "image", "type"]
                .map(|part| self.value_text(&format!("list-style-{part}")).unwrap_or_default())
                .join(" "),
            "list-style-type" => generated::list_style(&self.list_style),
            "list-style-position" => on(self.list_inside, "inside", "outside"),
            "list-style-image" => self.list_image.as_deref().map_or_else(|| word("none"), image),
            "border-collapse" => on(table.collapse, "collapse", "separate"),
            "border-spacing" => two(px(table.spacing[0]), px(table.spacing[1])),
            "caption-side" => on(table.caption_bottom, "bottom", "top"),
            "empty-cells" => on(table.hide_empty, "hide", "show"),
            "table-layout" => on(self.fixed_table, "fixed", "auto"),
            "visibility" if table.collapsed => word("collapse"),
            "visibility" => on(self.visible, "visible", "hidden"),
            "pointer-events" => word(self.pointer_events.name()),
            "touch-action" => word(self.touch_action),
            "resize" => word(self.resize),
            "interactivity" => word(if self.is_inert() { "inert" } else { "auto" }),
            "user-select" | "-webkit-user-select" => word(self.user_select.name()),
            "color-scheme" => self.color_scheme.text().to_owned(),
            "forced-color-adjust" => self.forced_color_adjust.to_owned(),
            "marker" => {
                let [start, middle, end] = SvgProperty::MARKERS.map(|marker| self.svg_text(marker));
                if start == middle && middle == end { start } else { String::new() }
            }
            "-webkit-text-stroke" => {
                let [width, color] = [SvgProperty::TextStrokeWidth, SvgProperty::TextStrokeColor]
                    .map(|part| self.svg_text(part));
                format!("{width} {color}")
            }
            _ if let Some(property) = SvgProperty::from_name(name) => self.svg_text(property),
            "appearance" => word(self.appearance_name),
            "field-sizing" => on(self.field_sizing_content, "content", "fixed"),
            "interpolate-size" => on(self.interpolate_size, "allow-keywords", "numeric-only"),
            "cursor" => {
                let mut out = String::new();
                for (picture, point) in self.cursor_pictures.iter().flat_map(|pictures| pictures.iter()) {
                    out += &image(picture);
                    if let Some([x, y]) = point {
                        _ = write!(out, " {} {}", number(*x), number(*y));
                    }
                    out += ", ";
                }
                out + self.cursor.name()
            }
            "overflow" => two(word(overflow(self.overflow_x)), word(overflow(self.overflow_y))),
            "overflow-clip-margin" => {
                let ClipMargin { area, by } = self.clip_margin;
                clip_margin(area, (by != 0.0).then(|| px(by)))
            }
            "max-lines" => self.declared_clamp().lines_text(),
            "block-ellipsis" => self.declared_clamp().ellipsis_text(),
            "continue" => word(self.declared_clamp().mode.name()),
            "line-clamp" | "-webkit-line-clamp" => self.declared_clamp().text(name != "line-clamp"),
            "overflow-x" => word(overflow(self.overflow_x)),
            "overflow-y" => word(overflow(self.overflow_y)),
            "overflow-inline" | "overflow-block" => {
                let is_down = (name == "overflow-block") != self.writing.is_vertical();
                word(overflow(if is_down { self.overflow_y } else { self.overflow_x }))
            }
            "width" => size(&self.width, "auto"),
            "height" => size(&self.height, "auto"),
            "min-width" => limit(&self.min_width, if self.is_item { "auto" } else { "0px" }),
            "min-height" => limit(&self.min_height, if self.is_item { "auto" } else { "0px" }),
            "max-width" => limit(&self.max_width, "none"),
            "max-height" => limit(&self.max_height, "none"),
            "box-sizing" => on(self.border_box, "border-box", "content-box"),
            "aspect-ratio" => match self.aspect_ratio.written {
                None => word("auto"),
                Some([width, height]) => {
                    let auto = if self.aspect_ratio.auto { "auto " } else { "" };
                    format!("{auto}{} / {}", number(width), number(height))
                }
            },
            "position" => word(match self.position {
                Position::Static => "static",
                Position::Relative => "relative",
                Position::Absolute => "absolute",
                Position::Fixed => "fixed",
                Position::Sticky => "sticky",
            }),
            "z-index" => self.z_index.map_or_else(|| word("auto"), |z| z.to_string()),
            "clip" => self.clip.as_ref().map_or_else(
                || word("auto"),
                |clip| {
                    let edges = clip.map(|edge| edge.map_or_else(|| word("auto"), px));
                    format!("rect({})", edges.join(", "))
                },
            ),
            "opacity" => number(self.opacity),
            "zoom" => number(self.zoom),
            "float" => word(match self.told_float {
                Float::None => "none",
                float => self.side_text(0, float == Float::Right),
            }),
            "clear" => word(match (self.clear.left, self.clear.right) {
                (false, false) => "none",
                (true, true) => "both",
                (_, is_right) => self.side_text(1, is_right),
            }),
            "box-shadow" => shadows(self.shadows.as_deref(), self.color, false),
            "column-count" => self.columns().count.map_or_else(|| word("auto"), |n| n.to_string()),
            "column-width" => self.columns().width.map_or_else(|| word("auto"), px),
            "column-height" => self.columns().height.map_or_else(|| word("auto"), px),
            "columns" => {
                let ColumnStyle { count, width, height, .. } = self.columns();
                let parts = [width.map(px), count.map(|n| n.to_string())];
                let parts: Vec<String> = parts.into_iter().flatten().collect();
                let first = if parts.is_empty() { word("auto") } else { parts.join(" ") };
                height.map_or_else(|| first.clone(), |height| format!("{first} / {}", px(height)))
            }
            "column-wrap" => word(match self.columns().wrap {
                ColumnWrap::Auto => "auto",
                ColumnWrap::Wrap => "wrap",
                ColumnWrap::NoWrap => "nowrap",
            }),
            "column-fill" => word(match self.columns().fill {
                ColumnFill::Auto => "auto",
                ColumnFill::Balance => "balance",
                ColumnFill::BalanceAll => "balance-all",
            }),
            "box-decoration-break" => on(self.breaks.clones, "clone", "slice"),
            "column-span" => word(if self.breaks.spans { "all" } else { "none" }),
            _ if name.contains("rule-inset") => {
                let columns = self.columns();
                let values = crate::values::columns::gaps::indices(name)?
                    .into_iter()
                    .map(|i| columns.inset(i).as_ref().map_or_else(|| word("overlap-join"), length))
                    .collect::<Vec<_>>();
                parts::join_insets(name, &values)
            }
            "rule-overlap" => on(self.columns().column_over_row, "column-over-row", "row-over-column"),
            "rule" | "rule-width" | "rule-color" | "rule-style" | "rule-visibility-items" | "rule-break" => {
                let a = self.value_text(&format!("column-{name}"))?;
                let b = self.value_text(&format!("row-{name}"))?;
                if a == b { a } else { String::new() }
            }
            _ if name.starts_with("row-rule") || name.starts_with("column-rule") => {
                let columns = self.columns();
                let (axis, part) = name.split_once('-')?;
                let rule = if axis == "row" { columns.row_rule } else { columns.rule };
                let color = |c: &Option<crate::values::color_space::AnyColor>| {
                    let Some(c) = c else {
                        return color_text(self.color);
                    };
                    c.text().unwrap_or_else(|| color_text(c.to_srgb()))
                };
                match part {
                    "rule-width" => rule.width.text(|w| px(*w)),
                    "rule-color" => rule.color.text(color),
                    "rule-style" => rule.style.text(|s| word(border_style(*s))),
                    "rule-break" => word(rule.breaks),
                    "rule-visibility-items" => word(rule.visibility),
                    "rule" => rule
                        .width
                        .zip(&rule.style, |w, s| {
                            if *s == BorderStyle::None {
                                px(*w)
                            } else {
                                format!("{} {}", px(*w), border_style(*s))
                            }
                        })
                        .and_then(|both| both.zip(&rule.color, |line, c| format!("{line} {}", color(c))))
                        .map(|list| list.text(Clone::clone))
                        .unwrap_or_default(),
                    _ => return None,
                }
            }
            "break-before" | "page-break-before" => break_text(self.breaks.before),
            "break-after" | "page-break-after" => break_text(self.breaks.after),
            "break-inside" | "page-break-inside" => break_text(self.breaks.inside),
            "page" => match self.page.as_deref().filter(|_| self.breaks.names_page) {
                Some(name) => write_tokens(&[Token::Ident(name.to_owned())]),
                None => word("auto"),
            },
            "orphans" => self.together.orphans.to_string(),
            "widows" => self.together.widows.to_string(),
            "outline" => {
                let part = |part: &str| self.value_text(&format!("outline-{part}"));
                [part("width")?, part("style")?, part("color")?].join(" ")
            }
            "outline-width" => px(self.outline.as_ref().map_or(3.0, |o| o.width)),
            "outline-style" if self.outline.as_ref().is_some_and(|o| o.is_auto) => word("auto"),
            "outline-style" => word(self.outline.as_ref().map_or("none", |o| border_style(o.style))),
            "outline-color" => color_text(self.outline.as_ref().and_then(|o| o.color).unwrap_or(self.color)),
            "outline-offset" => px(self.outline.as_ref().map_or(0.0, |o| o.offset)),
            "font-palette" => {
                match self.font_options.as_ref().map(|options| &options.palette).unwrap_or(&Palette::Normal) {
                    Palette::Normal => word("normal"),
                    Palette::Light => word("light"),
                    Palette::Dark => word("dark"),
                    Palette::Named(name) => write_tokens(&[Token::Ident(name.to_string())]),
                }
            }
            "font-stretch" | "font-width" => format!("{}%", number(self.font_stretch)),
            "font" => self.font_shorthand(),
            "font-variant" => variant_text(FeatureGroup::VARIANTS.map(|group| self.features_text(group))),
            "font-kerning" => self.features_text(FeatureGroup::Kerning),
            "font-feature-settings" => {
                let own = self.font_options.as_ref();
                let settings = own.map(|options| &options.features[FeatureGroup::Settings as usize]);
                // In the order of the tags, and the last of each wins.
                let settings: BTreeMap<_, _> = settings.into_iter().flatten().copied().collect();
                if settings.is_empty() {
                    return Some(word("normal"));
                }
                list(settings, |(tag, value)| {
                    let tag = quoted(&String::from_utf8_lossy(&tag));
                    if value == 1 { tag } else { format!("{tag} {value}") }
                })
            }
            "font-synthesis" => {
                let off = self.font_options.as_ref().map(|options| options.plain).unwrap_or_default();
                let kinds = ["weight", "style", "small-caps"].into_iter().zip(off);
                let kinds: Vec<&str> = kinds.filter(|(_, is_off)| !is_off).map(|(kind, _)| kind).collect();
                if kinds.is_empty() { word("none") } else { kinds.join(" ") }
            }
            "font-synthesis-weight" => self.synthesis_text(Synthesis::Weight),
            "font-synthesis-style" => self.synthesis_text(Synthesis::Style),
            "font-synthesis-small-caps" => self.synthesis_text(Synthesis::SmallCaps),
            "font-variant-ligatures" => self.features_text(FeatureGroup::Ligatures),
            "font-variant-caps" => self.features_text(FeatureGroup::Caps),
            "font-variant-alternates" => self.features_text(FeatureGroup::Alternates),
            "font-variant-numeric" => self.features_text(FeatureGroup::Numeric),
            "font-variant-east-asian" => self.features_text(FeatureGroup::EastAsian),
            "font-variant-position" => self.features_text(FeatureGroup::Position),
            "transform" => self.transform_text([0.0; 2]),
            "translate" | "rotate" | "scale" => {
                let single = self.transform.as_ref().and_then(|transform| match name {
                    "translate" => transform.translate.as_ref(),
                    "rotate" => transform.rotate.as_ref(),
                    _ => transform.scale.as_ref(),
                });
                single.map_or_else(|| word("none"), transforms::single)
            }
            "perspective" => self.viewer().map_or_else(|| word("none"), px),
            "transform-style" => on(self.origins().keeps_depth, "preserve-3d", "flat"),
            "backface-visibility" => {
                on(self.transform.as_ref().is_none_or(|transform| transform.backface), "visible", "hidden")
            }
            "text-underline-position" => {
                decoration::underline_position_text(text.underline_position, text.underline_side)
            }
            "text-decoration-skip-ink" => on(text.skips_ink, "auto", "none"),
            "mix-blend-mode" => word(self.blend_mode.name()),
            "will-change" => word(self.will_change_text.as_deref().unwrap_or("auto")),
            "text-underline-offset" => {
                text.underline_offset.as_ref().map_or_else(|| word("auto"), shapes::length)
            }
            "text-decoration-thickness" => match self.decoration.as_ref().map(|own| &own.thickness) {
                Some(Thickness::Length(thickness)) => length(thickness),
                Some(Thickness::FromFont) => word("from-font"),
                _ => word("auto"),
            },
            "text-decoration-inset" => match self.decoration.as_ref().map(|own| &own.inset) {
                Some(Inset::Auto) => word("auto"),
                Some(Inset::By([start, end])) => two(length(start), length(end)),
                None => word("0px"),
            },
            "font-variation-settings" => {
                let axes = self.font_options.as_ref().map(|options| options.variations.as_slice());
                match axes.unwrap_or_default() {
                    [] => word("normal"),
                    axes => list(axes, |(axis, value)| {
                        let axis = String::from_utf8_lossy(axis);
                        format!("{} {}", quoted(&axis), number(f32::from_bits(*value)))
                    }),
                }
            }
            "container-type" => word(self.container_type.word()),
            "container-name" => self.container_name.as_ref().map_or_else(
                || word("none"),
                |names| {
                    let ident = |name: &Rc<str>| write_tokens(&[Token::Ident(name.to_string())]);
                    names.iter().map(ident).collect::<Vec<_>>().join(" ")
                },
            ),
            "container" => {
                let name = self.value_text("container-name")?;
                match self.container_type {
                    ContainerType::Normal => name,
                    kind => format!("{name} / {}", kind.word()),
                }
            }
            "contain" => self.own_containment().text(),
            "content-visibility" => word(self.content_visibility.name()),
            "contain-intrinsic-width" | "contain-intrinsic-height" => {
                let axis = usize::from(name.ends_with("height"));
                let size = self.contain_intrinsic[axis].map_or_else(|| word("none"), px);
                if self.remembers[axis] { format!("auto {size}") } else { size }
            }
            "contain-intrinsic-size" => contain::join_sizes(
                &self.value_text("contain-intrinsic-width")?,
                &self.value_text("contain-intrinsic-height")?,
            ),
            "isolation" => on(self.isolated, "isolate", "auto"),
            "flex-direction" => word(match (flex.column, flex.reverse) {
                (false, false) => "row",
                (false, true) => "row-reverse",
                (true, false) => "column",
                (true, true) => "column-reverse",
            }),
            "flex-wrap" => word(match (flex.wrap, flex.balance) {
                (FlexWrap::NoWrap, _) => "nowrap",
                (FlexWrap::Wrap, false) => "wrap",
                (FlexWrap::Wrap, true) => "balance",
                (FlexWrap::WrapReverse, false) => "wrap-reverse",
                (FlexWrap::WrapReverse, true) => "wrap-reverse balance",
            }),
            "flex-line-count" => flex.line_count.to_string(),
            "flex-grow" => number(flex.grow),
            "flex-shrink" => number(flex.shrink),
            "flex-basis" => limit(&flex.basis, "auto"),
            "flex" => flexes::PARTS.map(|name| self.value_text(name).unwrap_or_default()).join(" "),
            "flex-flow" => {
                flexes::flow(flexes::FLOW_PARTS.map(|name| self.value_text(name).unwrap_or_default()))
            }
            "order" => flex.order.to_string(),
            "reading-order" => flex.reading_order.to_string(),
            "scroll-marker-group" => self.scroll.marker_group.text(),
            "reading-flow" => {
                crate::ReadingFlow::NAMES.iter().find(|(_, flow)| *flow == flex.reading_flow)?.0.to_owned()
            }
            "content" if self.generated.is_without => word("none"),
            "content" => generated::content(self.generated.content.as_deref()),
            "quotes" => generated::quotes(&self.quotes),
            "counter-reset" => generated::resets(self.generated.reset.as_deref()),
            "view-transition-name" | "view-transition-class" => {
                let names = if name == "view-transition-name" {
                    self.generated.view_name.as_slice()
                } else {
                    self.generated.view_classes.as_deref().unwrap_or_default()
                };
                let mut text = String::new();
                for name in names {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    write_ident(name, &mut text);
                }
                if text.is_empty() { word("none") } else { text }
            }
            "counter-increment" => generated::changes(self.generated.increment.as_deref()),
            "counter-set" => generated::changes(self.generated.set.as_deref()),
            "justify-content" => flex.justify_content.text(),
            "align-content" => flex.align_content.text(),
            "align-items" => flex.align_items.text(),
            "justify-items" => flex.justify_items.text(),
            "align-self" => flex.align_self.text(),
            "justify-self" => flex.justify_self.text(),
            "place-content" => two(flex.align_content.text(), flex.justify_content.text()),
            "place-items" => two(flex.align_items.text(), flex.justify_items.text()),
            "place-self" => two(flex.align_self.text(), flex.justify_self.text()),
            "row-gap" if flex.normal_gap[0] => word("normal"),
            "column-gap" if flex.normal_gap[1] => word("normal"),
            "row-gap" => layers::positive(&flex.row_gap),
            "column-gap" => layers::positive(&flex.column_gap),
            "gap" => two(self.value_text("row-gap")?, self.value_text("column-gap")?),
            "grid-template-columns" => grids::template(&grid.columns),
            "grid-template-rows" => grids::template(&grid.rows),
            "grid-template-areas" => grids::areas(&grid.areas),
            "grid-template" | "grid" => {
                let parts = grids::PARTS.map(|name| self.value_text(name).unwrap_or_default());
                let whole = if name == "grid" {
                    grids::all(&parts)
                } else {
                    grids::whole(&parts[0], &parts[1], &parts[2])
                };
                whole.unwrap_or_default()
            }
            "grid-lanes-direction" => grid.lane_direction.text(),
            "grid-lanes-pack" => word(if grid.lane_dense { "dense" } else { "normal" }),
            "fit-tolerance" => match &grid.fit_tolerance {
                crate::grid::FitTolerance::Normal => "normal".into(),
                crate::grid::FitTolerance::Infinite => "infinite".into(),
                crate::grid::FitTolerance::Length(value) => length(value),
            },
            "grid-auto-columns" if grid.auto_columns.is_empty() => word("auto"),
            "grid-auto-rows" if grid.auto_rows.is_empty() => word("auto"),
            "grid-auto-columns" => grid.auto_columns.iter().map(grids::track).collect::<Vec<_>>().join(" "),
            "grid-auto-rows" => grid.auto_rows.iter().map(grids::track).collect::<Vec<_>>().join(" "),
            "grid-auto-flow" => grids::flow(grid.by_column, grid.dense),
            "grid-area" => placement(&[&grid.row[0], &grid.column[0], &grid.row[1], &grid.column[1]]),
            "grid-row" => placement(&[&grid.row[0], &grid.row[1]]),
            "grid-column" => placement(&[&grid.column[0], &grid.column[1]]),
            "grid-row-start" => grid_line(&grid.row[0]),
            "grid-row-end" => grid_line(&grid.row[1]),
            "grid-column-start" => grid_line(&grid.column[0]),
            "grid-column-end" => grid_line(&grid.column[1]),
            _ => {
                let colors = self.scrollbar_color.as_deref();
                let scroll = self.scroll.text(name, colors, &length, &four);
                return scroll.or_else(|| self.initial_text(name));
            }
        })
    }

    fn svg_text(&self, property: SvgProperty) -> String {
        let writer = svg::Writer {
            current: self.exact_color(Longhand::Color),
            color: &color_text,
            number: &number,
            length: &length,
            string: &quoted,
        };
        self.svg.text(property, &writer)
    }

    /// Properties with a value for each side or corner, and their shorthands.
    fn sided(&self, name: &str) -> Option<String> {
        if name.starts_with("corner-") {
            if let Some(names) = side_names(name) {
                let values = names.iter().map(|name| self.sided(name)).collect::<Option<_>>()?;
                return Some(join_sides(values));
            }
            let name = self.placed_name(name);
            let at = corners::PHYSICAL.iter().position(|&corner| corner == name.as_ref())?;
            let value = match self.corner_shape[at] {
                f32::INFINITY => "infinity".to_owned(),
                f32::NEG_INFINITY => "-infinity".to_owned(),
                k => number(k),
            };
            return Some(format!("superellipse({value})"));
        }
        if corners::side_radii(name).is_some() {
            let one = |name: &String| self.sided(&self.placed_name(name));
            return Some(parts::join_values(name, side_names(name)?.iter().map(one).collect::<Option<_>>()?));
        }
        let sides = |prefix: &str, suffix: &str, value: &dyn Fn(u8) -> String| {
            if name.strip_prefix(prefix).map(|r| r.trim_start_matches('-')) == Some(suffix) {
                return Some(four([0, 1, 2, 3].map(value)));
            }
            let side = name.strip_prefix(prefix)?.strip_prefix('-').unwrap_or(name).strip_suffix(suffix)?;
            let side = side.trim_end_matches('-');
            SIDES.iter().position(|s| *s == side).map(|side| value(side as u8))
        };
        let line = |side: u8| {
            let (width, style) = (self.border_width.get(side), self.border_style.get(side));
            [px(*width), border_style(*style).to_owned(), self.made_color_text(Longhand::BorderColor(side))]
                .join(" ")
        };
        if name == "border" {
            // Borders that are not all the same have no common text.
            let is_same = (1..4).all(|side| line(side) == line(0)) && self.border_image.is_none();
            return Some(if is_same { line(0) } else { String::new() });
        }
        if let Some(side) = name.strip_prefix("border-").and_then(|own| SIDES.iter().position(|s| *s == own))
        {
            return Some(line(side as u8));
        }
        let inset = |side: u8| size(self.inset.get(side), "auto");
        if name == "inset" {
            return Some(four([0, 1, 2, 3].map(inset)));
        }
        if let Some(side) = SIDES.iter().position(|side| *side == name) {
            return Some(inset(side as u8));
        }
        if let Some(corner) = name.strip_prefix("border-").and_then(|n| n.strip_suffix("radius")) {
            let one = |corner: usize| {
                if self.has_native_corners {
                    return "0px".to_owned();
                }
                two(length(&self.border_radius[corner][0]), length(&self.border_radius[corner][1]))
            };
            if corner.is_empty() {
                return Some(parts::join_corners(&[0, 1, 2, 3].map(one)));
            }
            return CORNERS.iter().position(|c| *c == corner.trim_end_matches('-')).map(one);
        }
        sides("margin", "", &|side| size(self.margin.get(side), "auto"))
            .or_else(|| sides("padding", "", &|side| length(self.padding.get(side))))
            .or_else(|| sides("border", "width", &|side| px(*self.border_width.get(side))))
            .or_else(|| {
                sides("border", "style", &|side| border_style(*self.border_style.get(side)).to_owned())
            })
            .or_else(|| sides("border", "color", &|side| self.made_color_text(Longhand::BorderColor(side))))
    }

    /// The name of the left or the right for `float` (0) or `clear` (1).
    fn side_text(&self, which: usize, is_right: bool) -> &'static str {
        match (self.told_by_lines[which], is_right != (self.told_by_lines[which] && self.rtl)) {
            (true, false) => "inline-start",
            (true, true) => "inline-end",
            (false, false) => "left",
            (false, true) => "right",
        }
    }

    fn features_text(&self, group: FeatureGroup) -> String {
        let options = self.font_options.as_ref();
        if let Some(options) = options.filter(|_| group == FeatureGroup::Alternates) {
            return alternates_text(&options.alternates);
        }
        let features = options.map(|options| options.features[group as usize].as_slice());
        crate::values::font::features_text(group, features.unwrap_or_default())
    }

    fn synthesis_text(&self, kind: Synthesis) -> String {
        let is_off = self.font_options.as_ref().is_some_and(|options| options.plain[kind as usize]);
        (if is_off { "none" } else { "auto" }).to_owned()
    }

    /// The computed width of a border, which it has even if it does not show.
    pub fn typed_border_width(&self, name: &str) -> Option<String> {
        let side = name.strip_prefix("border-")?.strip_suffix("-width")?;
        let side = SIDES.iter().position(|own| *own == side)?;
        Some(px(*self.told_border_width.get(side as u8)))
    }

    /// Properties that are parsed or known but have no effect, so far.
    fn initial_text(&self, name: &str) -> Option<String> {
        Some(
            match name {
                "float-reference" => "none",
                "caret-color" | "columns" | "column-count" | "column-width" => "auto",
                _ => return None,
            }
            .to_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_written_out() {
        let list = declaration_texts(
            "COLOR: Red; margin: 0  1PX !important; nope: 1; width: x; --a: { b }; color:#fff",
        );
        let text: Vec<String> = list
            .iter()
            .map(|d| format!("{}={}{}", d.name, d.value, if d.important { "!" } else { "" }))
            .collect();
        assert_eq!(text, ["margin=0px 1px!", "--a={ b }", "color=rgb(255, 255, 255)"]);
    }

    #[test]
    fn values_with_references_are_kept_as_they_are() {
        for value in ["inherit(--x , )", "ident( my 'a')", "random-item(auto ,1px,{2px} )", "var(--A,1px)"] {
            let right = value.replace('\'', "\"");
            assert_eq!(value_text("width", value).as_deref(), Some(&*right));
        }
        assert_eq!(value_text("width", "random-item(auto, {1px)"), None);
    }

    #[test]
    fn decorations_and_shadows_are_written_in_the_order_of_browsers() {
        for (name, value, right) in [
            ("text-decoration", "Double overline underline", "underline overline double"),
            ("text-decoration", "red dashed 0 blink line-through", "line-through blink 0px dashed red"),
            ("text-decoration", "solid auto currentcolor", "none"),
            ("text-decoration", "inherit", "inherit"),
            ("text-decoration", "rgba(10, 20, 30, 0.4) dotted", "dotted rgba(10, 20, 30, 0.4)"),
            ("text-decoration-line", "line-through underline", "underline line-through"),
            ("text-underline-position", "right under", "under right"),
            ("color-scheme", "only light purple", "light purple only"),
            ("color-scheme", "Dark Light", "dark light"),
            ("color-scheme", "inherit", "inherit"),
            ("box-shadow", "none", "none"),
            ("box-shadow", "inset 1px 0 red, 2px 3px rgb(0 0 0)", "red 1px 0px inset, rgb(0, 0, 0) 2px 3px"),
            ("text-shadow", "calc(1em + 2px) 0 lime", "lime calc(1em + 2px) 0px"),
        ] {
            assert_eq!(value_text(name, value).as_deref(), Some(right), "{name}: {value}");
        }
        // The parts of the shorthand can be read and set alone.
        let mut list = crate::declaration_texts("text-decoration: overline from-font green");
        let read = |list: &[DeclarationText], name: &str| find_sided(list, name).map(|d| d.value).unwrap();
        assert_eq!(read(&list, "text-decoration-line"), "overline");
        assert_eq!(read(&list, "text-decoration-style"), "solid");
        list.extend(crate::declaration_texts("text-decoration-style: wavy"));
        assert_eq!(read(&list, "text-decoration"), "overline from-font wavy green");
    }

    #[test]
    fn numbers_that_are_left_out_are_written() {
        for (name, value, right) in [
            ("aspect-ratio", "16", "16 / 1"),
            ("aspect-ratio", "1.5 auto", "auto 1.5 / 1"),
            ("aspect-ratio", "16/0", "16 / 0"),
            ("aspect-ratio", "Auto", "auto"),
            ("aspect-ratio", "inherit", "inherit"),
            ("counter-increment", "First -1 second third 99", "First -1 second 1 third 99"),
            ("counter-increment", "none", "none"),
            ("counter-set", "a\\ 8", "a\\ 8 0"),
            ("counter-reset", "a reversed(b) reversed(c) 3", "a 0 reversed(b) reversed(c) 3"),
            ("counter-reset", "a calc(1)", "a calc(1)"),
            ("font-feature-settings", "'dlig' 1, 'smcp' on, 'dlig' off", "\"dlig\", \"smcp\", \"dlig\" 0"),
            ("font-feature-settings", "normal", "normal"),
            ("font-variant-east-asian", "ruby full-width simplified", "simplified full-width ruby"),
            ("font-variant-ligatures", "none", "none"),
            ("font-kerning", "none", "none"),
        ] {
            assert_eq!(value_text(name, value).as_deref(), Some(right), "{name}: {value}");
        }
    }

    #[test]
    fn values_are_checked() {
        assert_eq!(value_text("width", "0").as_deref(), Some("0px"));
        for (value, right) in
            [("0 20%", "0px 20%"), ("0 0px", "0px"), ("calc(10% - 1em) 0", "calc(10% - 1em) 0px")]
        {
            assert_eq!(value_text("text-decoration-inset", value).as_deref(), Some(right));
        }
        for name in ["font-size-adjust", "animation-iteration-count"] {
            assert_eq!(value_text(name, "0").as_deref(), Some("0"), "{name}");
        }
        assert_eq!(value_text("width", "10px;"), None);
        assert_eq!(value_text("width", "red"), None);
        let reference = "calc(var(--Own-Name) + 1px)";
        assert_eq!(value_text("width", reference).as_deref(), Some(reference));
        assert_eq!(value_text("font-family", "Own Font, serif").as_deref(), Some("Own Font, serif"));
        for (value, right) in [
            ("Serif,  'New  Font', \"Own Font\"", Some("serif, \"New  Font\", Own Font")),
            (
                "'21st', 'serif', 'Initial', 'a.b', '-x'",
                Some("\"21st\", \"serif\", \"Initial\", \"a.b\", -x"),
            ),
            (
                "-apple-system, BlinkMacSystemFont, System-UI",
                Some("-apple-system, BlinkMacSystemFont, system-ui"),
            ),
            ("cursive serif", None),
            ("a, default", None),
        ] {
            assert_eq!(value_text("font-family", value).as_deref(), right, "{value}");
        }
        assert_eq!(value_text("font-language-override", "' en '").as_deref(), Some("\" en\""));
        assert!(is_property("margin-top") && !is_property("margin-middle"));
    }

    #[test]
    fn media_queries_are_normal() {
        for (query, text) in [
            ("(MIN-WIDTH:10px)  and (color)", "(min-width: 10px) and (color)"),
            ("ALL and (color), only all and (hover)", "(color), only all and (hover)"),
            (" ( color ", "(color)"),
            ("(--Own: a) , foo,", "(--Own: a), foo, not all"),
            ("(aspect-ratio:1/3)", "(aspect-ratio: 1 / 3)"),
            ("", ""),
            ("::", "not all"),
            ("only (color)", "not all"),
            ("not and, screen", "not all, screen"),
            ("all and (color) or (hover)", "not all"),
            ("all and ((color) or (hover))", "((color) or (hover))"),
            ("(color) and not (hover)", "not all"),
        ] {
            assert_eq!(media_text(query), text, "{query}");
        }
    }

    #[test]
    fn grid_values_have_a_strict_order() {
        let invalid = [
            ("grid-template-columns", "[a] 10px [b] [c]"),
            ("grid-template", "'a' [a] [b]"),
            ("grid-template", "[] [] 'a'"),
            ("grid-template", "'a' / none"),
            ("grid-template", "'a' / repeat(2, 10px)"),
            ("grid-template", "'a' / subgrid"),
            ("grid", "'a' 10px [a] [a]"),
            ("grid-row", "5 span 4 / 3"),
            ("grid-row-start", "first span 7"),
        ];
        for (name, value) in invalid {
            assert_eq!(value_text(name, value), None, "{name}: {value}");
        }
        for value in ["'a' [a] [b] 'b'", "[a] 'a' 10px [b] / [c] 10px"] {
            assert!(value_text("grid-template", value).is_some(), "{value}");
        }
        assert_eq!(value_text("grid-row-end", "2 i span").as_deref(), Some("span 2 i"));
    }

    #[test]
    fn grid_lines_can_be_worked_out() {
        let text = |value| value_text("grid-row-start", value);
        assert_eq!(text("span calc(-2)").as_deref(), Some("span calc(-2)"));
        assert_eq!(text("span -2"), None);
        assert_eq!(text("span 0"), None);
        assert_eq!(text("1.5 a"), None);
        assert_eq!(text("a 2").as_deref(), Some("2 a"));
        assert_eq!(value_text("grid-template-rows", "repeat(0, 1px)"), None);
        assert!(value_text("grid-template-rows", "repeat(calc(1 + 1), 1px)").is_some());
    }

    #[test]
    fn subgrids_can_repeat_names() {
        let text = |value| value_text("grid-template-rows", value);
        for value in ["subgrid repeat(2, [a] [b c])", "subgrid [a] repeat(auto-fill, [b]) [c]"] {
            assert_eq!(text(value).as_deref(), Some(value));
        }
        let invalid = [
            "subgrid repeat(auto-fit, [a])",
            "subgrid repeat(auto-fill, [a]) repeat(auto-fill, [b])",
            "subgrid repeat(2, 10px)",
            "subgrid repeat(2)",
        ];
        for value in invalid {
            assert_eq!(text(value), None, "{value}");
        }
    }

    #[test]
    fn grid_areas_and_flows_are_written_in_one_way() {
        let areas = |value| value_text("grid-template-areas", value);
        assert_eq!(areas("'  a  \t b ' 'c ...'").as_deref(), Some("\"a b\" \"c .\""));
        assert_eq!(areas("NONE").as_deref(), Some("none"));
        assert_eq!(areas("inherit").as_deref(), Some("inherit"));
        for (value, text) in [("row dense", "dense"), ("dense column", "column dense"), ("row", "row")] {
            assert_eq!(value_text("grid-auto-flow", value).as_deref(), Some(text));
        }
    }

    #[test]
    fn flex_shorthands_have_all_values_or_the_shortest_text() {
        let texts = [
            ("none", "0 0 auto"),
            ("1", "1 1 0%"),
            ("0px 0", "0 1 0px"),
            ("1 2 0", "1 2 0px"),
            ("Auto 3", "3 1 auto"),
            ("content", "1 1 content"),
            ("calc(-1) 2 calc(1px + 1px)", "calc(-1) 2 calc(2px)"),
            ("inherit", "inherit"),
        ];
        for (value, text) in texts {
            assert_eq!(value_text("flex", value).as_deref(), Some(text));
        }
        assert_eq!(value_text("flex", "-1"), None);
        assert_eq!(value_text("flex", "1 -1"), None);
        let flows = [("nowrap", "row"), ("wrap row", "wrap"), ("wrap column", "column wrap")];
        for (value, text) in flows {
            assert_eq!(value_text("flex-flow", value).as_deref(), Some(text));
        }
        let flows = [
            ("balance", "balance"),
            ("row wrap balance", "balance"),
            ("balance column", "column balance"),
            ("balance wrap-reverse row-reverse", "row-reverse wrap-reverse balance"),
        ];
        for (value, text) in flows {
            assert_eq!(value_text("flex-flow", value).as_deref(), Some(text));
        }
        assert_eq!(value_text("flex-wrap", "balance wrap").as_deref(), Some("balance"));
        for value in ["wrap row balance", "nowrap balance", "balance nowrap", "balance balance"] {
            assert_eq!(value_text("flex-flow", value), None);
        }
        for value in ["0", "-1", "1.5", "auto"] {
            assert_eq!(value_text("flex-line-count", value), None);
        }
        let read = |css: &str, name: &str| find_sided(&declaration_texts(css), name).map(|d| d.value);
        assert_eq!(read("flex: none", "flex-shrink").as_deref(), Some("0"));
        assert_eq!(read("flex: none; flex-grow: 1.5", "flex").as_deref(), Some("1.5 0 auto"));
        assert_eq!(read("flex-grow: 2", "flex"), None);
        assert_eq!(read("flex-flow: wrap", "flex-direction").as_deref(), Some("row"));
    }

    #[test]
    fn gaps_and_places_are_read_and_written_as_a_whole() {
        let read = |css: &str, name: &str| find_sided(&declaration_texts(css), name).map(|d| d.value);
        let write = |css: &str| rules::write_declarations(&declaration_texts(css));
        for (css, name, value) in [
            ("gap: calc(20% + 10px) 0px", "row-gap", "calc(20% + 10px)"),
            ("gap: calc(20% + 10px) 0px", "column-gap", "0px"),
            ("row-gap: 10px; column-gap: normal", "gap", "10px normal"),
            ("grid-gap: 1px", "gap", "1px"),
            ("place-content: baseline", "justify-content", "start"),
            ("place-items: last baseline safe center", "align-items", "last baseline"),
            ("place-items: last baseline safe center", "justify-items", "safe center"),
            ("place-items: center legacy", "justify-items", "legacy"),
            ("place-self: unsafe flex-end", "justify-self", "unsafe flex-end"),
            ("place-self: initial", "align-self", "initial"),
            ("align-items: normal; justify-items: left legacy", "place-items", "normal legacy left"),
            ("align-self: baseline; justify-self: last baseline", "place-self", "baseline last baseline"),
        ] {
            assert_eq!(read(css, name).as_deref(), Some(value), "{css}");
        }
        assert_eq!(read("row-gap: initial; column-gap: 1px", "gap"), None);
        assert_eq!(read("row-gap: 1px", "gap"), None);
        assert_eq!(value_text("gap", "calc(1% + 1px) calc(1% + 1px)").as_deref(), Some("calc(1% + 1px)"));
        for (css, text) in [
            ("column-gap: normal; row-gap: 10px", "gap: 10px normal;"),
            ("gap: 1px; row-gap: 2px", "gap: 2px 1px;"),
            ("grid-row-gap: inherit", "row-gap: inherit;"),
            ("row-gap: 1px; column-gap: 1px !important", "row-gap: 1px; column-gap: 1px !important;"),
            ("align-self: end; justify-self: end", "place-self: end;"),
        ] {
            assert_eq!(write(css), text);
        }
    }

    #[test]
    fn grid_shorthands_have_the_shortest_text() {
        let texts = [
            ("none / none", "none"),
            ("[] 10px [] / [] AUTO []", "10px / auto"),
            ("'a' auto", "\"a\""),
            ("'a' [a] [b] 'b' / 0", "\"a\" [a b] \"b\" / 0px"),
            ("[Top] 'a' 10px [] [b] 'b' 20px / 30px", "[Top] \"a\" 10px [b] \"b\" 20px / 30px"),
            ("repeat(2, [a] 0) / fit-content(0)", "repeat(2, [a] 0px) / fit-content(0px)"),
        ];
        for (value, text) in texts {
            assert_eq!(value_text("grid", value).as_deref(), Some(text));
            assert_eq!(value_text("grid-template", value).as_deref(), Some(text));
        }
        let flows = [
            ("100px / dense auto-flow 100px", "100px / auto-flow dense 100px"),
            ("dense auto-flow / 100px", "auto-flow dense / 100px"),
            ("auto-flow auto / 100px 100px", "none / 100px 100px"),
            ("auto-flow 1fr / none", "auto-flow 1fr / none"),
        ];
        for (value, text) in flows {
            assert_eq!(value_text("grid", value).as_deref(), Some(text));
        }
        let read = |css: &str, name: &str| find_sided(&declaration_texts(css), name).map(|d| d.value);
        let css = "grid: auto-flow 1px / 2px; grid-auto-columns: 3px";
        assert_eq!(read(css, "grid").as_deref().unwrap_or(""), "");
        assert_eq!(read(css, "grid-auto-rows").as_deref(), Some("1px"));
        assert_eq!(read(css, "grid-template").as_deref(), Some("none / 2px"));
        let css = "grid-template-rows: auto auto; grid-template-columns: 1px; grid-template-areas: 'a' 'b'";
        assert_eq!(read(css, "grid-template").as_deref(), Some("\"a\" \"b\" / 1px"));
        assert_eq!(read("grid-template: none", "grid"), None);
        let joined = |css: &str| {
            let list = declaration_texts(css);
            list.iter().map(|d| format!("{}: {};", d.name, d.value)).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(joined("grid: 10px / auto; grid-template-columns: 20px"), "grid: 10px / 20px;");
        assert_eq!(
            joined("grid: 30px 40px / 50px 60px; grid-auto-flow: column"),
            "grid-template: 30px 40px / 50px 60px; grid-auto-rows: auto; grid-auto-columns: auto; \
             grid-auto-flow: column;"
        );
        assert_eq!(joined("grid: var(--a); grid-auto-flow: row"), "grid: var(--a); grid-auto-flow: row;");
    }
}
