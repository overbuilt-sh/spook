//! The rules of a style sheet as scripts see them:
//! <https://drafts.csswg.org/cssom/#css-rules>

use super::{
    DeclarationText, declarations_in, list, media_text, quoted, write_ident, write_string, write_tokens,
};
use crate::cascade::CounterStyles;
use crate::selectors::{
    Namespaces, SelectorList, parse_nested_selectors, parse_nth, parse_scoped_selectors, parse_selectors,
    uses_has,
};
use crate::syntax::function::{Function, Parameter, descriptor};
use crate::syntax::{
    ContainerQueries, Cursor, NavigationRule, Token, keyframes_name, layer_name, scope_parts,
    scope_selectors, tokenize, tokenize_with_starts,
};
use crate::values::container::is_container_name;
use crate::values::counter_style;
use crate::values::font::{self, FontFeatureValues, NamedValues, font_feature_values};
use crate::values::motion::needs_quotes;
use crate::values::page::{MarginBox, PageSelector, page_orientation, page_selectors, page_size};
use crate::values::position_try;
use crate::values::registered::{PropertyRule, Syntax, short_property};
use crate::values::timeline::{keyframe_point, keyframe_point_text};
use spook_dom::Namespace;
use std::fmt::Write;
use std::rc::Rc;

/// How deeply rules may nest before their contents are ignored.
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    Style,
    Import,
    Namespace,
    Media,
    Supports,
    Container,
    Layer,
    /// `@layer a, b;`
    LayerStatement,
    Scope,
    StartingStyle,
    FontFace,
    CounterStyle,
    FontPaletteValues,
    FontFeatureValues,
    /// What the names of one kind of features stand for, in the rule above.
    FeatureValues,
    /// `@property`
    Property,
    PositionTry,
    Keyframes,
    Keyframe,
    Page,
    /// A box in the margin of a page.
    Margin,
    /// Declarations of a style rule that come after a rule in it.
    NestedDeclarations,
    /// `@function`
    Function,
    /// What the body of a function sets.
    FunctionDeclarations,
    /// `@view-transition`
    ViewTransition,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleText {
    pub kind: RuleKind,
    /// What is before the block: selectors, a condition or a name.
    pub prelude: String,
    pub declarations: Vec<DeclarationText>,
    pub rules: Vec<RuleText>,
    /// The rule as it was written. Those inside of others do not have it.
    pub source: String,
}

/// The parts of `@import`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportText {
    pub address: String,
    /// Empty for a layer without a name.
    pub layer: Option<String>,
    pub supports: Option<String>,
    pub media: String,
}

/// What the prelude of an `@function` says.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionText {
    pub name: String,
    /// Each with its type and its default.
    pub parameters: Vec<(String, String, Option<String>)>,
    pub returns: String,
}

/// What a rule is in.
#[derive(Clone, Default)]
struct Around {
    parent: Option<Rc<SelectorList>>,
    has: bool,
    /// Whether it is directly in an `@scope`, and in no style rule in that.
    is_scoped: bool,
    /// Whether it is in an `@page`.
    is_paged: bool,
    /// Whether it is in an `@function`.
    is_function: bool,
    depth: usize,
    /// Those of the style sheet.
    namespaces: Rc<Namespaces>,
}

impl Around {
    fn is_nested(&self) -> bool {
        self.parent.is_some() || self.is_scoped
    }

    fn selectors(&self, prelude: Cursor) -> Option<SelectorList> {
        match &self.parent {
            Some(parent) => parse_nested_selectors(prelude, parent, self.has, &self.namespaces),
            None if self.is_scoped => parse_scoped_selectors(prelude, &self.namespaces),
            None => parse_selectors(prelude, &self.namespaces),
        }
    }

    /// Takes in what a rule declares. Returns whether others can still declare
    /// namespaces after it.
    fn declare(&mut self, rule: &RuleText) -> bool {
        if rule.kind == RuleKind::Namespace
            && let Some((prefix, address)) = namespace_text(&rule.prelude)
        {
            Rc::make_mut(&mut self.namespaces).declare(prefix, &address);
        }
        matches!(rule.kind, RuleKind::Import | RuleKind::LayerStatement | RuleKind::Namespace)
    }

    /// A rule of a style sheet that starts with these declarations, as
    /// [`namespace_rules`] gives them.
    fn with(namespaces: &str) -> Self {
        let namespaces = declared_namespaces(&tokenize(namespaces)).into();
        Self { namespaces, ..Self::default() }
    }
}

/// What [`inner_rule_text`] gets for a rule that is in an `@scope`.
pub const SCOPED: &str = "@scope";

/// The same for a rule that is in an `@page`.
pub const PAGED: &str = "@page";

/// The same for a rule that is in an `@function`.
pub const IN_FUNCTION: &str = "@function";

/// The text of a string without its quotes.
pub fn unquoted(text: &str) -> String {
    match tokenize(text).as_slice() {
        [Token::String(text)] => text.clone(),
        _ => text.to_owned(),
    }
}

/// The rules of a style sheet that are valid.
pub fn rule_texts(css: &str) -> Vec<RuleText> {
    let (tokens, starts) = tokenize_with_starts(css);
    let mut cursor = Cursor::new(&tokens);
    let mut rules = Vec::new();
    let (mut around, mut is_early) = (Around::default(), true);
    let index = |cursor: &Cursor| tokens.len() - cursor.tokens().len();
    let place = |cursor: &Cursor| starts.get(index(cursor)).copied().unwrap_or(css.len());
    loop {
        while matches!(cursor.peek(), Some(Token::Whitespace | Token::HtmlComment)) {
            cursor.next();
        }
        if cursor.is_empty() {
            return rules;
        }
        let (start, first) = (place(&cursor), index(&cursor));
        if let Some(mut rule) = read_rule(&mut cursor, &around) {
            if rule.kind == RuleKind::Namespace && !is_early {
                continue;
            }
            is_early &= around.declare(&rule);
            // Only the last one can lack its end.
            if !cursor.is_empty() || is_closed(&tokens[first..]) {
                rule.source = css.get(start..place(&cursor)).unwrap_or_default().to_owned();
            }
            rules.push(rule);
        }
    }
}

/// The namespaces that a style sheet declares. Only rules that are not valid,
/// imports and names of layers can be before that:
/// <https://drafts.csswg.org/css-namespaces/#syntax>
pub(crate) fn declared_namespaces(tokens: &[Token]) -> Namespaces {
    let mut around = Around::default();
    if tokens.iter().any(|token| matches!(token, Token::AtKeyword(name) if name == "namespace")) {
        let mut cursor = Cursor::new(tokens);
        loop {
            while matches!(cursor.peek(), Some(Token::Whitespace | Token::HtmlComment)) {
                cursor.next();
            }
            if cursor.is_empty() {
                break;
            }
            if let Some(rule) = read_rule(&mut cursor, &around)
                && !around.declare(&rule)
            {
                break;
            }
        }
    }
    Rc::unwrap_or_clone(around.namespaces)
}

/// Rules that declare the namespaces of a style sheet again, for what is taken
/// out of it or put into another rule.
pub fn namespace_rules(css: &str) -> String {
    // Most style sheets have none, and need not be read twice for it.
    let may_have_any = |pair: &[u8]| matches!(pair, [b'@', b'n' | b'N' | b'\\']);
    if !css.as_bytes().windows(2).any(may_have_any) {
        return String::new();
    }
    let namespaces = declared_namespaces(&tokenize(css));
    let one = |(prefix, namespace): (Option<&str>, &Namespace)| {
        let prelude = write_namespace(prefix, namespace.uri().unwrap_or_default());
        write_rule(RuleKind::Namespace, &prelude, &[], &[])
    };
    namespaces.all().map(one).collect()
}

/// The rule that is all of a text, if it is one:
/// <https://drafts.csswg.org/css-syntax/#parse-a-rule>
pub fn rule_text(css: &str) -> Option<RuleText> {
    whole_rule(css, &Around::default())
}

