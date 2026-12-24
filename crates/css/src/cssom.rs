//! What scripts ask for: declarations as text, computed values and media
//! queries. <https://drafts.csswg.org/cssom/>

mod filters;
mod generated;
mod gradients;
mod layers;
mod motion;
mod parts;
mod rules;
mod shapes;
mod sums;
mod transforms;

pub use motion::easing as easing_text;
pub use parts::{find_sided, join_sides, part_names, remove_declaration, side_names};
pub use rules::{
    ImportText, PAGED, RuleKind, RuleText, SCOPED, import_text, inner_rule_text, keyframe_selector_text,
    page_selector_text, rule_text, rule_texts, scope_text, selector_text, write_declarations, write_rule,
};

use crate::cascade::{ComputedStyle, FontUnits, Substitutions, Viewport};
use crate::syntax::{Cursor, MediaQueryList, Token, parse_declarations, tokenize};
use crate::values::background::{BackgroundStyle, Shadow};
use crate::values::columns::{BREAKS, Break, ColumnFill, ColumnStyle, ColumnWrap, Rule};
use crate::values::decoration::{LineStyle, Thickness};
use crate::values::font::FeatureGroup;
use crate::values::grid::{Breadth, GridLine, Template, Track};
use crate::values::image::{Image, ObjectFit};
use crate::values::inline::write as inline;
use crate::values::link;
use crate::values::shape::{self, ShapeBox};
use crate::values::svg::{self, SvgProperty, SvgValue};
use crate::values::text::{Case, OverflowWrap, Spaces, TabSize, WordBreak};
use crate::values::writing::{Combine, Orientation};
use crate::values::{
    BorderStyle, Color, Declaration, Display, FlexWrap, Float, FontFamily, FontStyle, LengthPercentage,
    LineHeight, Overflow, Position, Size, TextAlign, UnicodeBidi, Value, WritingMode, longhands,
    parse_property, placed,
};
use std::fmt::Write;

/// Whether a media query is true. An empty one is.
pub fn media_matches(query: &str, viewport: Viewport) -> bool {
    MediaQueryList::parse(Cursor::new(&tokenize(query))).matches(viewport)
}

/// A media query as scripts see it.
pub fn media_text(query: &str) -> String {
    let tokens = tokenize(&query.to_ascii_lowercase());
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    write_tokens(cursor.tokens()).replace(" :", ":").replace(": ", ":").replace(':', ": ")
}

/// One declaration as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclarationText {
    pub name: String,
    pub value: String,
    pub important: bool,
}

/// The valid declarations in a `style` attribute. The last one for a property
/// counts.
pub fn declaration_texts(css: &str) -> Vec<DeclarationText> {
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
        if let Some(value) = checked(&name, value) {
            found.retain(|d| d.name != name);
            found.push(DeclarationText { name, value, important });
        }
    }
    found
}

/// A value for a property as scripts see it, or `None` if it is not valid.
pub fn value_text(name: &str, value: &str) -> Option<String> {
    let tokens = tokenize(value);
    let is_outside = |t: &Token| matches!(t, Token::Semicolon | Token::Delim('!'));
    let mut all = Cursor::new(&tokens);
    all.take_until(is_outside);
    if all.is_empty() { checked(name, Cursor::new(&tokens)) } else { None }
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
    value_text("font", font)?;
    let is_keyword = ["inherit", "initial", "unset", "revert", "revert-layer"].contains(&font.trim());
    if is_keyword || crate::cascade::has_references(&tokenize(font)) {
        return None;
    }
    let declarations = parse_declarations(&format!("font: {font}"));
    let mut parent = ComputedStyle::default();
    parent.font_size = 10.0;
    let viewport = Viewport::screen(0.0, 0.0);
    let all: Vec<_> = declarations.iter().collect();
    let none = Substitutions::default();
    Some(ComputedStyle::compute(&all, &parent, Some(&parent), viewport, &none, units, None))
}

/// What declarations make of an element that is nowhere.
pub fn lone_style(declarations: &[Declaration]) -> ComputedStyle {
    let parent = ComputedStyle::default();
    let all: Vec<_> = declarations.iter().collect();
    let none = Substitutions::default();
    // Without a font this is what characters measure.
    let units = |font: &crate::cascade::FontRequest, _| font.size / 2.0;
    ComputedStyle::compute(&all, &parent, Some(&parent), Viewport::screen(0.0, 0.0), &none, &units, None)
}

