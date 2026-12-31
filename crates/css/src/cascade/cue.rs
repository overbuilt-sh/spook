//! File-local WebVTT STYLE rules. These never enter a document stylesheet,
//! import resolver, font collection or image loader.

use super::computed::{CueClasses, CueStyle};
use super::engine::{Key, UNLAYERED, rank, track_key};
use crate::Viewport;
use crate::background::{Shadow, ShadowValue};
use crate::selectors::{CueSelector, Namespaces, PseudoElement, parse_selectors};
use crate::syntax::{Cursor, MediaQueryList, Token, layer_name, read_declaration, tokenize_bounded};
use crate::values::{Color, Declaration, Length, Longhand, Value};
use std::rc::Rc;

pub(super) type PageLayers = std::collections::HashMap<Vec<String>, u32>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Layers {
    #[default]
    None,
    Page(Rc<PageLayers>),
    Track(Rc<[Vec<String>]>),
}

// As in document sheets, mentioning a.b also reserves a. Limit both
// path depth and total names before running the shared layer ordering.
fn register(names: &mut Vec<(Vec<String>, usize)>, path: &[String]) -> Option<u32> {
    if path.len() > 8 {
        return None;
    }
    let mut index = 0;
    for end in 1..=path.len() {
        index = match names.iter().position(|(known, _)| known == &path[..end]) {
            Some(i) => i,
            None if names.len() < 32 => {
                names.push((path[..end].to_vec(), 0));
                names.len() - 1
            }
            None => return None,
        };
    }
    Some(index as u32)
}

fn layer(key: Key) -> u32 {
    if key.0 == 2 { u32::MAX - key.3 } else { key.3 }
}

type Conditions = Rc<[Rc<MediaQueryList>]>;
type Shadows = Option<Rc<[ShadowValue]>>;
pub(super) type Rule = (Key, Option<CueSelector>, Longhand, CueStyle, Option<Conditions>, Shadows);
pub(super) const PROPERTIES: [Longhand; 10] = [
    Longhand::TextShadow,
    Longhand::Visibility,
    Longhand::Opacity,
    Longhand::WhiteSpaceCollapse,
    Longhand::TextWrapMode,
    Longhand::Color,
    Longhand::BackgroundColor,
    Longhand::FontWeight,
    Longhand::FontStyle,
    Longhand::DecorationLine,
];