/// The same for a rule of a style sheet with these [`namespace_rules`].
pub fn rule_text_with(css: &str, namespaces: &str) -> Option<RuleText> {
    whole_rule(css, &Around::with(namespaces))
}

/// The same for a rule inside of another one. `parent` has the selectors of
/// the style rule around it, if there is one. Then the text can also be only
/// declarations.
pub fn inner_rule_text(css: &str, parent: Option<&str>, namespaces: &str) -> Option<RuleText> {
    let around = Around { depth: 1, ..Around::with(namespaces) };
    let Some(parent) = parent else { return whole_rule(css, &around) };
    let around = inside(parent, around)?;
    if around.is_paged {
        return whole_rule(css, &around);
    }
    whole_rule(css, &around).or_else(|| {
        let tokens = tokenize(css);
        if around.is_function {
            let mut rules = read_function(Cursor::new(&tokens), &around);
            return rules
                .pop()
                .filter(|rule| rules.is_empty() && rule.kind == RuleKind::FunctionDeclarations);
        }
        let (declarations, rules) = read_block(Cursor::new(&tokens), &around);
        (rules.is_empty() && !declarations.is_empty()).then(|| nested(declarations))
    })
}

fn inside(parent: &str, around: Around) -> Option<Around> {
    if parent == SCOPED {
        return Some(Around { is_scoped: true, ..around });
    }
    if parent == PAGED {
        return Some(Around { is_paged: true, ..around });
    }
    if parent == IN_FUNCTION {
        return Some(Around { is_function: true, ..around });
    }
    let tokens = tokenize(parent);
    let parent = parse_selectors(Cursor::new(&tokens), &around.namespaces)?;
    Some(Around { parent: Some(parent.into()), has: uses_has(Cursor::new(&tokens)), ..around })
}

fn whole_rule(css: &str, around: &Around) -> Option<RuleText> {
    let tokens = tokenize(css);
    let mut cursor = Cursor::new(&tokens);
    cursor.skip_whitespace();
    let mut rule = read_rule(&mut cursor, around)?;
    cursor.skip_whitespace();
    // Others can only follow the text if it does not end within something.
    if is_closed(&tokens) {
        css.trim().clone_into(&mut rule.source);
    }
    cursor.is_empty().then_some(rule)
}

/// Whether a rule ends by itself, and not only because the text does.
fn is_closed(tokens: &[Token]) -> bool {
    let depth = tokens.iter().fold(0_i32, |depth, token| match token {
        Token::OpenCurly | Token::OpenSquare | Token::OpenParen | Token::Function(_) => depth + 1,
        Token::CloseCurly | Token::CloseSquare | Token::CloseParen => depth - 1,
        _ => depth,
    });
    let last = tokens.iter().rev().find(|token| **token != Token::Whitespace);
    depth == 0 && matches!(last, Some(Token::CloseCurly | Token::Semicolon))
}

/// The selectors of a style rule as scripts see them, or `None` if they are
/// not valid.
/// `parent` and `namespaces` are as in [`inner_rule_text`].
pub fn selector_text(selectors: &str, parent: Option<&str>, namespaces: &str) -> Option<String> {
    let tokens = tokenize(selectors);
    let cursor = Cursor::new(&tokens);
    let mut around = Around::with(namespaces);
    if let Some(parent) = parent {
        around = inside(parent, around)?;
    }
    around.selectors(cursor)?;
    Some(write_selectors(cursor, around.parent.is_some(), Types::Outer(&around.namespaces)))
}

/// Reads one rule of `@keyframes`, and nothing else.
pub fn keyframe_text(css: &str) -> Option<RuleText> {
    let tokens = tokenize(css);
    let mut cursor = Cursor::new(&tokens);
    cursor.take_until(|t| matches!(t, Token::OpenCurly));
    cursor.next()?;
    cursor.block(&Token::CloseCurly);
    cursor.trim();
    if !cursor.is_empty() {
        return None;
    }
    let mut rules = rule_text(&format!("@keyframes a {{ {css} }}"))?.rules;
    rules.pop().filter(|_| rules.is_empty())
}

/// A selector of a rule in `@keyframes`, such as `from, 50%`.
pub fn keyframe_selector_text(selector: &str) -> Option<String> {
    write_keyframe_selector(Cursor::new(&tokenize(selector)))
}

/// Reads a rule, and nothing else of the text around it.
fn read_rule(cursor: &mut Cursor, around: &Around) -> Option<RuleText> {
    let is_nested = around.is_nested();
    let depth = around.depth + 1;
    if let Some(Token::AtKeyword(name)) = cursor.peek() {
        cursor.next();
        let is_known = !around.is_function || matches!(name.as_str(), "media" | "supports" | "container");
        if name == "property"
            && let Some(statement) = short_property(cursor)
        {
            let is_allowed = is_known && !is_nested && !around.is_paged && depth <= MAX_DEPTH;
            return PropertyRule::short(statement).filter(|_| is_allowed).map(property_rule);
        }
        let mut prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
        prelude.trim();
        if cursor.next() != Some(&Token::OpenCurly) {
            let (kind, prelude) = match name.as_str() {
                _ if !is_known => return None,
                "layer" if prelude.split_commas().into_iter().all(|name| layer_name(name, &[]).is_some()) => {
                    (RuleKind::LayerStatement, write_tokens(prelude.tokens()))
                }
                "import" if !is_nested && around.depth == 0 => {
                    (RuleKind::Import, write_import(&import_parts(prelude)?))
                }
                "namespace" if !is_nested && around.depth == 0 => {
                    let (prefix, address) = namespace_parts(prelude)?;
                    (RuleKind::Namespace, write_namespace(prefix.as_deref(), &address))
                }
                _ => return None,
            };
            return Some(rule(kind, prelude));
        }
        let block = cursor.block(&Token::CloseCurly);
        if depth > MAX_DEPTH || !is_known {
            return None;
        }
        if around.is_paged {
            let is_box = prelude.is_empty() && MarginBox::named(name).is_some();
            let declarations = declarations_in(block);
            let found = RuleText { declarations, ..rule(RuleKind::Margin, name.to_ascii_lowercase()) };
            return is_box.then_some(found);
        }
        let text = write_tokens(prelude.tokens());
        let (kind, prelude) = match name.as_str() {
            "media" => (RuleKind::Media, media_text(&text)),
            "supports" => (RuleKind::Supports, text),
            "container" => {
                ContainerQueries::parse(prelude)?;
                (RuleKind::Container, write_queries(prelude))
            }
            "layer" if prelude.is_empty() || layer_name(prelude, &[]).is_some() => (RuleKind::Layer, text),
            "starting-style" if prelude.is_empty() => (RuleKind::StartingStyle, text),
            "scope" => (RuleKind::Scope, write_scope(prelude, around)?),
            "font-face"
            | "counter-style"
            | "font-palette-values"
            | "font-feature-values"
            | "page"
            | "property"
            | "position-try"
            | "function"
            | "view-transition"
            | "keyframes"
            | "-webkit-keyframes"
                if is_nested =>
            {
                return None;
            }
            "font-face" => (RuleKind::FontFace, String::new()),
            "counter-style" => {
                let name = counter_style::rule_name(prelude, false)?;
                (RuleKind::CounterStyle, CounterStyles::usual_name(&name).to_string())
            }
            "page" => (RuleKind::Page, write_page_selectors(prelude)?),
            "font-palette-values" => (RuleKind::FontPaletteValues, text),
            "font-feature-values" => {
                return Some(feature_values_rule(font_feature_values(prelude, block)?));
            }
            "property" => {
                return Some(property_rule(PropertyRule::parse(prelude, block)?));
            }
            "function" => (RuleKind::Function, write_function(&Function::declared(prelude)?)),
            "view-transition" => {
                let declarations = navigation_declarations(NavigationRule::parse(prelude, block)?);
                return Some(RuleText { declarations, ..rule(RuleKind::ViewTransition, String::new()) });
            }
            "position-try" => {
                position_try::rule_name(prelude)?;
                (RuleKind::PositionTry, text)
            }
            "keyframes" | "-webkit-keyframes" => (RuleKind::Keyframes, keyframes_name(prelude)?.to_string()),
            _ => return None,
        };
        let mut found = rule(kind, prelude);
        match kind {
            RuleKind::Keyframes => found.rules = read_keyframes(block),
            RuleKind::Function => {
                let namespaces = around.namespaces.clone();
                let inner = Around { is_function: true, depth, namespaces, ..Around::default() };
                found.rules = read_function(block, &inner);
            }
            RuleKind::Media
            | RuleKind::Supports
            | RuleKind::Container
            | RuleKind::Layer
            | RuleKind::StartingStyle => {
                let (declarations, rules) = read_block(block, &Around { depth, ..around.clone() });
                if !declarations.is_empty() {
                    found.rules.push(nested(declarations));
                }
                found.rules.extend(rules);
            }
            RuleKind::Scope => {
                let namespaces = around.namespaces.clone();
                let inner = Around { is_scoped: true, depth, namespaces, ..Around::default() };
                let (declarations, rules) = read_block(block, &inner);
                if !declarations.is_empty() {
                    found.rules.push(nested(declarations));
                }
                found.rules.extend(rules);
            }
            RuleKind::Page => (found.declarations, found.rules) = read_page(block),
            RuleKind::PositionTry => {
                found.declarations = declarations_in(block);
                found.declarations.retain(|d| !d.important && position_try::is_allowed_name(&d.name));
            }
            _ => found.declarations = read_descriptors(kind, block),
        }
        return Some(found);
    }
    let prelude = cursor.take_until(|t| *t == Token::OpenCurly || is_nested && *t == Token::Semicolon);
    if cursor.next() != Some(&Token::OpenCurly) {
        return None;
    }
    let block = cursor.block(&Token::CloseCurly);
    if depth > MAX_DEPTH || around.is_paged || around.is_function {
        return None;
    }
    let selectors = around.selectors(prelude)?;
    let has = around.has || uses_has(prelude);
    let namespaces = around.namespaces.clone();
    let text = write_selectors(prelude, around.parent.is_some(), Types::Outer(&namespaces));
    let mut found = rule(RuleKind::Style, text);
    (found.declarations, found.rules) = read_block(
        block,
        &Around { parent: Some(selectors.into()), has, depth, namespaces, ..Around::default() },
    );
    Some(found)
}

