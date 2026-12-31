//! <https://drafts.csswg.org/css-syntax/#parsing>

use super::condition::Condition;
use super::function::Function;
use super::{ContainerQueries, Cursor, MediaQueryList, NavigationRule, Token, tokenize};
use crate::cascade::{Keyframe, Viewport};
use crate::cssom::declared_namespaces;
use crate::selectors::scope::ScopeRule;
use crate::selectors::{
    Namespaces, SelectorList, parse_nested_selectors, parse_scoped_selectors, parse_selectors,
    supports_selector, uses_has,
};
use crate::values::counter_style::{CounterStyle, counter_style};
use crate::values::font::{self, FontFace, FontFeatureValues, FontPalette};
use crate::values::motion::{MotionPart, MotionValues, needs_quotes};
use crate::values::page::{MarginBox, PageSelector, PageSize, page_orientation, page_selectors, page_size};
use crate::values::position_try;
use crate::values::registered::{self, Registration};
use crate::values::timeline::{RangePoint, keyframe_point};
use crate::values::{Declaration, Longhand, Value, parse_property};
use std::collections::HashMap;
use std::rc::Rc;

/// How deeply rules may nest before their contents are ignored.
const MAX_RULE_DEPTH: usize = 128;

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: Rc<SelectorList>,
    pub declarations: Rc<[Declaration]>,
    /// Every enclosing `@media` condition; all must match.
    pub media: Vec<Rc<MediaQueryList>>,
    /// The same for `@container`.
    pub containers: Vec<Rc<ContainerQueries>>,
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    /// The innermost `@scope` around it.
    pub scope: Option<Rc<ScopeRule>>,
    /// Whether it is only for where transitions of something new start:
    /// <https://drafts.csswg.org/css-transitions-2/#defining-before-change-style>
    pub is_starting: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub(crate) rules: Vec<StyleRule>,
    /// Cascade layers in the order they were first named, each as a path from
    /// the outermost: <https://drafts.csswg.org/css-cascade/#layering>
    pub(crate) layers: Vec<Vec<String>>,
    pub(crate) counter_styles: Vec<CounterStyleRule>,
    pub(crate) font_faces: Vec<FontFaceRule>,
    pub(crate) font_palettes: Vec<FontPaletteRule>,
    pub(crate) font_feature_values: Vec<FontFeatureValuesRule>,
    pub(crate) pages: Vec<PageRule>,
    pub(crate) keyframes: Vec<KeyframesRule>,
    pub(crate) position_tries: Vec<PositionTryRule>,
    pub(crate) properties: Vec<PropertyRule>,
    pub(crate) functions: Vec<FunctionRule>,
    pub(crate) view_transitions: Vec<ViewTransitionRule>,
}

#[derive(Clone, Debug)]
pub(crate) struct PropertyRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub registration: Rc<Registration>,
}

impl PropertyRule {
    /// Whether another one says the same in the same windows.
    pub fn is_same(&self, other: &Self) -> bool {
        self.registration == other.registration
            && self.media.len() == other.media.len()
            && self.media.iter().zip(&other.media).all(|(a, b)| Rc::ptr_eq(a, b))
    }
}

/// <https://drafts.csswg.org/css-view-transitions-2/#view-transition-rule>
#[derive(Clone, Debug)]
pub(crate) struct ViewTransitionRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub rule: Rc<NavigationRule>,
}

/// <https://drafts.csswg.org/css-mixins-1/#function-rule>
#[derive(Clone, Debug)]
pub(crate) struct FunctionRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub function: Rc<Function>,
}

/// <https://drafts.csswg.org/css-anchor-position/#fallback-rule>
#[derive(Clone, Debug)]
pub(crate) struct PositionTryRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub name: Rc<str>,
    pub declarations: Rc<[Declaration]>,
}

/// <https://drafts.csswg.org/css-animations/#keyframes>
#[derive(Clone, Debug)]
pub(crate) struct KeyframesRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub name: Rc<str>,
    pub frames: Rc<[Keyframe]>,
}

#[derive(Clone, Debug)]
pub(crate) struct PageRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub selectors: Vec<PageSelector>,
    pub page: Rc<PageDeclarations>,
}