fn declarations(mut body: Cursor) -> Vec<(bool, Longhand, CueStyle, Shadows)> {
    let mut out = Vec::new();
    while !body.is_empty() {
        let mut item = body.take_until(|t| *t == Token::Semicolon);
        body.next();
        item.trim();
        let Some(Token::Ident(name)) = item.peek() else { continue };
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "color"
                | "opacity"
                | "text-shadow"
                | "visibility"
                | "white-space"
                | "white-space-collapse"
                | "text-wrap-mode"
                | "background"
                | "background-color"
                | "font-weight"
                | "font-style"
                | "text-decoration"
                | "text-decoration-line"
        ) || item.tokens().iter().any(|t| match t {
            Token::Url(_) | Token::BadUrl | Token::OpenCurly => true,
            Token::Function(f) => !matches!(f.to_ascii_lowercase().as_str(), "rgb" | "rgba" | "hsl" | "hsla"),
            _ => false,
        }) {
            continue;
        }
        let mut parsed = Vec::new();
        read_declaration(&mut item, &mut parsed);
        for Declaration { property, value, important, .. } in parsed {
            let mut style = CueStyle::default();
            let mut shadows = None;
            match (property, value) {
                (Longhand::TextShadow, Value::Shadows(list)) => {
                    let list = &list[..list.len().min(CueClasses::MAX_SHADOWS)];
                    let supported = |l: &Length| matches!(l, Length::Px(_) | Length::Em(_));
                    if !list.iter().flat_map(|s| &s.lengths).all(supported) {
                        continue;
                    }
                    shadows = Some(Rc::from(list));
                }
                (Longhand::Visibility, Value::Flag(visible)) => style.visible = Some(visible),
                // Cue boxes are neither table rows nor flex items.
                (Longhand::Visibility, Value::Auto) => style.visible = Some(false),
                (Longhand::Opacity, Value::Number(n)) => style.opacity = Some(n.clamp(0.0, 1.0)),
                (Longhand::WhiteSpaceCollapse, Value::WhiteSpace(space)) => style.spaces = Some(space.spaces),
                (Longhand::TextWrapMode, Value::Flag(wraps)) => style.wraps = Some(wraps),
                (Longhand::Color, Value::MixedColor(tokens)) => {
                    style.color = Color::parse(&mut Cursor::new(&tokens)).or(style.color);
                }
                (Longhand::BackgroundColor, Value::MixedColor(tokens)) => {
                    style.background = Color::parse(&mut Cursor::new(&tokens)).or(style.background);
                }
                (Longhand::Color, Value::Color(c)) => style.color = Some(c),
                (Longhand::BackgroundColor, Value::Color(c)) => style.background = Some(c),
                // A valid background shorthand without a color resets it.
                // None would instead let an earlier background show through.
                (Longhand::BackgroundColor, Value::Initial | Value::Unset) => {
                    style.background = Some(crate::Color::TRANSPARENT)
                }
                (Longhand::FontWeight, Value::FontWeight(w)) => style.weight = Some(w as u16),
                (Longhand::FontStyle, Value::FontStyle(s)) => style.slant = Some(s),
                (Longhand::DecorationLine, Value::DecorationLines(lines)) => {
                    style.underline = Some(lines.under)
                }
                _ => continue,
            }
            out.push((important, property, style, shadows));
        }
    }
    out
}