fn property_rule(PropertyRule { registration, syntax }: PropertyRule) -> RuleText {
    let initial = registration.initial.as_deref();
    let initial = initial.map(|tokens| ("initial-value", write_tokens(tokens).trim().to_owned()));
    let declarations =
        [("syntax", write_tokens(&[Token::String(syntax)])), ("inherits", registration.inherits.to_string())];
    let declarations = declarations.into_iter().chain(initial);
    RuleText {
        declarations: declarations
            .map(|(name, value)| DeclarationText { name: name.to_owned(), value, important: false })
            .collect(),
        ..rule(RuleKind::Property, registration.name.to_string())
    }
}

fn navigation_declarations(NavigationRule { is_auto, types }: NavigationRule) -> Vec<DeclarationText> {
    let navigation = is_auto.map(|is_auto| if is_auto { "auto" } else { "none" }.to_owned());
    let types = types.map(|types| match types.as_slice() {
        [] => "none".to_owned(),
        types => {
            let word = |word: &String| write_tokens(&[Token::Ident(word.clone())]);
            types.iter().map(word).collect::<Vec<_>>().join(" ")
        }
    });
    let both = [("navigation", navigation), ("types", types)].into_iter();
    both.filter_map(|(name, value)| {
        Some(DeclarationText { name: name.to_owned(), value: value?, important: false })
    })
    .collect()
}

/// The types that the text of a descriptor has.
pub fn navigation_types_of(text: &str) -> Vec<String> {
    let tokens = tokenize(text);
    let names = tokens.iter().filter_map(|token| match token {
        Token::Ident(name) if !name.eq_ignore_ascii_case("none") => Some(name.to_string()),
        _ => None,
    });
    names.collect()
}

fn feature_values_rule(values: FontFeatureValues) -> RuleText {
    let declaration = |(name, values): &NamedValues| DeclarationText {
        name: name.to_string(),
        value: values.iter().map(u32::to_string).collect::<Vec<_>>().join(" "),
        important: false,
    };
    let blocks = values.blocks.iter().map(|(kind, values)| RuleText {
        declarations: values.iter().map(declaration).collect(),
        ..rule(RuleKind::FeatureValues, kind.word().to_owned())
    });
    let rules = blocks.collect();
    RuleText { rules, ..rule(RuleKind::FontFeatureValues, write_families(&values.families)) }
}

fn write_families(names: &[String]) -> String {
    let is_plain = |name: &str| name.chars().all(|c| c.is_alphanumeric() || c == '-');
    list(names, |name| if is_plain(name) { name.clone() } else { quoted(name) })
}

/// The fonts of a `@font-feature-values` rule as they are written, if they are
/// valid.
pub fn feature_families_text(text: &str) -> Option<String> {
    font::families(Cursor::new(&tokenize(text))).map(|names| write_families(&names))
}

/// The queries of an `@container`.
fn write_queries(prelude: Cursor) -> String {
    let query = |query: Cursor| {
        container_query(query).map(|part| part.unwrap_or_default()).join(" ").trim().to_owned()
    };
    prelude.split_commas().into_iter().map(query).collect::<Vec<_>>().join(", ")
}

/// The name and the condition of a query.
fn container_query(mut query: Cursor) -> [Option<String>; 2] {
    query.trim();
    let mut ahead = query;
    let name = match ahead.next() {
        Some(Token::Ident(name)) if is_container_name(name) => {
            query = ahead;
            query.skip_whitespace();
            Some(write_tokens(&[Token::Ident(name.clone())]))
        }
        _ => None,
    };
    [name, (!query.is_empty()).then(|| condition_text(query))]
}

/// A condition without spaces where they do not matter.
fn condition_text(mut condition: Cursor) -> String {
    let mut out = String::new();
    while let Some(token) = condition.next() {
        match token {
            Token::OpenParen => {
                let mut inner = condition.block(&Token::CloseParen);
                inner.trim();
                let is_nested = matches!(inner.peek(), Some(Token::OpenParen | Token::Function(_)))
                    || matches!(inner.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("not"));
                let text = match is_nested && !inner.tokens().iter().any(|t| matches!(t, Token::Delim(_))) {
                    true => condition_text(inner),
                    false => feature_text(inner),
                };
                out.push('(');
                out.push_str(&text);
                out.push(')');
            }
            Token::Function(name) if name.eq_ignore_ascii_case("style") => {
                let mut inner = condition.block(&Token::CloseParen);
                inner.trim();
                // This has a feature right in it, or conditions about them.
                let is_feature = match inner.peek() {
                    Some(Token::Ident(word)) => !word.eq_ignore_ascii_case("not"),
                    first => first != Some(&Token::OpenParen),
                };
                let text = if is_feature { feature_text(inner) } else { condition_text(inner) };
                _ = write!(out, "style({text})");
            }
            Token::Whitespace => out.push(' '),
            token => out.push_str(&write_tokens(std::slice::from_ref(token))),
        }
    }
    out.trim().to_owned()
}

/// What is in the parentheses around a feature.
fn feature_text(mut feature: Cursor) -> String {
    let is_custom = matches!(feature.peek(), Some(Token::Ident(name)) if name.starts_with("--"));
    let mut out = String::new();
    let mut is_value = false;
    while let Some(token) = feature.next() {
        match token {
            Token::Colon if !is_value => {
                is_value = true;
                feature.skip_whitespace();
                out.truncate(out.trim_end().len());
                out.push_str(": ");
            }
            Token::Delim(sign @ ('<' | '>' | '=')) => {
                let more = if feature.eat(&Token::Delim('=')) { "=" } else { "" };
                feature.skip_whitespace();
                out.truncate(out.trim_end().len());
                _ = write!(out, " {sign}{more} ");
            }
            Token::Function(_) => {
                let rest = feature;
                feature.block(&Token::CloseParen);
                let length = rest.tokens().len() - feature.tokens().len();
                out.push_str(&write_tokens(std::slice::from_ref(token)));
                out.push_str(&write_tokens(&rest.tokens()[..length]));
            }
            Token::Ident(word) if !is_custom => out.push_str(&word.to_ascii_lowercase()),
            Token::Whitespace => out.push(' '),
            token => out.push_str(&write_tokens(std::slice::from_ref(token))),
        }
    }
    // An empty value has a space before it.
    if out.ends_with(": ") { out } else { out.trim_end().to_owned() }
}