fn checked(name: &str, mut value: Cursor) -> Option<String> {
    value.trim();
    let mut declarations = Vec::new();
    parse_property(name, value, false, &mut declarations);
    if declarations.is_empty() {
        return None;
    }
    if name.starts_with("--") {
        return Some(write_tokens(value.tokens()));
    }
    let has_references = crate::cascade::has_references(value.tokens());
    if (name.ends_with("opacity") || name.ends_with("shape-image-threshold"))
        && !has_references
        && let [Token::Percentage(percent)] = value.tokens()
    {
        return Some(number(percent / 100.0));
    }
    if name == "paint-order"
        && let Some(Declaration { value: Value::Svg(SvgValue::Word(order)), .. }) = declarations.first()
    {
        return Some((*order).to_owned());
    }
    if (name.contains("color") || matches!(name, "fill" | "stroke")) && !has_references {
        let is_keyword = matches!(value.tokens(), [Token::Ident(_)]);
        let mut cursor = value;
        if let Some(color) = Color::parse(&mut cursor).filter(|_| cursor.is_empty() && !is_keyword) {
            return Some(color_text(color));
        }
    }
    // Names that authors make up keep their capitals.
    let has_names = ["font", "content", "counter", "grid", "list-style", "animation", "transition"]
        .iter()
        .any(|part| name.contains(part))
        || name == "page";
    let lower = |token: &Token| match token {
        Token::Ident(word) if !has_names => Token::Ident(word.to_ascii_lowercase()),
        other => other.clone(),
    };
    let mut tokens: Vec<Token> = value.tokens().iter().map(lower).collect();
    close(&mut tokens);
    if !has_references {
        tokens = sums::simplify(&tokens);
    }
    simplify_alignment(name, &mut tokens);
    let is_list = ["margin", "padding", "inset", "gap", "border-radius", "border-width"].contains(&name);
    if takes_length(name)
        && (tokens.len() == 1 || is_list)
        && !tokens.iter().any(|t| matches!(t, Token::Function(_)))
    {
        for token in tokens.iter_mut().filter(|t| **t == Token::Number(0.0)) {
            *token = Token::Dimension(0.0, "px".to_owned());
        }
    }
    let text = write_tokens(&tokens);
    if has_references {
        return Some(text);
    }
    let own = name.strip_prefix("-webkit-").unwrap_or(name);
    if matches!(own, "background-image" | "mask-image" | "list-style-image" | "border-image-source")
        && let Some(text) = gradients::specified(&tokens)
    {
        return Some(text);
    }
    if let Some(text) = crate::values::corner_shorthand_text(own, &tokens) {
        return Some(text);
    }
    if let Some(text) = crate::values::border_side_radius_text(own, &tokens) {
        return Some(text);
    }
    if let Some(count) = corner_shape_shorthand(own) {
        let words = parts::words(&text);
        let values: Vec<String> = match (words.len(), count) {
            (1, _) => vec![words[0].to_owned(); count],
            (2, 2) => words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>(),
            (len @ 2..=4, 4) => {
                let pick: &[usize] = match len {
                    2 => &[0, 1, 0, 1],
                    3 => &[0, 1, 2, 1],
                    _ => &[0, 1, 2, 3],
                };
                pick.iter().map(|at| words[*at].to_owned()).collect()
            }
            _ => return Some(text),
        };
        return Some(match count {
            2 => two(values[0].clone(), values[1].clone()),
            _ => four([values[0].clone(), values[1].clone(), values[2].clone(), values[3].clone()]),
        });
    }
    match own {
        "shape-outside"
            if matches!(declarations.first(), Some(Declaration { value: Value::FlowPicture(_), .. })) =>
        {
            return Some(layers::longhand("mask-image", &text).unwrap_or(text));
        }
        "clip-path" | "shape-outside" => {
            shapes::with_units(&mut tokens);
            let usual = if own == "clip-path" { "border-box" } else { "margin-box" };
            return Some(shapes::specified(&tokens, usual));
        }
        "filter" | "backdrop-filter" => return Some(filters::specified(&tokens)),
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
    if own.starts_with("animation") || own.starts_with("transition") {
        return Some(motion::specified(own, text, &declarations));
    }
    let text = layers::longhand(name, &text).unwrap_or(text);
    match declarations.iter().map(|declaration| &declaration.value).collect::<Vec<_>>()[..] {
        [Value::TextBoxTrim(trims), Value::TextBoxEdge(edges)] => {
            return Some(inline::text_box(*trims, *edges));
        }
        [Value::TextBoxEdge(edges)] => return Some(inline::edges(*edges)),
        _ if name == "vertical-align" => {
            let [source, line, shift] = inline::vertical_align_parts(&parts::words(&text));
            return Some(inline::vertical_align(source, line, shift));
        }
        _ => {}
    }
    if parts::is_line(name) {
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

fn border_side_radius_corners(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "border-top-radius" => &[0, 1],
        "border-right-radius" => &[1, 2],
        "border-bottom-radius" => &[3, 2],
        "border-left-radius" => &[0, 3],
        _ => return None,
    })
}

fn corner_shorthand_corners(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "corner-top-left" => &[0],
        "corner-top-right" => &[1],
        "corner-bottom-right" => &[2],
        "corner-bottom-left" => &[3],
        "corner-top" => &[0, 1],
        "corner-right" => &[1, 2],
        "corner-bottom" => &[3, 2],
        "corner-left" => &[0, 3],
        "corner" => &[0, 1, 2, 3],
        _ => return None,
    })
}