/// What is in an `@page`. Flags tell what is important.
#[derive(Debug, Default)]
pub(crate) struct PageDeclarations {
    pub declarations: Vec<Declaration>,
    pub size: Option<(PageSize, bool)>,
    /// `page-orientation`, as quarters of a turn to the right.
    pub turns: Option<(i8, bool)>,
    pub boxes: Vec<(MarginBox, Vec<Declaration>)>,
}

#[derive(Clone, Debug)]
pub(crate) struct FontPaletteRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub palette: Rc<FontPalette>,
}

#[derive(Clone, Debug)]
pub(crate) struct FontFeatureValuesRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub values: Rc<FontFeatureValues>,
}

#[derive(Clone, Debug)]
pub(crate) struct FontFaceRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub face: Rc<FontFace>,
}

#[derive(Clone, Debug)]
pub(crate) struct CounterStyleRule {
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
    pub media: Vec<Rc<MediaQueryList>>,
    pub name: Rc<str>,
    pub style: Rc<CounterStyle>,
}

/// Reads the contents of a `@font-face` rule.
pub fn parse_font_face(css: &str, absolute: &dyn Fn(&str) -> Option<String>) -> Option<FontFace> {
    let sheet = parse_stylesheet_at(&format!("@font-face {{ {css} }}"), absolute);
    let [rule] = sheet.font_faces.as_slice() else { return None };
    Some((*rule.face).clone())
}