/// The names and conditions of an `@container`, from what
/// [`RuleText::prelude`] has.
pub fn container_text(prelude: &str) -> Vec<[Option<String>; 2]> {
    let tokens = tokenize(prelude);
    Cursor::new(&tokens).split_commas().into_iter().map(container_query).collect()
}

fn write_scope(prelude: Cursor, around: &Around) -> Option<String> {
    let parent = around.parent.as_ref().map(|parent| (parent, around.has));
    scope_selectors(prelude, parent, around.is_scoped, &around.namespaces)?;
    let types = Types::Outer(&around.namespaces);
    let [start, end] =
        scope_parts(prelude)?.map(|part| Some(format!("({})", write_selectors(part?, false, types))));
    Some(start.into_iter().chain(end.map(|end| format!("to {end}"))).collect::<Vec<_>>().join(" "))
}

/// The selectors of an `@scope`, from what [`RuleText::prelude`] has.
pub fn scope_text(prelude: &str) -> [Option<String>; 2] {
    let tokens = tokenize(prelude);
    let parts = scope_parts(Cursor::new(&tokens)).unwrap_or_default();
    parts.map(|part| part.map(|part| write_selectors(part, false, Types::Written)))
}

fn rule(kind: RuleKind, prelude: String) -> RuleText {
    RuleText { kind, prelude, declarations: Vec::new(), rules: Vec::new(), source: String::new() }
}

fn nested(declarations: Vec<DeclarationText>) -> RuleText {
    RuleText { declarations, ..rule(RuleKind::NestedDeclarations, String::new()) }
}

/// What the prelude of an `@function` says, from what [`RuleText::prelude`] has.
pub fn function_text(prelude: &str) -> Option<FunctionText> {
    let function = Function::declared(Cursor::new(&tokenize(prelude)))?;
    let form = |syntax: &Option<Syntax>| syntax.as_ref().unwrap_or(&Syntax::Any).text();
    let parameter = |Parameter { name, syntax, default }: &Parameter| {
        (name.to_string(), form(syntax), default.as_deref().map(write_tokens))
    };
    Some(FunctionText {
        name: function.name.to_string(),
        parameters: function.parameters.iter().map(parameter).collect(),
        returns: form(&function.returns),
    })
}

/// <https://drafts.csswg.org/css-mixins-1/#serialize-a-cssfunctionrule>
fn write_function(function: &Function) -> String {
    // More than one kind of value has to be in `type()`.
    let form = |syntax: &Syntax| match syntax {
        Syntax::One(all) if all.len() == 1 => syntax.text(),
        _ => format!("type({})", syntax.text()),
    };
    let parameter = |Parameter { name, syntax, default }: &Parameter| {
        let mut out = String::new();
        write_ident(name, &mut out);
        if let Some(syntax) = syntax {
            _ = write!(out, " {}", form(syntax));
        }
        if let Some(default) = default {
            _ = write!(out, ": {}", write_tokens(default));
        }
        out
    };
    let mut out = String::new();
    write_ident(&function.name, &mut out);
    let parameters: Vec<String> = function.parameters.iter().map(parameter).collect();
    _ = write!(out, "({})", parameters.join(", "));
    if let Some(syntax) = &function.returns {
        _ = write!(out, " returns {}", form(syntax));
    }
    out
}

/// The declarations and the conditions in the body of a function.
fn read_function(mut cursor: Cursor, around: &Around) -> Vec<RuleText> {
    let (mut rules, mut found) = (Vec::new(), Vec::new());
    loop {
        cursor.skip_whitespace();
        let is_rule = matches!(cursor.peek(), None | Some(Token::AtKeyword(_)));
        if is_rule && !found.is_empty() {
            let declarations = std::mem::take(&mut found);
            rules.push(RuleText { declarations, ..rule(RuleKind::FunctionDeclarations, String::new()) });
        }
        match cursor.peek() {
            None => return rules,
            Some(_) if is_rule => rules.extend(read_rule(&mut cursor, around)),
            Some(_) => {
                if let Some((name, value)) = descriptor(&mut cursor) {
                    found.retain(|d: &DeclarationText| d.name != name);
                    let (name, value) = (name.to_owned(), write_tokens(value.tokens()));
                    found.push(DeclarationText { name, value, important: false });
                }
            }
        }
    }
}

/// The declarations of a function in a text without anything else.
pub fn function_declaration_texts(css: &str) -> Vec<DeclarationText> {
    let around = Around { is_function: true, depth: MAX_DEPTH, ..Around::default() };
    let rules = read_function(Cursor::new(&tokenize(css)), &around);
    rules.into_iter().next().map(|rule| rule.declarations).unwrap_or_default()
}

/// The value of something that a function sets as scripts see it, or `None` if
/// it is not valid.
pub fn function_value_text(name: &str, value: &str) -> Option<String> {
    let mut tokens = vec![Token::Ident(name.to_owned()), Token::Colon];
    tokens.extend(tokenize(value));
    let mut cursor = Cursor::new(&tokens);
    let (_, value) = descriptor(&mut cursor)?;
    cursor.is_empty().then(|| write_tokens(value.tokens()))
}

/// The descriptors of a `@font-face` rule in a text without anything else.
pub fn font_face_declaration_texts(css: &str) -> Vec<DeclarationText> {
    read_descriptors(RuleKind::FontFace, Cursor::new(&tokenize(css)))
}

/// The value of such a descriptor as scripts see it, or `None` if it is not
/// valid.
pub fn font_face_value_text(name: &str, value: &str) -> Option<String> {
    if !font::DESCRIPTORS.contains(&name) {
        return None;
    }
    // How ranges of characters are read depends on the name before them.
    let mut all = font_face_declaration_texts(&format!("{name}: {value}")).into_iter();
    all.next().filter(|own| own.name == name && all.next().is_none()).map(|own| own.value)
}

/// Reads the declarations at the start of a block, and the rules after them.
fn read_block(mut cursor: Cursor, around: &Around) -> (Vec<DeclarationText>, Vec<RuleText>) {
    if around.is_function {
        return (Vec::new(), read_function(cursor, around));
    }
    let (mut first, mut rules) = (Vec::new(), Vec::new());
    // Those since the last rule.
    let mut declarations = cursor;
    let mut has_rules = false;
    loop {
        cursor.skip_whitespace();
        if around.is_nested() && (cursor.eat(&Token::Semicolon) || skip_declaration(&mut cursor)) {
            continue;
        }
        let length = declarations.tokens().len() - cursor.tokens().len();
        let found = declarations_in(Cursor::new(&declarations.tokens()[..length]));
        match (has_rules, found.is_empty()) {
            (_, true) => {}
            (false, _) => first = found,
            (true, _) => rules.push(nested(found)),
        }
        if cursor.is_empty() {
            return (first, rules);
        }
        if !cursor.eat(&Token::HtmlComment)
            && let Some(rule) = read_rule(&mut cursor, around)
        {
            has_rules = true;
            rules.push(rule);
        }
        declarations = cursor;
    }
}

/// Goes past what looks like a declaration, and not like a rule.
fn skip_declaration(cursor: &mut Cursor) -> bool {
    let Some(Token::Ident(name)) = cursor.peek() else { return false };
    let mut ahead = *cursor;
    let is_custom = name.starts_with("--");
    ahead.take_until(|t| *t == Token::Semicolon || !is_custom && *t == Token::OpenCurly);
    if ahead.peek() == Some(&Token::OpenCurly) {
        return false;
    }
    *cursor = ahead;
    true
}