fn corner_computed_text(style: &ComputedStyle, corners: &[u8]) -> String {
    let n = corners.len();
    let shapes: Vec<f32> = corners.iter().map(|corner| style.corner_shape(usize::from(*corner))).collect();
    let across: Vec<String> =
        corners.iter().map(|corner| length(&style.border_radius[usize::from(*corner)][0])).collect();
    let down: Vec<String> =
        corners.iter().map(|corner| length(&style.border_radius[usize::from(*corner)][1])).collect();
    let mut written: Vec<String> = Vec::new();
    if shapes.iter().any(|k| *k != 1.0) {
        written.push(compress(shapes.iter().map(|k| shape::corner_shape_text(*k)).collect::<Vec<_>>()));
    }
    let initial = |text: &str| text == "0px";
    if !across.iter().chain(&down).all(|text| initial(text)) {
        let across = compress(across);
        let down = compress(down);
        if n == 1 {
            written.push(if across == down { across } else { format!("{across} {down}") });
        } else if across == down {
            written.push(across);
        } else {
            written.push(format!("{across} / {down}"));
        }
    }
    if written.is_empty() {
        written.push("0px".to_owned());
    }
    written.join(" ")
}

/// How many corner shapes a shorthand sets, if it is one.
fn corner_shape_shorthand(name: &str) -> Option<usize> {
    match name {
        "corner-shape" => Some(4),
        "corner-top-shape"
        | "corner-right-shape"
        | "corner-bottom-shape"
        | "corner-left-shape"
        | "corner-block-start-shape"
        | "corner-block-end-shape"
        | "corner-inline-start-shape"
        | "corner-inline-end-shape" => Some(2),
        _ => None,
    }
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
}