impl Stylesheet {
    fn register(&mut self, rule: registered::PropertyRule, around: &Surroundings) {
        let layer = (!around.layer.is_empty()).then(|| self.layer(&around.layer));
        let (media, registration) = (around.media.clone(), rule.registration.into());
        self.properties.push(PropertyRule { layer, media, registration });
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Its web fonts for a window of this size.
    pub fn font_faces(&self, viewport: Viewport) -> impl Iterator<Item = &Rc<FontFace>> {
        let applies = move |rule: &&FontFaceRule| rule.media.iter().all(|media| media.matches(viewport));
        self.font_faces.iter().filter(applies).map(|rule| &rule.face)
    }
}

/// Every rule around the current one.
#[derive(Clone, Default)]
struct Surroundings {
    media: Vec<Rc<MediaQueryList>>,
    containers: Vec<Rc<ContainerQueries>>,
    layer: Vec<String>,
    /// The selectors of the style rule that this is in:
    /// <https://drafts.csswg.org/css-nesting/>
    parent: Option<Rc<SelectorList>>,
    /// Whether there is a `:has()` in any of them.
    has: bool,
    scope: Option<Rc<ScopeRule>>,
    is_starting: bool,
    depth: usize,
    /// Those of the style sheet.
    namespaces: Rc<Namespaces>,
}

impl Surroundings {
    /// Whether declarations can be here without a rule of their own.
    fn is_nested(&self) -> bool {
        self.parent.is_some() || self.scope.is_some()
    }
}

pub fn parse_stylesheet(css: &str) -> Stylesheet {
    parse_stylesheet_at(css, &|_| None)
}

/// Parses a style sheet whose addresses are relative. `absolute` makes them
/// absolute, or leaves them alone. Those that are only a fragment always mean
/// the document that uses them.
pub fn parse_stylesheet_at(css: &str, absolute: &dyn Fn(&str) -> Option<String>) -> Stylesheet {
    let mut tokens = tokenize(css);
    // Those of namespaces are only names, which stay as they are.
    let namespaces = declared_namespaces(&tokens).into();
    resolve_addresses(&mut tokens, absolute);
    let mut sheet = Stylesheet::default();
    parse_rules(Cursor::new(&tokens), &Surroundings { namespaces, ..Surroundings::default() }, &mut sheet);
    sheet
}

/// Whether a token starts a set of pictures to choose from.
pub(crate) fn is_image_set(token: &Token) -> bool {
    matches!(token, Token::Function(name)
        if ["image-set", "-webkit-image-set"].iter().any(|own| name.eq_ignore_ascii_case(own)))
}

/// Makes the addresses in a value absolute.
pub(crate) fn resolve_addresses(tokens: &mut [Token], absolute: &dyn Fn(&str) -> Option<String>) {
    let absolute =
        |address: &str| if address.is_empty() || address.starts_with('#') { None } else { absolute(address) };
    let mut after_url = false;
    // How deep a value is in parentheses, and where the set of pictures is whose strings are addresses.
    let (mut depth, mut set) = (0_usize, None);
    for token in tokens {
        match token {
            Token::Function(_) | Token::OpenParen => {
                depth += 1;
                if is_image_set(token) {
                    set = Some(depth);
                }
            }
            Token::CloseParen => {
                set = set.filter(|own| *own != depth);
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        if let Token::Url(address) = token
            && let Some(resolved) = absolute(address)
        {
            *address = resolved;
        }
        if let Token::String(address) = token
            && (after_url || set == Some(depth))
            && let Some(resolved) = absolute(address)
        {
            *address = resolved;
        }
        after_url = match token {
            Token::Function(name) => name.eq_ignore_ascii_case("url"),
            Token::Whitespace => after_url,
            _ => false,
        };
    }
}

impl Stylesheet {
    /// Adds a rule with the selectors that it is in.
    fn declare(&mut self, declarations: Vec<Declaration>, around: &Surroundings) {
        if declarations.is_empty() {
            return;
        }
        let selectors = around.parent.clone().unwrap_or_else(|| SelectorList::root().into());
        let layer = (!around.layer.is_empty()).then(|| self.layer(&around.layer));
        let (declarations, media, scope) = (declarations.into(), around.media.clone(), around.scope.clone());
        let (containers, is_starting) = (around.containers.clone(), around.is_starting);
        self.rules.push(StyleRule { selectors, declarations, media, containers, layer, scope, is_starting });
    }

    fn layer(&mut self, path: &[String]) -> usize {
        // Naming an inner layer also names those around it.
        for end in 1..path.len() {
            if !self.layers.iter().any(|known| *known == path[..end]) {
                self.layers.push(path[..end].to_vec());
            }
        }
        self.layers.iter().position(|known| known == path).unwrap_or_else(|| {
            self.layers.push(path.to_vec());
            self.layers.len() - 1
        })
    }
}

/// Reads `a.b` below the layers around it.
pub(crate) fn layer_name(mut cursor: Cursor, around: &[String]) -> Option<Vec<String>> {
    let mut path = around.to_vec();
    cursor.trim();
    loop {
        let Some(Token::Ident(name)) = cursor.next() else { return None };
        path.push(name.clone());
        if cursor.is_empty() {
            return Some(path);
        }
        if !cursor.eat(&Token::Delim('.')) {
            return None;
        }
    }
}

/// Reads the user agent's own counter styles.
pub fn parse_counter_styles(css: &str) -> HashMap<Rc<str>, Rc<CounterStyle>> {
    let tokens = tokenize(css);
    let mut cursor = Cursor::new(&tokens);
    let mut styles = HashMap::new();
    while !cursor.is_empty() {
        cursor.take_until(|t| matches!(t, Token::AtKeyword(_)));
        cursor.next();
        let name = cursor.take_until(|t| *t == Token::OpenCurly);
        cursor.next();
        if let Some((name, style)) = counter_style(name, cursor.block(&Token::CloseCurly), true) {
            styles.insert(name, style.into());
        }
    }
    styles
}

/// Reads rules, and declarations if these are in a style rule:
/// <https://drafts.csswg.org/css-syntax/#consume-block-contents>
fn parse_rules(mut cursor: Cursor, around: &Surroundings, sheet: &mut Stylesheet) {
    // Those since the last rule.
    let mut declarations = Vec::new();
    loop {
        cursor.skip_whitespace();
        if around.is_nested() {
            if cursor.eat(&Token::Semicolon) || parse_declaration(&mut cursor, &mut declarations) {
                continue;
            }
            // Rules come before the declarations after them.
            sheet.declare(std::mem::take(&mut declarations), around);
        }
        match cursor.peek() {
            None => return,
            Some(Token::HtmlComment) => _ = cursor.next(),
            Some(Token::AtKeyword(name)) => {
                cursor.next();
                if name == "property"
                    && let Some(statement) = registered::short_property(&mut cursor)
                {
                    let rule = registered::PropertyRule::short(statement);
                    if let Some(rule) = rule.filter(|_| around.parent.is_none()) {
                        sheet.register(rule, around);
                    }
                    continue;
                }
                let prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
                if cursor.next() != Some(&Token::OpenCurly) {
                    if name == "layer" {
                        // Only sets the order.
                        let paths =
                            prelude.split_commas().into_iter().map(|name| layer_name(name, &around.layer));
                        let paths: Option<Vec<_>> = paths.collect();
                        paths.iter().flatten().for_each(|path| _ = sheet.layer(path));
                    }
                    continue;
                }
                let block = cursor.block(&Token::CloseCurly);
                if around.depth >= MAX_RULE_DEPTH {
                    continue;
                }
                let mut inner = Surroundings { depth: around.depth + 1, ..around.clone() };
                let is_nested = around.parent.is_some();
                let layer = (!around.layer.is_empty()).then(|| sheet.layer(&around.layer));
                match name.as_str() {
                    "counter-style"
                    | "font-palette-values"
                    | "font-feature-values"
                    | "font-face"
                    | "function"
                    | "page"
                    | "position-try"
                    | "keyframes"
                    | "-webkit-keyframes"
                    | "property"
                    | "view-transition"
                        if is_nested =>
                    {
                        continue;
                    }
                    "keyframes" | "-webkit-keyframes" => {
                        if let Some(name) = keyframes_name(prelude) {
                            let (media, frames) = (inner.media, keyframes(block).into());
                            sheet.keyframes.push(KeyframesRule { layer, media, name, frames });
                        }
                        continue;
                    }
                    "function" => {
                        if let Some(function) = Function::parse(prelude, block, &around.namespaces) {
                            let (media, function) = (inner.media, function.into());
                            sheet.functions.push(FunctionRule { layer, media, function });
                        }
                        continue;
                    }
                    "view-transition" => {
                        if let Some(rule) = NavigationRule::parse(prelude, block) {
                            let (media, rule) = (inner.media, rule.into());
                            sheet.view_transitions.push(ViewTransitionRule { layer, media, rule });
                        }
                        continue;
                    }
                    "position-try" => {
                        if let Some(name) = position_try::rule_name(prelude) {
                            let mut declarations = parse_declaration_block(block);
                            declarations.retain(|d| !d.important && position_try::is_allowed(d.property));
                            let (media, declarations) = (inner.media, declarations.into());
                            sheet.position_tries.push(PositionTryRule { layer, media, name, declarations });
                        }
                        continue;
                    }
                    "media" => inner.media.push(Rc::new(MediaQueryList::parse(prelude))),
                    "container" => match ContainerQueries::parse(prelude) {
                        Some(queries) => inner.containers.push(queries.into()),
                        None => continue,
                    },
                    "supports" if is_supported(prelude, &around.namespaces) => {}
                    "starting-style" if prelude.tokens().iter().all(|token| *token == Token::Whitespace) => {
                        inner.is_starting = true;
                    }
                    "scope" => {
                        let Some(scope) = scope_rule(prelude, around) else { continue };
                        // `&` is its root now.
                        (inner.parent, inner.has, inner.scope) = (None, false, Some(scope.into()));
                    }
                    "counter-style" => {
                        if let Some((name, style)) = counter_style(prelude, block, false) {
                            let (media, style) = (inner.media, style.into());
                            sheet.counter_styles.push(CounterStyleRule { layer, media, name, style });
                        }
                        continue;
                    }
                    "font-palette-values" => {
                        if let Some(palette) = font::font_palette(prelude, block) {
                            let (media, palette) = (inner.media, palette.into());
                            sheet.font_palettes.push(FontPaletteRule { layer, media, palette });
                        }
                        continue;
                    }
                    "font-feature-values" => {
                        if let Some(values) = font::font_feature_values(prelude, block) {
                            let (media, values) = (inner.media, values.into());
                            sheet.font_feature_values.push(FontFeatureValuesRule { layer, media, values });
                        }
                        continue;
                    }
                    "property" => {
                        if let Some(rule) = registered::PropertyRule::parse(prelude, block) {
                            sheet.register(rule, around);
                        }
                        continue;
                    }
                    "font-face" => {
                        if let Some(face) = font::font_face(block) {
                            let (media, face) = (inner.media, face.into());
                            sheet.font_faces.push(FontFaceRule { layer, media, face });
                        }
                        continue;
                    }
                    "page" => {
                        if let Some(selectors) = page_selectors(prelude) {
                            let page = page_declarations(block).into();
                            sheet.pages.push(PageRule { layer, media: inner.media, selectors, page });
                        }
                        continue;
                    }
                    "layer" => {
                        let mut empty = prelude;
                        empty.trim();
                        if empty.is_empty() {
                            // No author can write this name.
                            inner.layer.push(format!("({})", sheet.layers.len()));
                        } else {
                            let Some(path) = layer_name(prelude, &around.layer) else { continue };
                            inner.layer = path;
                        }
                        sheet.layer(&inner.layer);
                    }
                    _ => continue,
                }
                parse_rules(block, &inner, sheet);
            }
            Some(_) => {
                let is_nested = around.is_nested();
                let prelude =
                    cursor.take_until(|t| *t == Token::OpenCurly || is_nested && *t == Token::Semicolon);
                match cursor.next() {
                    None => return,
                    Some(Token::Semicolon) => continue,
                    Some(_) => {}
                }
                let block = cursor.block(&Token::CloseCurly);
                let selectors = match &around.parent {
                    Some(parent) => parse_nested_selectors(prelude, parent, around.has, &around.namespaces),
                    None if is_nested => parse_scoped_selectors(prelude, &around.namespaces),
                    None => parse_selectors(prelude, &around.namespaces),
                };
                if let Some(selectors) = selectors
                    && around.depth < MAX_RULE_DEPTH
                {
                    let (has, depth) = (around.has || uses_has(prelude), around.depth + 1);
                    let parent = Some(selectors.into());
                    let inner = Surroundings { parent, has, depth, ..around.clone() };
                    parse_rules(block, &inner, sheet);
                }
            }
        }
    }
}

/// Reads what is in an `@page`.
fn page_declarations(mut cursor: Cursor) -> PageDeclarations {
    let mut page = PageDeclarations::default();
    while !cursor.is_empty() {
        cursor.skip_whitespace();
        if let Some(Token::AtKeyword(name)) = cursor.peek() {
            cursor.next();
            cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
            if cursor.next() == Some(&Token::OpenCurly) {
                let block = cursor.block(&Token::CloseCurly);
                if let Some(place) = MarginBox::named(name) {
                    page.boxes.push((place, parse_declaration_block(block)));
                }
            }
            continue;
        }
        let mut item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        let mut ahead = item;
        let name = ahead.next();
        ahead.skip_whitespace();
        ahead.eat(&Token::Colon);
        let value = ahead.take_until(|t| *t == Token::Delim('!'));
        let important = !ahead.is_empty();
        let is = |other: &str| matches!(name, Some(Token::Ident(name)) if name.eq_ignore_ascii_case(other));
        let beats = |old: Option<bool>| important || old != Some(true);
        if is("size") {
            if let Some((size, _)) = page_size(value)
                && beats(page.size.as_ref().map(|(_, important)| *important))
            {
                page.size = Some((size, important));
            }
        } else if is("page-orientation") {
            if let Some((turns, _)) = page_orientation(value)
                && beats(page.turns.map(|(_, important)| important))
            {
                page.turns = Some((turns, important));
            }
        } else {
            read_declaration(&mut item, &mut page.declarations);
        }
    }
    page
}

pub(crate) fn keyframes_name(mut prelude: Cursor) -> Option<Rc<str>> {
    prelude.trim();
    match prelude.tokens() {
        [Token::String(name)] if !name.is_empty() => Some(name.as_str().into()),
        [Token::Ident(name)] if !needs_quotes(name) => Some(name.as_str().into()),
        _ => None,
    }
}

/// The places in the selector of a keyframe, from 0 to 1 or in a part of a
/// timeline. See [`Keyframe::offset`].
fn keyframe_places(selector: Cursor) -> Option<Vec<(f64, Option<RangePoint>)>> {
    let one = |mut part: Cursor| {
        part.trim();
        match part.tokens() {
            [Token::Ident(word)] if word.eq_ignore_ascii_case("from") => Some((0.0, None)),
            [Token::Ident(word)] if word.eq_ignore_ascii_case("to") => Some((1.0, None)),
            [Token::Percentage(n)] if (0.0..=100.0).contains(n) => Some((f64::from(*n) / 100.0, None)),
            _ => Some((f64::INFINITY, Some(keyframe_point(part)?))),
        }
    };
    selector.split_commas().into_iter().map(one).collect()
}

/// The keyframes in a block, in order.
fn keyframes(mut cursor: Cursor) -> Vec<Keyframe> {
    let mut frames: Vec<Keyframe> = Vec::new();
    while !cursor.is_empty() {
        let selector = cursor.take_until(|t| *t == Token::OpenCurly);
        if cursor.next().is_none() {
            break;
        }
        let block = cursor.block(&Token::CloseCurly);
        let Some(places) = keyframe_places(selector) else { continue };
        let mut declarations = parse_declaration_block(block);
        // These are about the keyframe itself.
        let (mut easing, mut composite) = (None, None);
        declarations.retain(|declaration| match (&declaration.value, declaration.property) {
            _ if declaration.important => false,
            (Value::Motion(values), Longhand::Motion(part)) => {
                match (&**values, part) {
                    (MotionValues::Easings(all), MotionPart::Easing) => easing = all.first().cloned(),
                    (MotionValues::Composites(all), _) => composite = all.first().copied(),
                    _ => {}
                }
                false
            }
            (_, Longhand::Motion(_)) => false,
            _ => true,
        });
        for (offset, range) in places {
            // Which of those with a range come first is only known later.
            let known = frames.iter_mut().find(|frame| {
                range.is_none()
                    && (frame.offset, &frame.easing, frame.composite) == (offset, &easing, composite)
            });
            if let Some(known) = known {
                known.declarations = known.declarations.iter().chain(&declarations).cloned().collect();
                continue;
            }
            let (easing, declarations) = (easing.clone(), declarations.as_slice().into());
            frames.push(Keyframe { offset, range, easing, composite, declarations });
        }
    }
    frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    frames
}

/// Reads `(.start) to (.end)`, which may each be missing.
fn scope_rule(prelude: Cursor, around: &Surroundings) -> Option<ScopeRule> {
    let parent = around.parent.as_ref().map(|parent| (parent, around.has));
    let [start, end] = scope_selectors(prelude, parent, around.scope.is_some(), &around.namespaces)?;
    Some(ScopeRule { start, end, outer: around.scope.clone() })
}

/// The selectors in the prelude of an `@scope`, which may be in a rule with
/// selectors, or in another scope.
pub fn scope_selectors(
    prelude: Cursor,
    parent: Option<(&Rc<SelectorList>, bool)>,
    is_scoped: bool,
    namespaces: &Namespaces,
) -> Option<[Option<SelectorList>; 2]> {
    let [start, end] = scope_parts(prelude)?;
    let start = start.map(|start| match parent {
        Some((parent, has)) => parse_nested_selectors(start, parent, has, namespaces),
        None if is_scoped => parse_scoped_selectors(start, namespaces),
        None => parse_selectors(start, namespaces),
    });
    let plain = |list: Option<Option<SelectorList>>| match list {
        Some(list) => list.filter(SelectorList::is_plain).map(Some),
        None => Some(None),
    };
    Some([plain(start)?, plain(end.map(|end| parse_scoped_selectors(end, namespaces)))?])
}

/// What is in the parentheses of `(.start) to (.end)`.
pub fn scope_parts(mut prelude: Cursor) -> Option<[Option<Cursor>; 2]> {
    prelude.trim();
    let start = prelude.eat(&Token::OpenParen).then(|| prelude.block(&Token::CloseParen));
    prelude.skip_whitespace();
    let mut end = None;
    if let Some(Token::Ident(word)) = prelude.peek()
        && word.eq_ignore_ascii_case("to")
    {
        prelude.next();
        prelude.skip_whitespace();
        if !prelude.eat(&Token::OpenParen) {
            return None;
        }
        end = Some(prelude.block(&Token::CloseParen));
        prelude.skip_whitespace();
    }
    prelude.is_empty().then_some([start, end])
}

/// What `CSS.supports` says about a condition, which may be a declaration
/// without the parentheses around it.
pub fn supports(condition: &str) -> bool {
    let is_so = |text: &str| is_supported(Cursor::new(&tokenize(text)), &Namespaces::default());
    is_so(condition) || is_so(&format!("({condition})"))
}

/// The rules that do something here.
const AT_RULES: [&str; 19] = [
    "container",
    "counter-style",
    "font-face",
    "font-feature-values",
    "font-palette-values",
    "function",
    "import",
    "keyframes",
    "-webkit-keyframes",
    "layer",
    "media",
    "namespace",
    "page",
    "position-try",
    "property",
    "scope",
    "starting-style",
    "supports",
    "view-transition",
];

/// <https://drafts.csswg.org/css-conditional/#at-supports>
pub(crate) fn is_supported(prelude: Cursor, namespaces: &Namespaces) -> bool {
    let test = |function: Option<&str>, mut body: Cursor| match function {
        None => {
            let mut rest = body;
            rest.take_until(|t| *t == Token::Semicolon);
            Some(rest.is_empty() && !parse_declaration_block(body).is_empty())
        }
        Some("selector") => {
            body.trim();
            Some(supports_selector(body, namespaces))
        }
        Some(name @ ("font-tech" | "font-format")) => {
            body.trim();
            // Rules for fonts can also have lists of these, or text.
            let is_name = matches!(body.tokens(), [Token::Ident(_)]);
            let is_known = if name == "font-tech" { font::is_known_tech } else { font::is_known_format };
            Some(is_name && is_known(body))
        }
        // <https://drafts.csswg.org/css-conditional-5/#typedef-supports-at-rule-fn>
        Some("at-rule") => {
            body.trim();
            let is_known = |name: &str| AT_RULES.iter().any(|own| name.eq_ignore_ascii_case(own));
            Some(matches!(body.tokens(), [Token::AtKeyword(name)] if is_known(name)))
        }
        // <https://drafts.csswg.org/css-conditional-5/#support-definition-named-features>
        Some("named-feature") => {
            body.trim();
            Some(
                matches!(body.tokens(), [Token::Ident(name)] if name == "anchor-position-follows-transforms"),
            )
        }
        // What nobody knows is not there, which is an answer.
        Some(_) => Some(false),
    };
    Condition::parse(prelude, &test).and_then(|c| c.evaluate(&|supported| *supported)) == Some(true)
}

/// Parses the contents of a `style` attribute.
pub fn parse_declarations(css: &str) -> Vec<Declaration> {
    parse_declaration_block(Cursor::new(&tokenize(css)))
}

fn parse_declaration_block(mut cursor: Cursor) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    while !cursor.is_empty() {
        let mut item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        read_declaration(&mut item, &mut declarations);
    }
    declarations
}

/// Reads up to the semicolon if that is a declaration and not a rule.
fn parse_declaration(cursor: &mut Cursor, out: &mut Vec<Declaration>) -> bool {
    let Some(Token::Ident(name)) = cursor.peek() else { return false };
    let mut ahead = *cursor;
    // Only custom properties can have blocks in them.
    let is_custom = name.starts_with("--");
    let mut item = ahead.take_until(|t| *t == Token::Semicolon || !is_custom && *t == Token::OpenCurly);
    if ahead.peek() == Some(&Token::OpenCurly) {
        // A value may also be only a block.
        let mut start = item;
        start.next();
        start.trim();
        if start.tokens() != [Token::Colon] {
            return false;
        }
        item = *cursor;
        ahead.next();
        ahead.block(&Token::CloseCurly);
        ahead.skip_whitespace();
        if !matches!(ahead.peek(), None | Some(Token::Semicolon)) {
            return false;
        }
        item = item.take_until(|t| *t == Token::Semicolon);
    }
    read_declaration(&mut item, out);
    *cursor = ahead;
    true
}

pub(crate) fn read_declaration(item: &mut Cursor, out: &mut Vec<Declaration>) {
    item.skip_whitespace();
    let Some(Token::Ident(name)) = item.next() else { return };
    item.skip_whitespace();
    if !item.eat(&Token::Colon) {
        return;
    }
    let value = item.take_until(|t| *t == Token::Delim('!'));
    let important = item.next().is_some();
    if important {
        item.trim();
        let is_word =
            matches!(item.next(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("important"));
        if !is_word || !item.is_empty() {
            return;
        }
    }
    parse_property(name, value, important, out);
}