fn write_page_selectors(prelude: Cursor) -> Option<String> {
    let one = |selector: PageSelector| {
        let name = selector.name.map(|name| write_tokens(&[Token::Ident(name.to_string())]));
        let words = [
            (selector.first, ":first"),
            (selector.blank, ":blank"),
            (selector.left, ":left"),
            (selector.right, ":right"),
        ];
        let words = words.into_iter().filter(|(is_there, _)| *is_there).map(|(_, word)| word);
        name.unwrap_or_default() + &words.collect::<String>()
    };
    Some(page_selectors(prelude)?.into_iter().map(one).collect::<Vec<_>>().join(", "))
}

/// The pages that an `@page` is about as scripts see them, or `None` if that is
/// not valid.
pub fn page_selector_text(selectors: &str) -> Option<String> {
    write_page_selectors(Cursor::new(&tokenize(selectors)))
}

/// The declarations and the boxes in an `@page`.
fn read_page(mut cursor: Cursor) -> (Vec<DeclarationText>, Vec<RuleText>) {
    let around = Around { is_paged: true, depth: 1, ..Around::default() };
    let (mut own, mut rules) = (Vec::new(), Vec::new());
    while !cursor.is_empty() {
        cursor.skip_whitespace();
        if matches!(cursor.peek(), Some(Token::AtKeyword(_))) {
            rules.extend(read_rule(&mut cursor, &around));
            continue;
        }
        let item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        own.extend_from_slice(item.tokens());
        own.push(Token::Semicolon);
    }
    (page_declarations_in(Cursor::new(&own)), rules)
}

/// Those that only pages have are descriptors, and not properties.
fn page_declarations_in(mut cursor: Cursor) -> Vec<DeclarationText> {
    let mut found: Vec<DeclarationText> = Vec::new();
    while !cursor.is_empty() {
        let item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        let mut ahead = item;
        ahead.skip_whitespace();
        let Some(Token::Ident(name)) = ahead.next() else { continue };
        ahead.skip_whitespace();
        ahead.eat(&Token::Colon);
        let value = ahead.take_until(|t| *t == Token::Delim('!'));
        let important = !ahead.is_empty();
        let name = name.to_ascii_lowercase();
        let own = match name.as_str() {
            "size" => page_size(value).map(|(_, text)| text),
            "page-orientation" => page_orientation(value).map(|(_, text)| text),
            _ => {
                for one in declarations_in(item) {
                    found.retain(|d| d.name != one.name);
                    found.push(one);
                }
                continue;
            }
        };
        if let Some(value) = own {
            found.retain(|d| d.name != name);
            found.push(DeclarationText { name, value, important });
        }
    }
    found
}

fn read_keyframes(mut cursor: Cursor) -> Vec<RuleText> {
    let mut rules = Vec::new();
    while !cursor.is_empty() {
        let selector = cursor.take_until(|t| *t == Token::OpenCurly);
        if cursor.next().is_none() {
            break;
        }
        let block = cursor.block(&Token::CloseCurly);
        if let Some(selector) = write_keyframe_selector(selector) {
            let mut declarations = declarations_in(block);
            declarations.retain(|d| !d.important);
            rules.push(RuleText { declarations, ..rule(RuleKind::Keyframe, selector) });
        }
    }
    rules
}

fn write_keyframe_selector(cursor: Cursor) -> Option<String> {
    let one = |mut part: Cursor| {
        part.trim();
        match part.tokens() {
            [Token::Ident(word)] if word.eq_ignore_ascii_case("from") => Some("0%".to_owned()),
            [Token::Ident(word)] if word.eq_ignore_ascii_case("to") => Some("100%".to_owned()),
            [Token::Percentage(n)] if (0.0..=100.0).contains(n) => Some(write_tokens(part.tokens())),
            _ => keyframe_point(part).map(|point| keyframe_point_text(&point)),
        }
    };
    Some(cursor.split_commas().into_iter().map(one).collect::<Option<Vec<_>>>()?.join(", "))
}

/// The declarations in a rule such as `@font-face`, which have names of their
/// own.
fn read_descriptors(kind: RuleKind, mut cursor: Cursor) -> Vec<DeclarationText> {
    let mut found: Vec<DeclarationText> = Vec::new();
    while !cursor.is_empty() {
        let mut item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        item.trim();
        let Some(Token::Ident(name)) = item.next() else { continue };
        item.skip_whitespace();
        if !item.eat(&Token::Colon) {
            continue;
        }
        item.trim();
        let name = name.to_ascii_lowercase();
        let value = match kind {
            RuleKind::CounterStyle => counter_style::descriptor_text(&name, item).unwrap_or_default(),
            RuleKind::FontFace if !font::is_descriptor(&name, item) => String::new(),
            _ => write_tokens(item.tokens()),
        };
        if !value.is_empty() {
            found.retain(|d| d.name != name);
            found.push(DeclarationText { name, value, important: false });
        }
    }
    found
}