/// Ends the blocks that the end of a style sheet left open.
fn close(tokens: &mut Vec<Token>) {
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
        || name.contains("shrink")
        || matches!(
            name,
            "flex"
                | "order"
                | "z-index"
                | "zoom"
                | "line-height"
                | "scale"
                | "tab-size"
                | "orphans"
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
    let mut out = String::new();
    for token in tokens {
        match token {
            Token::Ident(name) => write_ident(name, &mut out),
            Token::Function(name) => _ = write!(out, "{name}("),
            Token::AtKeyword(name) => _ = write!(out, "@{name}"),
            Token::Hash(name) => _ = write!(out, "#{name}"),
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
        while out.ends_with("  ") || out.ends_with("( ") {
            out.pop();
        }
    }
    out.trim().to_owned()
}

/// At most six digits after the point, and no more than needed.
pub(crate) fn number(n: f32) -> String {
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

fn px(n: f32) -> String {
    format!("{}px", number(n))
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

fn size(size: &Size, auto: &str) -> String {
    match size {
        Size::Auto => auto.to_owned(),
        Size::MinContent => "min-content".to_owned(),
        Size::MaxContent => "max-content".to_owned(),
        Size::FitContent => "fit-content".to_owned(),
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

fn quoted(text: &str) -> String {
    let mut out = String::new();
    write_string(text, &mut out);
    out
}

/// An address in a computed value.
fn url_text(address: &str) -> String {
    let (address, own) = link::written(address);
    format!("url({}{own})", quoted(address))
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
        FontFamily::Named(name) if name.contains(|c: char| !c.is_alphanumeric() && c != '-') => quoted(name),
        FontFamily::Named(name) => name.clone(),
        FontFamily::Serif => "serif".to_owned(),
        FontFamily::SansSerif => "sans-serif".to_owned(),
        FontFamily::Monospace => "monospace".to_owned(),
        FontFamily::Cursive => "cursive".to_owned(),
        FontFamily::Fantasy => "fantasy".to_owned(),
        FontFamily::Math => "math".to_owned(),
        FontFamily::SystemUi => "system-ui".to_owned(),
    }
}

fn image(image: &Image<LengthPercentage>) -> String {
    match image {
        Image::None => "none".to_owned(),
        Image::Url(address) => url_text(address),
        Image::Gradient(gradient) => gradients::text(gradient),
    }
}

fn shadows(shadows: Option<&[Shadow]>, own: Color, is_text: bool) -> String {
    list(shadows.unwrap_or_default(), |s| {
        let mut out = format!(
            "{} {} {} {}",
            color_text(s.color.unwrap_or(own)),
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

fn track(track: &Track<LengthPercentage>) -> String {
    let breadth = |breadth: &Breadth<LengthPercentage>| match breadth {
        Breadth::Fixed(fixed) => length(fixed),
        Breadth::Fraction(n) => format!("{}fr", number(*n)),
        Breadth::MinContent => "min-content".to_owned(),
        Breadth::MaxContent => "max-content".to_owned(),
        Breadth::Auto => "auto".to_owned(),
    };
    if let Some(limit) = &track.limit {
        return format!("fit-content({})", length(limit));
    }
    if track.min == track.max || (track.min == Breadth::Auto && matches!(track.max, Breadth::Fraction(_))) {
        return breadth(&track.max);
    }
    format!("minmax({}, {})", breadth(&track.min), breadth(&track.max))
}

fn template(template: &Template<LengthPercentage>) -> String {
    let mut parts: Vec<String> = template.before.tracks.iter().map(track).collect();
    if let Some(repeated) = &template.repeated {
        let how = if repeated.collapses { "auto-fit" } else { "auto-fill" };
        let inner: Vec<String> = repeated.section.tracks.iter().map(track).collect();
        parts.push(format!("repeat({how}, {})", inner.join(" ")));
    }
    parts.extend(template.after.tracks.iter().map(track));
    if parts.is_empty() { "none".to_owned() } else { parts.join(" ") }
}

fn grid_line(line: &GridLine) -> String {
    let named = |n: i32, name: &Option<std::rc::Rc<str>>| match name {
        Some(name) => format!("{n} {name}"),
        None => n.to_string(),
    };
    match line {
        GridLine::Auto => "auto".to_owned(),
        GridLine::Name(name) => name.to_string(),
        GridLine::Line(n, name) => named(*n, name),
        GridLine::Span(n, name) => format!("span {}", named(i32::from(*n), name)),
    }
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

/// Two or four values written as briefly as the copy rules allow.
pub(crate) fn compress(values: Vec<String>) -> String {
    if let [one] = values.as_slice() {
        return one.clone();
    }
    match <[String; 4]>::try_from(values) {
        Ok(all) => four(all),
        Err(values) => {
            two(values.first().cloned().unwrap_or_default(), values.get(1).cloned().unwrap_or_default())
        }
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

impl ComputedStyle {
    /// The names of all custom properties.
    pub fn custom_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.custom.all().keys().map(|name| name.to_string()).collect();
        names.sort();
        names
    }

    /// The value of `transform` in a box of this size.
    pub fn transform_text(&self, size: [f32; 2]) -> String {
        match &self.transform {
            Some(transform) if !transform.list.is_empty() => transforms::matrix(&transform.list_matrix(size)),
            _ => "none".to_owned(),
        }
    }

    /// The computed value of a property as text. Where the used value counts,
    /// layout has to tell. `None` for properties that do not exist.
    pub fn value_text(&self, name: &str) -> Option<String> {
        if name.starts_with("--") {
            return self.custom.get(name).map(|tokens| write_tokens(tokens));
        }
        if let Some(value) = self.sided(name) {
            return Some(value);
        }
        let word = str::to_owned;
        let on = |is_on: bool, yes: &str, no: &str| (if is_on { yes } else { no }).to_owned();
        let (text, flex, grid, table) = (&self.text, &self.flex, &self.grid, &self.table);
        Some(match name {
            "display" => word(display(self.display)),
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
            "color" => color_text(self.color),
            "background-color" => color_text(self.background_color),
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
                && (own.starts_with("animation") || own.starts_with("transition")) =>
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
            "object-position" => match &self.object_position {
                Some(at) => format!("{} {}", length(&at[0]), length(&at[1])),
                None => word("50% 50%"),
            },
            "font-size" => px(self.font_size),
            "font-weight" => self.font_weight.to_string(),
            "font-style" => on(self.font_style == FontStyle::Italic, "italic", "normal"),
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
            "text-decoration" | "text-decoration-line" => {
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
            "vertical-align" => {
                let align = &self.vertical_align;
                let shift = inline::shift(&align.shift, length);
                inline::vertical_align(inline::source(align.source), inline::baseline(align.line), &shift)
            }
            "baseline-source" => word(inline::source(self.vertical_align.source)),
            "alignment-baseline" => word(inline::baseline(self.vertical_align.line)),
            "baseline-shift" => inline::shift(&self.vertical_align.shift, length),
            "text-box" => inline::text_box(self.text_box_trim, self.text.box_edges),
            "text-box-trim" => word(inline::trim(self.text_box_trim)),
            "text-box-edge" => inline::edges(self.text.box_edges),
            "white-space" => {
                let (spaces, wraps) = (self.white_space.spaces, self.white_space.wraps);
                word(match (spaces, wraps) {
                    (Spaces::Collapse, true) => "normal",
                    (Spaces::Collapse, false) => "nowrap",
                    (Spaces::Preserve, true) => "pre-wrap",
                    (Spaces::Preserve, false) => "pre",
                    (Spaces::PreserveBreaks, true) => "pre-line",
                    (Spaces::PreserveBreaks, false) => "preserve-breaks nowrap",
                    (Spaces::BreakSpaces, true) => "break-spaces",
                    (Spaces::BreakSpaces, false) => "break-spaces nowrap",
                })
            }
            "white-space-collapse" => word(match self.white_space.spaces {
                Spaces::Collapse => "collapse",
                Spaces::PreserveBreaks => "preserve-breaks",
                Spaces::Preserve => "preserve",
                Spaces::BreakSpaces => "break-spaces",
            }),
            "text-wrap-mode" => on(self.white_space.wraps, "wrap", "nowrap"),
            "text-wrap-style" => on(text.balance, "balance", "auto"),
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
            "overflow-wrap" | "word-wrap" => word(match text.overflow_wrap {
                OverflowWrap::Normal => "normal",
                OverflowWrap::BreakWord => "break-word",
                OverflowWrap::Anywhere => "anywhere",
            }),
            "word-break" => word(match text.word_break {
                WordBreak::Normal => "normal",
                WordBreak::BreakAll => "break-all",
                WordBreak::KeepAll => "keep-all",
                WordBreak::BreakWord => "break-word",
            }),
            "line-break" => on(text.breaks_anywhere, "anywhere", "auto"),
            "hyphens" => on(text.hyphens, "manual", "none"),
            "text-justify" => on(text.justifies, "auto", "none"),
            "text-indent" => length(&self.text_indent),
            "text-shadow" => shadows(self.text_shadows.as_deref(), self.color, true),
            "link-parameters" => link::text(self.link_parameters.as_deref()),
            "text-overflow" => on(self.wants_ellipsis, "ellipsis", "clip"),
            "list-style-type" => generated::list_style(&self.list_style),
            "list-style-position" => on(self.list_inside, "inside", "outside"),
            "list-style-image" => self.list_image.as_ref().map_or_else(|| word("none"), |a| url_text(a)),
            "border-collapse" => on(table.collapse, "collapse", "separate"),
            "border-spacing" => two(px(table.spacing[0]), px(table.spacing[1])),
            "caption-side" => on(table.caption_bottom, "bottom", "top"),
            "empty-cells" => on(table.hide_empty, "hide", "show"),
            "table-layout" => on(self.fixed_table, "fixed", "auto"),
            "visibility" if table.collapsed => word("collapse"),
            "visibility" => on(self.visible, "visible", "hidden"),
            "pointer-events" => word(self.pointer_events.name()),
            "user-select" | "-webkit-user-select" => word(self.user_select.name()),
            "color-scheme" => self.color_scheme.text().to_owned(),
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
            "appearance" => on(self.appearance, "auto", "none"),
            "cursor" => word(self.cursor.name()),
            "overflow" => two(word(overflow(self.overflow_x)), word(overflow(self.overflow_y))),
            "overflow-x" => word(overflow(self.overflow_x)),
            "overflow-y" => word(overflow(self.overflow_y)),
            "width" => size(&self.width, "auto"),
            "height" => size(&self.height, "auto"),
            "min-width" => limit(&self.min_width, if self.is_item { "auto" } else { "0px" }),
            "min-height" => limit(&self.min_height, if self.is_item { "auto" } else { "0px" }),
            "max-width" => limit(&self.max_width, "none"),
            "max-height" => limit(&self.max_height, "none"),
            "box-sizing" => on(self.border_box, "border-box", "content-box"),
            "aspect-ratio" => match (self.aspect_ratio.auto, self.aspect_ratio.ratio) {
                (_, None) => word("auto"),
                (true, Some(ratio)) => format!("auto {} / 1", number(ratio)),
                (false, Some(ratio)) => format!("{} / 1", number(ratio)),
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
            "float" => word(match self.float {
                Float::None => "none",
                Float::Left => "left",
                Float::Right => "right",
            }),
            "clear" => word(match (self.clear.left, self.clear.right) {
                (false, false) => "none",
                (true, false) => "left",
                (false, true) => "right",
                (true, true) => "both",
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
            "column-rule-width" => px(self.columns().rule.width),
            "column-rule-style" => word(border_style(self.columns().rule.style)),
            "column-rule-color" => color_text(self.columns().rule.color.unwrap_or(self.color)),
            "column-rule" => {
                let Rule { width, style, color } = self.columns().rule;
                let color = color_text(color.unwrap_or(self.color));
                format!("{} {} {color}", px(width), border_style(style))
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
            "outline-width" => px(self.outline.as_ref().map_or(3.0, |o| o.width)),
            "outline-style" => word(self.outline.as_ref().map_or("none", |o| border_style(o.style))),
            "outline-color" => color_text(self.outline.as_ref().and_then(|o| o.color).unwrap_or(self.color)),
            "outline-offset" => px(self.outline.as_ref().map_or(0.0, |o| o.offset)),
            "font-stretch" => match self.font_stretch {
                // Some have half a percent more.
                n @ (62 | 87 | 112) => format!("{n}.5%"),
                n => format!("{n}%"),
            },
            "font-variant" => {
                let words = FeatureGroup::VARIANTS.map(|group| self.features_text(group));
                let words: Vec<String> = words.into_iter().filter(|word| word != "normal").collect();
                if words.is_empty() { word("normal") } else { words.join(" ") }
            }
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
            "backface-visibility" => {
                on(self.transform.as_ref().is_none_or(|transform| transform.backface), "visible", "hidden")
            }
            "text-underline-offset" => text.underline_offset.as_ref().map_or_else(|| word("auto"), length),
            "text-decoration-thickness" => match self.decoration.as_ref().map(|own| &own.thickness) {
                Some(Thickness::Length(thickness)) => length(thickness),
                Some(Thickness::FromFont) => word("from-font"),
                _ => word("auto"),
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
            "contain-intrinsic-width" | "contain-intrinsic-height" => {
                let size = self.contain_intrinsic[usize::from(name.ends_with("height"))];
                size.map_or_else(|| word("none"), px)
            }
            "isolation" => on(self.isolated, "isolate", "auto"),
            "flex-direction" => word(match (flex.column, flex.reverse) {
                (false, false) => "row",
                (false, true) => "row-reverse",
                (true, false) => "column",
                (true, true) => "column-reverse",
            }),
            "flex-wrap" => word(match flex.wrap {
                FlexWrap::NoWrap => "nowrap",
                FlexWrap::Wrap => "wrap",
                FlexWrap::WrapReverse => "wrap-reverse",
            }),
            "flex-grow" => number(flex.grow),
            "flex-shrink" => number(flex.shrink),
            "flex-basis" => size(&flex.basis, "auto"),
            "order" => flex.order.to_string(),
            "content" => generated::content(self.generated.content.as_deref()),
            "quotes" => generated::quotes(self.quotes.as_deref()),
            "counter-reset" => generated::resets(self.generated.reset.as_deref()),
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
            "row-gap" => length(&flex.row_gap),
            "column-gap" => length(&flex.column_gap),
            "gap" => two(self.value_text("row-gap")?, self.value_text("column-gap")?),
            "grid-template-columns" => template(&grid.columns),
            "grid-template-rows" => template(&grid.rows),
            "grid-auto-columns" if grid.auto_columns.is_empty() => word("auto"),
            "grid-auto-rows" if grid.auto_rows.is_empty() => word("auto"),
            "grid-auto-columns" => grid.auto_columns.iter().map(track).collect::<Vec<_>>().join(" "),
            "grid-auto-rows" => grid.auto_rows.iter().map(track).collect::<Vec<_>>().join(" "),
            "grid-auto-flow" => {
                let direction = if grid.by_column { "column" } else { "row" };
                if grid.dense { format!("{direction} dense") } else { word(direction) }
            }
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
            current: self.color,
            color: &color_text,
            number: &number,
            length: &length,
            string: &quoted,
        };
        self.svg.text(property, &writer)
    }

    /// Properties with a value for each side or corner, and their shorthands.
    fn sided(&self, name: &str) -> Option<String> {
        let sides = |prefix: &str, suffix: &str, value: &dyn Fn(u8) -> String| {
            if name.strip_prefix(prefix).map(|r| r.trim_start_matches('-')) == Some(suffix) {
                return Some(four([0, 1, 2, 3].map(value)));
            }
            let side = name.strip_prefix(prefix)?.strip_prefix('-').unwrap_or(name).strip_suffix(suffix)?;
            let side = side.trim_end_matches('-');
            SIDES.iter().position(|s| *s == side).map(|side| value(side as u8))
        };
        let inset = |side: u8| size(self.inset.get(side), "auto");
        if name == "inset" {
            return Some(four([0, 1, 2, 3].map(inset)));
        }
        if let Some(side) = SIDES.iter().position(|side| *side == name) {
            return Some(inset(side as u8));
        }
        if let Some(corner) = name.strip_prefix("border-").and_then(|n| n.strip_suffix("radius")) {
            let one = |corner: usize| {
                two(length(&self.border_radius[corner][0]), length(&self.border_radius[corner][1]))
            };
            if corner.is_empty() {
                return Some(four([0, 1, 2, 3].map(one)));
            }
            if let Some(index) = CORNERS.iter().position(|c| *c == corner.trim_end_matches('-')) {
                return Some(one(index));
            }
        }
        if let Some(corners) = border_side_radius_corners(name) {
            let across: Vec<String> =
                corners.iter().map(|corner| length(&self.border_radius[usize::from(*corner)][0])).collect();
            let down: Vec<String> =
                corners.iter().map(|corner| length(&self.border_radius[usize::from(*corner)][1])).collect();
            let across = compress(across);
            let down = compress(down);
            return Some(if across == down { across } else { format!("{across} / {down}") });
        }
        if let Some(corners) = corner_shorthand_corners(name) {
            return Some(corner_computed_text(self, corners));
        }
        if name == "corner-shape" {
            let one = |corner: usize| shape::corner_shape_text(self.corner_shape(corner));
            return Some(four([0, 1, 2, 3].map(one)));
        }
        if let Some(side) = name.strip_prefix("corner-").and_then(|n| n.strip_suffix("-shape")) {
            let one = |corner: usize| shape::corner_shape_text(self.corner_shape(corner));
            return match side {
                "top-left" => CORNERS.iter().position(|c| *c == "top-left").map(one),
                "top-right" => CORNERS.iter().position(|c| *c == "top-right").map(one),
                "bottom-right" => CORNERS.iter().position(|c| *c == "bottom-right").map(one),
                "bottom-left" => CORNERS.iter().position(|c| *c == "bottom-left").map(one),
                "top" => Some(two(one(0), one(1))),
                "right" => Some(two(one(1), one(2))),
                "bottom" => Some(two(one(3), one(2))),
                "left" => Some(two(one(0), one(3))),
                _ => None,
            };
        }
        sides("margin", "", &|side| size(self.margin.get(side), "auto"))
            .or_else(|| sides("padding", "", &|side| length(self.padding.get(side))))
            .or_else(|| sides("border", "width", &|side| px(*self.border_width.get(side))))
            .or_else(|| {
                sides("border", "style", &|side| border_style(*self.border_style.get(side)).to_owned())
            })
            .or_else(|| sides("border", "color", &|side| color_text(*self.border_color.get(side))))
    }

    fn features_text(&self, group: FeatureGroup) -> String {
        let features = self.font_options.as_ref().map(|options| options.features[group as usize].as_slice());
        crate::values::font::features_text(group, features.unwrap_or_default())
    }

    /// Properties that are parsed or known but have no effect, so far.
    fn initial_text(&self, name: &str) -> Option<String> {
        Some(
            match name {
                "perspective" | "resize" | "contain" | "grid-template-areas" | "float-reference" => "none",
                "mix-blend-mode" => "normal",
                "will-change" | "touch-action" | "caret-color" | "accent-color" | "columns"
                | "column-count" | "column-width" => "auto",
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
    fn values_are_checked() {
        assert_eq!(value_text("width", "0").as_deref(), Some("0px"));
        assert_eq!(value_text("width", "10px;"), None);
        assert_eq!(value_text("width", "red"), None);
        assert_eq!(value_text("font-family", "Own Font, serif").as_deref(), Some("Own Font, serif"));
        assert!(is_property("margin-top") && !is_property("margin-middle"));
    }

    #[test]
    fn gradients_are_written_the_usual_way() {
        let text = |value| value_text("background-image", value);
        // The default space is left out, for old and new colors alike.
        assert_eq!(
            text("linear-gradient(in srgb, red, blue)").as_deref(),
            Some("linear-gradient(red, blue)")
        );
        assert_eq!(
            text("conic-gradient(from 30deg in oklab, color(srgb 1 0 0), blue)").as_deref(),
            Some("conic-gradient(from 30deg, color(srgb 1 0 0), blue)")
        );
        // The shape comes first, and names are made whole.
        assert_eq!(
            text("linear-gradient(in lab 30deg, red, 50%, blue)").as_deref(),
            Some("linear-gradient(30deg in lab, red, 50%, blue)")
        );
        assert_eq!(
            text("radial-gradient(ellipse 50% 40em in hsl shorter hue, red, blue)").as_deref(),
            Some("radial-gradient(50% 40em in hsl, red, blue)")
        );
        assert_eq!(
            text("linear-gradient(30deg in xyz, red, blue)").as_deref(),
            Some("linear-gradient(30deg in xyz-d65, red, blue)")
        );
    }

    #[test]
    fn corner_shapes_are_shapes_of_superellipses() {
        assert_eq!(value_text("corner-top-left-shape", "bevel").as_deref(), Some("bevel"));
        assert_eq!(
            value_text("corner-shape", "bevel superellipse(2) squircle round").as_deref(),
            Some("bevel superellipse(2) squircle round")
        );
        assert_eq!(value_text("corner-shape", "round round round round").as_deref(), Some("round"));
        assert_eq!(value_text("corner-top-shape", "scoop scoop").as_deref(), Some("scoop"));
        assert_eq!(value_text("corner-top-left-shape", "square 10px"), None);
        let style = lone_style(&declarations_for("corner-shape", "bevel square scoop notch"));
        let computed = |name| style.value_text(name);
        assert_eq!(
            computed("corner-shape").as_deref(),
            Some("superellipse(0) superellipse(infinity) superellipse(-1) superellipse(-infinity)")
        );
        assert_eq!(computed("corner-top-left-shape").as_deref(), Some("superellipse(0)"));
        assert_eq!(computed("corner-bottom-right-shape").as_deref(), Some("superellipse(-1)"));
        assert_eq!(
            computed("corner-bottom-shape").as_deref(),
            Some("superellipse(-infinity) superellipse(-1)")
        );
    }

    #[test]
    fn corners_are_shaped_and_rounded_together() {
        assert_eq!(value_text("corner-top-left", "10px bevel").as_deref(), Some("bevel 10px"));
        assert_eq!(value_text("corner-top-left", "round").as_deref(), Some("0px"));
        assert_eq!(value_text("corner-top-left", "10px / 5px notch").as_deref(), Some("notch 10px 5px"));
        assert_eq!(value_text("corner", "0").as_deref(), Some("0px"));
        assert_eq!(value_text("corner", "bevel").as_deref(), Some("bevel"));
        assert_eq!(
            value_text("corner-top", "10px 20px / 5px bevel scoop").as_deref(),
            Some("bevel scoop 10px 20px / 5px")
        );
        let style = lone_style(&declarations_for("corner-top", "10px 20px / 5px bevel scoop"));
        assert_eq!(
            style.value_text("corner-top").as_deref(),
            Some("superellipse(0) superellipse(-1) 10px 20px / 5px")
        );
        let style = lone_style(&declarations_for("corner-top-left", "4px 2% squircle"));
        assert_eq!(style.value_text("corner-top-left").as_deref(), Some("superellipse(2) 4px 2%"));
        assert_eq!(value_text("border-top-radius", "1px 2% / 3%").as_deref(), Some("1px 2% / 3%"));
        let style = lone_style(&declarations_for("border-top-radius", "10px 10px / 5px 5px"));
        assert_eq!(style.value_text("border-top-radius").as_deref(), Some("10px / 5px"));
    }

    #[test]
    fn media_queries_are_normal() {
        assert_eq!(media_text("(MIN-WIDTH:10px)  and (color)"), "(min-width: 10px) and (color)");
    }
}
