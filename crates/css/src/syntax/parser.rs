//! <https://drafts.csswg.org/css-syntax/#parsing>

use super::condition::Condition;
use super::{Cursor, MediaQueryList, Token, tokenize};
use crate::selectors::{SelectorList, parse_selectors};
use crate::values::counter_style::{CounterStyle, counter_style};
use crate::values::font::{self, FontFace, FontPalette};
use crate::values::{Declaration, parse_property};
use std::collections::HashMap;
use std::rc::Rc;

/// How deeply conditional rules may nest before their contents are ignored.
const MAX_RULE_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: SelectorList,
    pub declarations: Rc<[Declaration]>,
    /// Every enclosing `@media` condition; all must match.
    pub media: Vec<Rc<MediaQueryList>>,
    /// Index into [`Stylesheet::layers`].
    pub layer: Option<usize>,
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
}

#[derive(Clone, Debug)]
pub(crate) struct FontPaletteRule {
    pub media: Vec<Rc<MediaQueryList>>,
    pub palette: Rc<FontPalette>,
}

#[derive(Clone, Debug)]
pub(crate) struct FontFaceRule {
    pub media: Vec<Rc<MediaQueryList>>,
    pub face: Rc<FontFace>,
}

#[derive(Clone, Debug)]
pub(crate) struct CounterStyleRule {
    pub media: Vec<Rc<MediaQueryList>>,
    pub name: Rc<str>,
    pub style: Rc<CounterStyle>,
}

impl Stylesheet {
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }
}

/// Every rule around the current one.
#[derive(Clone, Default)]
struct Surroundings {
    media: Vec<Rc<MediaQueryList>>,
    layer: Vec<String>,
    depth: usize,
}

pub fn parse_stylesheet(css: &str) -> Stylesheet {
    parse_stylesheet_at(css, &|_| None)
}

/// Parses a style sheet whose addresses are relative. `absolute` makes them
/// absolute, or leaves them alone. Those that are only a fragment always mean
/// the document that uses them.
pub fn parse_stylesheet_at(css: &str, absolute: &dyn Fn(&str) -> Option<String>) -> Stylesheet {
    let absolute = |address: &str| if address.starts_with('#') { None } else { absolute(address) };
    let mut tokens = tokenize(css);
    let mut after_url = false;
    for token in &mut tokens {
        if let Token::Url(address) = token
            && let Some(resolved) = absolute(address)
        {
            *address = resolved;
        }
        if let Token::String(address) = token
            && after_url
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
    let mut sheet = Stylesheet::default();
    parse_rules(Cursor::new(&tokens), &Surroundings::default(), &mut sheet);
    sheet
}

impl Stylesheet {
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
fn layer_name(mut cursor: Cursor, around: &[String]) -> Option<Vec<String>> {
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

fn parse_rules(mut cursor: Cursor, around: &Surroundings, sheet: &mut Stylesheet) {
    loop {
        cursor.skip_whitespace();
        match cursor.peek() {
            None => return,
            Some(Token::HtmlComment) => _ = cursor.next(),
            Some(Token::AtKeyword(name)) => {
                cursor.next();
                let prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
                if cursor.next() != Some(&Token::OpenCurly) {
                    if name == "layer" {
                        // Only sets the order.
                        for name in prelude.split_commas() {
                            if let Some(path) = layer_name(name, &around.layer) {
                                sheet.layer(&path);
                            }
                        }
                    }
                    continue;
                }
                let block = cursor.block(&Token::CloseCurly);
                if around.depth >= MAX_RULE_DEPTH {
                    continue;
                }
                let mut inner = Surroundings { depth: around.depth + 1, ..around.clone() };
                match name.as_str() {
                    "media" => inner.media.push(Rc::new(MediaQueryList::parse(prelude))),
                    "supports" if is_supported(prelude) => {}
                    "counter-style" => {
                        if let Some((name, style)) = counter_style(prelude, block, false) {
                            let (media, style) = (inner.media, style.into());
                            sheet.counter_styles.push(CounterStyleRule { media, name, style });
                        }
                        continue;
                    }
                    "font-palette-values" => {
                        if let Some(palette) = font::font_palette(prelude, block) {
                            let (media, palette) = (inner.media, palette.into());
                            sheet.font_palettes.push(FontPaletteRule { media, palette });
                        }
                        continue;
                    }
                    "font-face" => {
                        if let Some(face) = font::font_face(block) {
                            sheet.font_faces.push(FontFaceRule { media: inner.media, face: face.into() });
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
                let prelude = cursor.take_until(|t| *t == Token::OpenCurly);
                if cursor.next().is_none() {
                    return;
                }
                let block = cursor.block(&Token::CloseCurly);
                let Some(selectors) = parse_selectors(prelude) else { continue };
                let declarations = parse_declaration_block(block);
                if !declarations.is_empty() {
                    let layer = (!around.layer.is_empty()).then(|| sheet.layer(&around.layer));
                    sheet.rules.push(StyleRule {
                        selectors,
                        declarations: declarations.into(),
                        media: around.media.clone(),
                        layer,
                    });
                }
            }
        }
    }
}

/// What `CSS.supports` says about a condition, which may be a declaration
/// without the parentheses around it.
pub fn supports(condition: &str) -> bool {
    is_supported(Cursor::new(&tokenize(condition)))
        || is_supported(Cursor::new(&tokenize(&format!("({condition})"))))
}

/// <https://drafts.csswg.org/css-conditional/#at-supports>
fn is_supported(prelude: Cursor) -> bool {
    let test = |function: Option<&str>, mut body: Cursor| match function {
        None => {
            let mut rest = body;
            rest.take_until(|t| *t == Token::Semicolon);
            Some(rest.is_empty() && !parse_declaration_block(body).is_empty())
        }
        Some("selector") => {
            body.trim();
            Some(parse_selectors(body).is_some_and(|list| list.0.len() == 1))
        }
        Some("font-tech") => Some(font::is_known_tech(body)),
        Some("font-format") => Some(font::is_known_format(body)),
        Some("at-rule") => Some(false),
        Some(_) => None,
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
        item.skip_whitespace();
        let Some(Token::Ident(name)) = item.next() else { continue };
        item.skip_whitespace();
        if !item.eat(&Token::Colon) {
            continue;
        }
        let value = item.take_until(|t| *t == Token::Delim('!'));
        let important = if item.next().is_some() {
            item.trim();
            match item.next() {
                Some(Token::Ident(word)) if word.eq_ignore_ascii_case("important") && item.is_empty() => true,
                _ => continue,
            }
        } else {
            false
        };
        parse_property(name, value, important, &mut declarations);
    }
    declarations
}