/// How the types in selectors are written.
#[derive(Clone, Copy)]
enum Types<'a> {
    /// As they are, also for what only looks like a selector.
    Written,
    /// Without what goes without saying in a style sheet with these.
    Outer(&'a Namespaces),
    /// The same in a pseudo-class, where a `*` can matter.
    Inner(&'a Namespaces),
}

/// <https://drafts.csswg.org/cssom/#serializing-selectors>
fn write_selectors(cursor: Cursor, is_nested: bool, types: Types) -> String {
    let one = |mut part: Cursor| {
        part.trim();
        let is_relative = matches!(part.peek(), Some(Token::Delim('>' | '+' | '~')));
        // Without the rule around them they would mean something else.
        let is_whole = || part.tokens().contains(&Token::Delim('&'));
        let start = match is_nested {
            true if is_relative => "&",
            true if !is_whole() => "& ",
            _ => "",
        };
        let mut out = start.to_owned();
        write_selector(part, types, &mut out);
        out
    };
    cursor.split_commas().into_iter().map(one).collect::<Vec<_>>().join(", ")
}

/// The prefix and the type at the start of a compound, if there are any.
fn write_type(cursor: &mut Cursor, types: Types, out: &mut String) {
    let (Types::Outer(namespaces) | Types::Inner(namespaces)) = types else { return };
    let (length, prefix) = match cursor.tokens() {
        [Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => (1, "|".to_owned()),
        [Token::Delim('*'), Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => {
            (2, if namespaces.default.is_some() { "*|" } else { "" }.to_owned())
        }
        [Token::Ident(name), Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => {
            let prefix = match namespaces.find(name) {
                Some(Namespace::None) => "|".to_owned(),
                Some(found) if namespaces.default.as_ref() == Some(found) => String::new(),
                _ => write_tokens(&[Token::Ident(name.clone())]) + "|",
            };
            (2, prefix)
        }
        _ => (0, String::new()),
    };
    for _ in 0..length {
        cursor.next();
    }
    out.push_str(&prefix);
    if cursor.eat(&Token::Delim('*')) {
        let is_alone =
            matches!(cursor.peek(), None | Some(Token::Whitespace | Token::Delim('>' | '+' | '~')));
        let matters = matches!(types, Types::Inner(namespaces) if namespaces.default.is_some());
        if is_alone || matters || !prefix.is_empty() {
            out.push('*');
        }
    }
}

fn write_selector(mut cursor: Cursor, types: Types, out: &mut String) {
    let mut is_start = true;
    loop {
        if std::mem::take(&mut is_start) {
            write_type(&mut cursor, types, out);
        }
        let Some(token) = cursor.next() else { return };
        match token {
            Token::Whitespace => {
                is_start = true;
                cursor.skip_whitespace();
                if !cursor.is_empty() && !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            Token::Delim(c @ ('>' | '+' | '~')) => {
                is_start = true;
                out.truncate(out.trim_end().len());
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push(*c);
                out.push(' ');
                cursor.skip_whitespace();
            }
            Token::OpenSquare => write_attribute(cursor.block(&Token::CloseSquare), out),
            Token::Colon => {
                let is_single = !cursor.eat(&Token::Colon);
                let name = match cursor.next() {
                    Some(Token::Ident(name)) => name.to_ascii_lowercase(),
                    Some(Token::Function(name)) => {
                        _ = write!(
                            out,
                            "{}{}(",
                            if is_single { ":" } else { "::" },
                            name.to_ascii_lowercase()
                        );
                        let mut inside = cursor.block(&Token::CloseParen);
                        let is_nth = name.to_ascii_lowercase().starts_with("nth-");
                        let nth = is_nth.then(|| parse_nth(&mut inside)).flatten();
                        if let Some((a, b, _)) = nth {
                            write_nth(a, b, out);
                        }
                        if nth.is_none_or(|(.., has_list)| has_list) {
                            if nth.is_some() {
                                out.push_str(" of ");
                            }
                            let has_selectors =
                                ["is", "where", "not", "has", "host", "host-context", "slotted"]
                                    .iter()
                                    .any(|own| name.eq_ignore_ascii_case(own))
                                    || is_nth;
                            let types = match types {
                                Types::Outer(names) | Types::Inner(names) if has_selectors => {
                                    Types::Inner(names)
                                }
                                _ => Types::Written,
                            };
                            out.push_str(&write_selectors(inside, false, types));
                        }
                        out.push(')');
                        continue;
                    }
                    _ => continue,
                };
                // These once had only one colon.
                let is_old = ["before", "after", "first-line", "first-letter"].contains(&name.as_str());
                out.push_str(if is_single && !is_old { ":" } else { "::" });
                out.push_str(&name);
            }
            Token::Hash(id, _) => {
                out.push('#');
                write_ident(id, out);
            }
            other => out.push_str(&write_tokens(std::slice::from_ref(other))),
        }
    }
}

/// <https://drafts.csswg.org/css-syntax/#serialize-an-anb-value>
fn write_nth(a: i32, b: i32, out: &mut String) {
    _ = match a {
        0 => write!(out, "{b}"),
        1 => write!(out, "n"),
        -1 => write!(out, "-n"),
        _ => write!(out, "{a}n"),
    };
    if a != 0 && b != 0 {
        _ = write!(out, "{b:+}");
    }
}

fn write_attribute(mut inside: Cursor, out: &mut String) {
    out.push('[');
    inside.trim();
    // Attributes have no namespace unless there is one.
    if let [Token::Delim('|'), Token::Ident(_), ..] = inside.tokens() {
        inside.next();
    }
    let mut has_operator = false;
    while let Some(token) = inside.next() {
        match token {
            Token::Whitespace => {}
            Token::Ident(value) | Token::String(value) if has_operator => {
                write_string(value, out);
                inside.trim();
                if let Some(Token::Ident(flag)) = inside.next() {
                    _ = write!(out, " {}", flag.to_ascii_lowercase());
                }
            }
            other => {
                has_operator |= *other == Token::Delim('=');
                out.push_str(&write_tokens(std::slice::from_ref(other)));
            }
        }
    }
    out.push(']');
}

/// The prefix and the address of a namespace, from what [`RuleText::prelude`]
/// has.
pub fn namespace_text(prelude: &str) -> Option<(Option<String>, String)> {
    namespace_parts(Cursor::new(&tokenize(prelude)))
}

fn namespace_parts(mut cursor: Cursor) -> Option<(Option<String>, String)> {
    cursor.trim();
    let mut prefix = None;
    if let Some(Token::Ident(name)) = cursor.peek() {
        prefix = Some(name.clone());
        cursor.next();
        cursor.skip_whitespace();
    }
    let address = match cursor.next()? {
        Token::String(address) | Token::Url(address) => address.clone(),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            let mut inside = cursor.block(&Token::CloseParen);
            inside.trim();
            let [Token::String(address)] = inside.tokens() else { return None };
            address.clone()
        }
        _ => return None,
    };
    cursor.is_empty().then_some((prefix, address))
}

fn write_namespace(prefix: Option<&str>, address: &str) -> String {
    let mut out =
        prefix.map_or_else(String::new, |prefix| write_tokens(&[Token::Ident(prefix.to_owned())]) + " ");
    out.push_str("url(");
    write_string(address, &mut out);
    out.push(')');
    out
}

/// The parts of an import, from what [`RuleText::prelude`] has.
pub fn import_text(prelude: &str) -> Option<ImportText> {
    import_parts(Cursor::new(&tokenize(prelude)))
}

/// The same import, but for other media.
pub fn import_with_media(prelude: &str, media: String) -> Option<String> {
    Some(write_import(&ImportText { media, ..import_text(prelude)? }))
}

fn import_parts(mut cursor: Cursor) -> Option<ImportText> {
    cursor.trim();
    let address = match cursor.next()? {
        Token::String(address) | Token::Url(address) => address.clone(),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            let mut inside = cursor.block(&Token::CloseParen);
            inside.trim();
            let Some(Token::String(address)) = inside.next() else { return None };
            address.clone()
        }
        _ => return None,
    };
    let mut parts = ImportText { address, ..ImportText::default() };
    cursor.skip_whitespace();
    match cursor.peek() {
        Some(Token::Ident(word)) if word.eq_ignore_ascii_case("layer") => {
            cursor.next();
            parts.layer = Some(String::new());
        }
        Some(Token::Function(name)) if name.eq_ignore_ascii_case("layer") => {
            let mut after = cursor;
            after.next();
            let mut name = after.block(&Token::CloseParen);
            name.trim();
            // Anything else is a media query that nobody knows.
            if layer_name(name, &[]).is_some() {
                parts.layer = Some(write_tokens(name.tokens()));
                cursor = after;
            }
        }
        _ => {}
    }
    cursor.skip_whitespace();
    if matches!(cursor.peek(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("supports")) {
        cursor.next();
        parts.supports = Some(write_tokens(cursor.block(&Token::CloseParen).tokens()));
    }
    parts.media = media_text(&write_tokens(cursor.tokens()));
    Some(parts)
}

fn write_import(import: &ImportText) -> String {
    let mut out = "url(".to_owned();
    write_string(&import.address, &mut out);
    out.push(')');
    match import.layer.as_deref() {
        Some("") => out.push_str(" layer"),
        Some(name) => _ = write!(out, " layer({name})"),
        None => {}
    }
    if let Some(condition) = &import.supports {
        _ = write!(out, " supports({condition})");
    }
    if !import.media.is_empty() {
        _ = write!(out, " {}", import.media);
    }
    out
}

/// <https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block>
pub fn write_declarations(list: &[DeclarationText]) -> String {
    let one = |d: &DeclarationText| {
        format!("{}: {}{};", d.name, d.value, if d.important { " !important" } else { "" })
    };
    super::parts::join(list).iter().map(one).collect::<Vec<_>>().join(" ")
}

/// Puts a rule together from its parts. `rules` has the texts of those in it.
/// <https://drafts.csswg.org/cssom/#serialize-a-css-rule>
pub fn write_rule(
    kind: RuleKind,
    prelude: &str,
    declarations: &[DeclarationText],
    rules: &[String],
) -> String {
    let declarations = match kind {
        RuleKind::FeatureValues | RuleKind::FunctionDeclarations => {
            let escaped = declarations.iter().map(|declaration| DeclarationText {
                name: write_tokens(&[Token::Ident(declaration.name.clone())]),
                ..declaration.clone()
            });
            write_declarations(&escaped.collect::<Vec<_>>())
        }
        _ => write_declarations(declarations),
    };
    let name = match kind {
        RuleKind::Import => return format!("@import {prelude};"),
        RuleKind::Namespace => return format!("@namespace {prelude};"),
        RuleKind::LayerStatement => return format!("@layer {prelude};"),
        RuleKind::NestedDeclarations | RuleKind::FunctionDeclarations => return declarations,
        RuleKind::Style | RuleKind::Keyframe => "",
        RuleKind::Media => "@media",
        RuleKind::Supports => "@supports",
        RuleKind::Container => "@container",
        RuleKind::Layer => "@layer",
        RuleKind::Scope => "@scope",
        RuleKind::StartingStyle => "@starting-style",
        RuleKind::FontFace => "@font-face",
        RuleKind::CounterStyle => "@counter-style",
        RuleKind::FontPaletteValues => "@font-palette-values",
        RuleKind::FontFeatureValues => "@font-feature-values",
        RuleKind::Property => "@property",
        RuleKind::PositionTry => "@position-try",
        RuleKind::Function => "@function",
        RuleKind::ViewTransition => "@view-transition",
        RuleKind::Keyframes => "@keyframes",
        RuleKind::Page => "@page",
        RuleKind::Margin | RuleKind::FeatureValues => "@",
    };
    let mut out = name.to_owned();
    if !prelude.is_empty() {
        let space = if matches!(name, "" | "@") { "" } else { " " };
        out.push_str(space);
        match kind {
            RuleKind::Keyframes if needs_quotes(prelude) => out.push_str(&quoted(prelude)),
            RuleKind::Keyframes | RuleKind::Property | RuleKind::CounterStyle => {
                out.push_str(&write_tokens(&[Token::Ident(prelude.to_owned())]))
            }
            _ => out.push_str(prelude),
        }
    }
    // Nested declarations without any leave nothing, not even a line.
    let rules: Vec<&str> = rules.iter().map(String::as_str).filter(|text| !text.is_empty()).collect();
    let own = (!declarations.is_empty()).then_some(declarations.as_str());
    if matches!(kind, RuleKind::Page | RuleKind::FontFeatureValues | RuleKind::Function) {
        let parts: Vec<&str> = own.into_iter().chain(rules).collect();
        _ = write!(out, " {{ {}{}}}", parts.join(" "), if parts.is_empty() { "" } else { " " });
        return out;
    }
    let is_group = matches!(
        kind,
        RuleKind::Media
            | RuleKind::Supports
            | RuleKind::Container
            | RuleKind::Layer
            | RuleKind::Scope
            | RuleKind::StartingStyle
            | RuleKind::Keyframes
    );
    if !is_group && rules.is_empty() {
        out.push_str(" { ");
        out.push_str(&declarations);
        out.push_str(if declarations.is_empty() { "}" } else { " }" });
        return out;
    }
    out.push_str(" {\n");
    for text in own.into_iter().chain(rules) {
        // Only where a rule starts: <https://drafts.csswg.org/cssom/#serialize-a-css-rule>
        _ = writeln!(out, "  {text}");
    }
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(rule: &RuleText) -> String {
        let rules: Vec<String> = rule.rules.iter().map(write).collect();
        write_rule(rule.kind, &rule.prelude, &rule.declarations, &rules)
    }

    #[test]
    fn nested_rules_without_a_text_leave_no_line() {
        let rules = ["", "& { }", ""].map(str::to_owned);
        assert_eq!(write_rule(RuleKind::Style, ".a", &[], &rules), ".a {\n  & { }\n}");
        assert_eq!(write_rule(RuleKind::Media, "print", &[], &rules), "@media print {\n  & { }\n}");
        assert_eq!(write_rule(RuleKind::Style, ".a", &[], &rules[..1]), ".a { }");
    }

    /// Tools that raise the weight of selectors repeat `:not(#\\#)`.
    #[test]
    fn steps_of_children_are_written_in_one_way() {
        for (given, text) in [
            ("even", "2n"),
            ("ODD", "2n+1"),
            ("+n", "n"),
            ("1N + 0", "n"),
            ("-n+0", "-n"),
            ("0n - 1", "-1"),
            ("+5", "5"),
            ("3n - 2", "3n-2"),
            ("2n+99999999999", "2n+2147483647"),
            ("99999999999n", "2147483647n"),
            ("3n - 2147483647", "3n-2147483647"),
            ("3n-2147483647", "3n-2147483647"),
            ("3n-2147483648", "3n-2147483648"),
            ("3n-99999999999", "3n-2147483648"),
            ("3n-1000000000", "3n-1000000000"),
            ("even of .a,b", "2n of .a, b"),
        ] {
            let selector = format!("a:nth-child({given})");
            assert_eq!(
                selector_text(&selector, None, "").unwrap(),
                format!("a:nth-child({text})"),
                "{given}"
            );
        }
    }

    #[test]
    fn names_in_selectors_are_escaped() {
        for selector in ["a:not(#\\#)", "#\\31 x", ".b\\:c", "#plain"] {
            assert_eq!(selector_text(selector, None, "").as_deref(), Some(selector));
        }
    }

    #[test]
    fn values_of_features() {
        for (css, text) in [
            (
                "@font-feature-values Own Font,'b'{@styleset{a:1  2;\\:c:3;a:4}x;@swash{b:5}@styleset{B:6}}",
                "@font-feature-values \"Own Font\", b { @styleset { a: 4; \\:c: 3; B: 6; } @swash { b: 5; } }",
            ),
            ("@font-feature-values a{@swash{b:1 2}}", "@font-feature-values a { }"),
        ] {
            assert_eq!(write(&rule_text(css).unwrap()), text);
        }
        assert!(rule_text("@font-feature-values serif{}").is_none());
    }

    #[test]
    fn view_transition_rules_are_written_in_one_way() {
        for (inside, text) in [
            ("", "@view-transition { }"),
            ("navigation: AUTO", "@view-transition { navigation: auto; }"),
            ("types: a\\ b  C;navigation:none", "@view-transition { navigation: none; types: a\\ b C; }"),
            ("types: nOnE; types: 1; types: a none", "@view-transition { types: none; }"),
            ("types: -ua-a; navigation: auto !important; color: red", "@view-transition { }"),
        ] {
            let rule = rule_text(&format!("@view-transition {{ {inside} }}")).unwrap();
            assert_eq!(write(&rule), text);
        }
        assert_eq!(rule_text("@view-transition a {}"), None);
        assert_eq!(navigation_types_of("a\\ b C"), ["a b", "C"]);
        assert!(navigation_types_of("none").is_empty());
    }

    #[test]
    fn functions_are_written_in_one_way() {
        for (css, text) in [
            ("@function --f( ){}", "@function --f() { }"),
            (
                "@function --f(--a type(<length>):1px,--b type( * ))returns type(a|<color>#){}",
                "@function --f(--a <length>: 1px, --b) returns type(a | <color>#) { }",
            ),
            (
                "@function --\\9 a(--\\9 b c\\ d){--\\9 c:1px}",
                "@function --\\9 a(--\\9 b c\\ d) { --\\9 c: 1px; }",
            ),
            (
                "@function --f(){--A:1;result:2;color:red;p{}result:3;--A:4!important}",
                "@function --f() { --A: 1; result: 3; }",
            ),
            (
                "@function --f(){@layer a{} @media (width){@supports (a:b){result:1}--a:2}result:3}",
                "@function --f() { @media (width) {\n  @supports (a:b) {\n  result: 1;\n}\n  --a: 2;\n} result: 3; }",
            ),
        ] {
            assert_eq!(write(&rule_text(css).unwrap()), text);
        }
        let parts = function_text("--f(--a type(a | <color>+): red, --b) returns <length>").unwrap();
        let parameters = [("--a", "a | <color>+", Some("red")), ("--b", "*", None)]
            .map(|(name, form, default)| (name.to_owned(), form.to_owned(), default.map(str::to_owned)));
        assert_eq!((parts.parameters.as_slice(), parts.returns.as_str()), (&parameters[..], "<length>"));
        let inner = |css: &str| inner_rule_text(css, Some(IN_FUNCTION), "").map(|rule| write(&rule));
        assert_eq!(inner("result: 1px; --a: b").as_deref(), Some("result: 1px; --a: b;"));
        assert_eq!(inner("@media (width) { p {} }").as_deref(), Some("@media (width) {\n}"));
        for css in ["p {}", "@layer a {}", "@layer a;", "@function --f() {}", "color: red", "}"] {
            assert_eq!(inner(css), None, "{css}");
        }
        assert_eq!(function_value_text("result", " 1px  2px ").as_deref(), Some("1px 2px"));
        assert_eq!(function_value_text("color", "red"), None);
        assert_eq!(function_value_text("result", "1px; --a: b"), None);
    }

    #[test]
    fn rules_in_pages() {
        for (css, text) in [
            (
                "@page A:First,b{Size:A4 portrait;@Top-Left{color:red}}",
                "@page A:first, b { size: a4; @top-left { color: red; } }",
            ),
            ("@page{color:red;div{color:blue};@page{};size:1px 2%}", "@page { color: red; }"),
        ] {
            assert_eq!(write(&rule_text(css).unwrap()), text);
        }
        for css in ["@page --a{}", "@page a,{}", "@page a :first{}", "@page :hover{}", "@top-left{}"] {
            assert!(rule_text(css).is_none(), "{css}");
        }
        assert!(inner_rule_text("@top-left {}", Some(PAGED), "").is_some());
        // These once took forever.
        for css in ["div {}", "@page {}", "@media print {}", "color: red", "}", "{"] {
            assert!(inner_rule_text(css, Some(PAGED), "").is_none(), "{css}");
        }
    }

    #[test]
    fn rules_are_written_in_one_way() {
        for (css, text) in [
            ("a>b , C  d{COLOR:red}", "a > b, C d { color: red; }"),
            ("a[href=x i]:HOVER:before{}", "a[href=\"x\" i]:hover::before { }"),
            ("a:not( .b , .c ):nth-child( 2n + 1 ) {}", "a:not(.b, .c):nth-child(2n+1) { }"),
            ("@media (MIN-width:1px){a{top:0}}", "@media (min-width: 1px) {\n  a { top: 0px; }\n}"),
            ("@layer a,b;", "@layer a, b;"),
            ("@font-face{src:url('a' integrity('b'))}", "@font-face { src: url(\"a\" integrity(\"b\")); }"),
            ("@font-face{src:url('a' b(c));size-adjust:1%}", "@font-face { size-adjust: 1%; }"),
            ("@font-face{src:local(inherit), url(a) format(), x;size-adjust:-1%}", "@font-face { }"),
            ("@font-face{src:local(a) format(woff);font-feature-settings:liga}", "@font-face { }"),
            ("@font-face{font-display:SWAP;font-display:none}", "@font-face { font-display: SWAP; }"),
            ("@font-face{font-display:swap block}", "@font-face { }"),
            (
                "@font-face{src:local(), url(a) format(x), url(b);src:x y;font-weight:2 1}",
                "@font-face { src: local(), url(\"a\") format(x), url(\"b\"); font-weight: 2 1; }",
            ),
            ("@layer a.b{}", "@layer a.b {\n}"),
            ("@import 'x' layer( a.b );", "@import url(\"x\") layer(a.b);"),
            ("@import 'x' layer(a b) screen, print;", "@import url(\"x\") not all, print;"),
            ("@import 'x' layer() supports(top: 0) screen;", "@import url(\"x\") not all;"),
            (
                "@property --a type(b | c):b;",
                "@property --a { syntax: \"b | c\"; inherits: true; initial-value: b; }",
            ),
            ("@property --a <length>;", "@property --a { syntax: \"<length>\"; inherits: true; }"),
            (
                "@property --a{initial-value:1PX;syntax:'<length>'}",
                "@property --a { syntax: \"<length>\"; inherits: true; initial-value: 1px; }",
            ),
            ("@import 'x' layer(a) print;", "@import url(\"x\") layer(a) print;"),
            (
                "@keyframes k{from{top:0}50%,to{top:1px}}",
                "@keyframes k {\n  0% { top: 0px; }\n  50%, 100% { top: 1px; }\n}",
            ),
            (
                "@keyframes k{ENTRY  0%,exit 120%{top:0}cover{top:1px}entry 1px{top:2px}}",
                "@keyframes k {\n  entry 0%, exit 120% { top: 0px; }\n}",
            ),
            (
                "@scope (.a>b)to ( .c ){top:0;:scope{}}",
                "@scope (.a > b) to (.c) {\n  top: 0px;\n  :scope { }\n}",
            ),
            ("a{b,c &,:is(d,&),:is(e){}}", "a {\n  & b, c &, :is(d, &), & :is(e) { }\n}"),
            ("a{@media print{b{}}}", "a {\n  @media print {\n  & b { }\n}\n}"),
            ("a{top:0;> b{left:0}right:0}", "a {\n  top: 0px;\n  & > b { left: 0px; }\n  right: 0px;\n}"),
        ] {
            assert_eq!(rule_text(css).map(|rule| write(&rule)).as_deref(), Some(text));
        }
        assert_eq!(rule_text("a{} b{}"), None);
        for name in ["none", "Default", "INITIAL", "revert-layer", "\"\"", "a b"] {
            assert_eq!(rule_text(&format!("@keyframes {name} {{}}")), None, "{name}");
        }
        let quoted = rule_text("@keyframes \"None\" {}").map(|rule| write(&rule)).unwrap();
        assert!(quoted.starts_with("@keyframes \"None\" {"), "{quoted}");
        assert_eq!(rule_text("a::{}"), None);
    }

    #[test]
    fn namespaces_are_declared_before_other_rules() {
        let css = "@layer a; @unknown {} @namespace a 'x'; @import 'y'; @namespace url( 'z' ); @namespace;
            @namespace b c; @namespace c url('d' e); @namespace f 'g' {} b|p {} a|p {} @namespace b 'x';
            @media print { @namespace b 'x'; } b|p {} @scope (*|p) { a|b *|* > *.c {} }";
        let texts: Vec<String> = rule_texts(css).iter().map(write).collect();
        let right = [
            "@layer a;",
            "@namespace a url(\"x\");",
            "@import url(\"y\");",
            "@namespace url(\"z\");",
            "a|p { }",
            "@media print {\n}",
            "@scope (*|p) {\n  a|b *|* > .c { }\n}",
        ];
        assert_eq!(texts, right);
        let rules = namespace_rules(css);
        assert_eq!(rules, "@namespace url(\"z\");@namespace a url(\"x\");");
        assert!(rule_text_with("a|p {}", &rules).is_some() && rule_text("a|p {}").is_none());
        assert!(inner_rule_text("a|p {}", Some("a|b"), &rules).is_some());
        assert!(inner_rule_text("@namespace a 'x';", None, "").is_none());
    }

    #[test]
    fn types_have_the_prefixes_that_they_need() {
        let named = "@namespace n url(n);";
        let default = "@namespace url(d); @namespace d url(d); @namespace n url(n); @namespace o '';";
        for (selector, with_named, with_default) in [
            ("|e", "|e", "|e"),
            ("*|e", "e", "*|e"),
            ("*|*", "*", "*|*"),
            ("*|*.c", ".c", "*|*.c"),
            ("|*#i", "|*#i", "|*#i"),
            ("n|*:hover", "n|*:hover", "n|*:hover"),
            ("*[a] > *", "[a] > *", "[a] > *"),
            (":is(*.c, e *)", ":is(.c, e *)", ":is(*.c, e *)"),
            ("::part(a):lang('*-b')", "::part(a):lang(\"*-b\")", "::part(a):lang(\"*-b\")"),
            ("::view-transition-old(*.c)", "::view-transition-old(*.c)", "::view-transition-old(*.c)"),
        ] {
            assert_eq!(selector_text(selector, None, named).as_deref(), Some(with_named), "{selector}");
            assert_eq!(selector_text(selector, None, default).as_deref(), Some(with_default), "{selector}");
        }
        assert_eq!(selector_text("d|e d|*.c, o|e", None, default).as_deref(), Some("e .c, |e"));
        assert_eq!(selector_text("d|e", None, named), None);
        assert_eq!(selector_text("[d|e] [*|e]", None, default).as_deref(), Some("[d|e] [*|e]"));
        assert_eq!(selector_text("[|e]", None, default).as_deref(), Some("[e]"));
    }

    #[test]
    fn rules_know_their_source() {
        let rules = rule_texts("/* é */ a{x:y} @unknown {} \n b { top : 0 }  ");
        let sources: Vec<&str> = rules.iter().map(|rule| rule.source.trim()).collect();
        assert_eq!(sources, ["a{x:y}", "b { top : 0 }"]);
    }
}