impl CueClasses {
    /// Compile once per loaded track. Keep only concrete, resource-free
    /// values and the existing cue selector subset, never arbitrary CSS.
    pub fn from_webvtt(sheets: &[String]) -> Self {
        let mut rules: Vec<Rule> = Vec::new();
        let mut remaining = 4096;
        let mut selectors = 32;
        let mut queries = 32;
        let mut names: Vec<(Vec<String>, usize)> = Vec::new();
        let mut anonymous = 0;
        for sheet in sheets.iter().take(16) {
            if sheet.len() > 16 * 1024 {
                continue;
            }
            let Some(tokens) = tokenize_bounded(sheet, remaining) else { continue };
            remaining -= tokens.len();
            let mut input = Cursor::new(&tokens);
            let mut stack = Vec::new();
            let mut media: Option<Conditions> = None;
            let mut current = UNLAYERED;
            while selectors > 0 {
                input.skip_whitespace();
                if input.is_empty() {
                    let Some((rest, outer, parent)) = stack.pop() else { break };
                    input = rest;
                    media = outer;
                    current = parent;
                    continue;
                }
                if input.eat(&Token::CloseCurly) {
                    continue;
                }
                let mut head = input.take_until(|t| matches!(t, Token::OpenCurly | Token::Semicolon));
                let block = input.next() == Some(&Token::OpenCurly);
                head.trim();
                if matches!(head.peek(), Some(Token::AtKeyword(n)) if n.eq_ignore_ascii_case("layer")) {
                    head.next();
                    head.trim();
                    let around = names.get(current as usize).map_or(&[][..], |(path, _)| path.as_slice());
                    if !block {
                        let list = head.split_commas();
                        if list.len() > 32 {
                            continue;
                        }
                        let paths = list.into_iter().map(|c| layer_name(c, around));
                        if let Some(paths) = paths.collect::<Option<Vec<_>>>() {
                            for path in paths {
                                register(&mut names, &path);
                            }
                        }
                        continue;
                    }
                    let body = input.block(&Token::CloseCurly);
                    if stack.len() >= 8 {
                        continue;
                    }
                    let path = if head.is_empty() {
                        anonymous += 1;
                        let mut path = around.to_vec();
                        path.push(format!("({anonymous})"));
                        path
                    } else {
                        let Some(path) = layer_name(head, around) else { continue };
                        path
                    };
                    let Some(index) = register(&mut names, &path) else { continue };
                    stack.push((input, media.clone(), current));
                    current = index;
                    input = body;
                    continue;
                }
                if !block {
                    continue;
                }
                let body = input.block(&Token::CloseCurly);
                // Visit nested groups in source order, sharing the same
                // limits across all sheets. Never resolve imports or fonts.
                if let Some(Token::AtKeyword(name)) = head.peek() {
                    if name.eq_ignore_ascii_case("media") && queries > 0 && stack.len() < 8 {
                        queries -= 1;
                        head.next();
                        head.trim();
                        if !head.is_empty() {
                            let mut path = media.as_deref().unwrap_or_default().to_vec();
                            path.push(Rc::new(MediaQueryList::parse(head)));
                            stack.push((input, media, current));
                            input = body;
                            media = Some(path.into());
                        }
                    }
                    continue;
                }
                if !head.tokens().starts_with(&[Token::Colon, Token::Colon]) {
                    continue;
                }
                let Some(list) = parse_selectors(head, &Namespaces::default()) else { continue };
                let values = declarations(body);
                for selector in list.0.into_iter().take(selectors) {
                    selectors -= 1;
                    let subject = selector.subject;
                    if subject.pseudo_element != Some(PseudoElement::Cue)
                        || !selector.ancestry.is_empty()
                        || subject.tag.is_some()
                        || !subject.ids.is_empty()
                        || !subject.classes.is_empty()
                        || !subject.attributes.is_empty()
                        || !subject.pseudo_classes.is_empty()
                        || subject.reach.is_some()
                    {
                        continue;
                    }
                    // Retain only the winning declaration per property here,
                    // bounding the stored rules even for long selector lists.
                    for property in PROPERTIES {
                        if subject.cue_selector.is_some()
                            && matches!(
                                property,
                                Longhand::Opacity
                                    | Longhand::WhiteSpaceCollapse
                                    | Longhand::TextWrapMode
                                    | Longhand::TextShadow
                            )
                        {
                            continue;
                        }
                        let winner = values.iter().filter(|v| v.1 == property).max_by_key(|v| v.0);
                        let Some((important, _, value, shadows)) = winner else { continue };
                        let key = track_key(*important, selector.specificity, current);
                        let selector = subject.cue_selector.clone();
                        rules.push((key, selector, property, *value, media.clone(), shadows.clone()));
                    }
                }
            }
        }
        let layers = if names.is_empty() || rules.is_empty() {
            Layers::None
        } else {
            let ranks = rank(&names);
            for (key, ..) in &mut rules {
                if let Some(&position) = ranks.get(layer(*key) as usize) {
                    *key = track_key(key.0 == 2, key.4, position);
                }
            }
            let mut paths = vec![Vec::new(); names.len()];
            for ((path, _), position) in names.into_iter().zip(ranks) {
                paths[position as usize - 1] = path;
            }
            Layers::Track(paths.into())
        };
        rules.sort_by_key(|rule| rule.0);
        Self((!rules.is_empty()).then(|| rules.into()), layers)
    }

    /// Charge shared rules and layer paths once at the owning track.
    pub fn rule_bytes(&self) -> usize {
        let entries = self.0.as_deref().unwrap_or_default();
        let rules = std::mem::size_of_val(entries)
            + entries.iter().filter_map(|r| r.5.as_deref()).map(std::mem::size_of_val).sum::<usize>();
        let Layers::Track(paths) = &self.1 else { return rules };
        rules
            + std::mem::size_of_val(&**paths)
            + paths.iter().map(|path| std::mem::size_of_val(path.as_slice())).sum::<usize>()
            + paths.iter().flatten().map(String::capacity).sum::<usize>()
    }

    /// Resolve track conditions in the containing browsing context.
    pub fn for_viewport(&self, viewport: Viewport) -> Self {
        let Some(rules) = &self.0 else { return self.clone() };
        if rules.iter().all(|rule| rule.4.is_none()) {
            return self.clone();
        }
        let mut active = Vec::new();
        for (key, selector, property, value, media, shadows) in rules.iter() {
            if media.as_ref().is_none_or(|path| path.iter().all(|q| q.matches(viewport))) {
                active.push((*key, selector.clone(), *property, *value, None, shadows.clone()));
            }
        }
        Self((!active.is_empty()).then(|| active.into()), self.1.clone())
    }

    pub fn with_track(&self, track: &Self) -> Self {
        let Some(local) = &track.0 else { return self.clone() };
        let reorder = matches!((&self.1, &track.1), (Layers::Page(_), Layers::Track(_)));
        if self.0.is_none() && !reorder {
            return track.clone();
        }
        let document = self.0.as_deref().unwrap_or_default();
        let mut rules: Vec<_> = document.iter().chain(local.iter()).cloned().collect();
        if let (Layers::Page(page), Layers::Track(paths)) = (&self.1, &track.1) {
            // Existing names reopen their page layer. New children come
            // after existing children, just before their parent's own rules.
            // The implicit outer layer follows the same convention.
            rules.sort_by_cached_key(|rule| {
                let key = rule.0;
                let (mut parent, mut child) = (layer(key), UNLAYERED);
                if key.6 == usize::MAX && parent != UNLAYERED {
                    let path = &paths[parent as usize - 1];
                    child = parent;
                    parent = UNLAYERED;
                    for end in (1..=path.len()).rev() {
                        if let Some(&known) = page.get(&path[..end]) {
                            parent = known;
                            if end == path.len() {
                                child = UNLAYERED;
                            }
                            break;
                        }
                    }
                }
                if key.0 == 2 {
                    parent = u32::MAX - parent;
                    child = u32::MAX - child;
                }
                (key.0, key.1, key.2, parent, child, key.4, key.5, key.6)
            });
        } else {
            rules.sort_by_key(|rule| rule.0);
        }
        Self(Some(rules.into()), Layers::None)
    }

    pub const MAX_SHADOWS: usize = 4;

    /// None leaves the computed document value in force. An empty list
    /// explicitly clears it. Resolve em against the full-size cue face.
    pub fn track_shadows(&self, size: f32) -> Option<Vec<Shadow>> {
        let rule = self
            .0
            .as_ref()?
            .iter()
            .rev()
            .find(|r| r.1.is_none() && r.2 == Longhand::TextShadow && r.4.is_none())?;
        let mut result = Vec::new();
        for entry in rule.5.as_deref()? {
            let [x, y, blur, _] = entry.lengths.each_ref().map(|l| match l {
                Length::Px(v) => *v,
                Length::Em(v) => v * size,
                _ => unreachable!(),
            });
            result.push(Shadow {
                color: entry.color,
                exact: None,
                offset: [x, y],
                blur,
                spread: 0.0,
                inset: false,
            });
        }
        Some(result)
    }

    /// Bare ::cue applies once to the cue box, before markup and scoped rules.
    pub fn root_style(&self) -> CueStyle {
        let mut root = CueStyle::default();
        if let Some(rules) = &self.0 {
            for (_, selector, property, value, media, _) in rules.iter() {
                if selector.is_some() || media.is_some() {
                    continue;
                }
                match property {
                    Longhand::Visibility => root.visible = value.visible,
                    Longhand::Opacity => root.opacity = value.opacity,
                    Longhand::WhiteSpaceCollapse => root.spaces = value.spaces,
                    Longhand::TextWrapMode => root.wraps = value.wraps,
                    Longhand::Color => root.color = value.color,
                    Longhand::BackgroundColor => root.background = value.background,
                    Longhand::FontWeight => root.weight = value.weight,
                    Longhand::FontStyle => root.slant = value.slant,
                    Longhand::DecorationLine => root.underline = value.underline,
                    _ => {}
                }
            }
        }
        root
    }
}
