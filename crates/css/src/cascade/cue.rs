//! File-local WebVTT STYLE rules. These never enter a document stylesheet,
//! import resolver, font collection or image loader.

use super::computed::{CueClasses, CueStyle};
use super::engine::{Key, track_key};
use crate::Viewport;
use crate::selectors::{CueSelector, PseudoElement, parse_selectors};
use crate::syntax::{Cursor, MediaQueryList, Token, read_declaration, tokenize_bounded};
use crate::values::{Declaration, Longhand, Value};
use std::rc::Rc;

type Conditions = Rc<[Rc<MediaQueryList>]>;
pub(super) type Rule = (Key, Option<CueSelector>, Longhand, CueStyle, Option<Conditions>);
pub(super) const PROPERTIES: [Longhand; 5] = [
    Longhand::Color,
    Longhand::BackgroundColor,
    Longhand::FontWeight,
    Longhand::FontStyle,
    Longhand::DecorationLine,
];

fn declarations(mut body: Cursor) -> Vec<(bool, Longhand, CueStyle)> {
    let mut out = Vec::new();
    while !body.is_empty() {
        let mut item = body.take_until(|t| *t == Token::Semicolon);
        body.next();
        item.trim();
        let Some(Token::Ident(name)) = item.peek() else { continue };
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "color"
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
            match (property, value) {
                (Longhand::Color, Value::Color(c)) => style.color = Some(c),
                (Longhand::BackgroundColor, Value::Color(c)) => style.background = Some(c),
                (Longhand::FontWeight, Value::FontWeight(w)) => style.weight = Some(w),
                (Longhand::FontStyle, Value::FontStyle(s)) => style.slant = Some(s),
                (Longhand::DecorationLine, Value::DecorationLines(lines)) => {
                    style.underline = Some(lines.under)
                }
                _ => continue,
            }
            out.push((important, property, style));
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
        for sheet in sheets.iter().take(16) {
            if sheet.len() > 16 * 1024 {
                continue;
            }
            let Some(tokens) = tokenize_bounded(sheet, remaining) else { continue };
            remaining -= tokens.len();
            let mut input = Cursor::new(&tokens);
            let mut stack = Vec::new();
            let mut media: Option<Conditions> = None;
            while selectors > 0 {
                input.skip_whitespace();
                if input.is_empty() {
                    let Some((rest, outer)) = stack.pop() else { break };
                    input = rest;
                    media = outer;
                    continue;
                }
                if input.eat(&Token::CloseCurly) {
                    continue;
                }
                let mut head = input.take_until(|t| matches!(t, Token::OpenCurly | Token::Semicolon));
                if input.next() != Some(&Token::OpenCurly) {
                    continue;
                }
                let body = input.block(&Token::CloseCurly);
                head.trim();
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
                            stack.push((input, media));
                            input = body;
                            media = Some(path.into());
                        }
                    }
                    continue;
                }
                if !head.tokens().starts_with(&[Token::Colon, Token::Colon]) {
                    continue;
                }
                let Some(list) = parse_selectors(head) else { continue };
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
                        let winner = values.iter().filter(|v| v.1 == property).max_by_key(|v| v.0);
                        let Some(&(important, _, value)) = winner else { continue };
                        let key = track_key(important, selector.specificity);
                        rules.push((key, subject.cue_selector.clone(), property, value, media.clone()));
                    }
                }
            }
        }
        rules.sort_by_key(|rule| rule.0);
        Self((!rules.is_empty()).then(|| rules.into()))
    }

    /// Charge the rule array at the owning track, not at every shared cue.
    pub fn rule_bytes(&self) -> usize {
        self.0.as_deref().map_or(0, std::mem::size_of_val)
    }

    /// Resolve track conditions in the containing browsing context.
    pub fn for_viewport(&self, viewport: Viewport) -> Self {
        let Some(rules) = &self.0 else { return self.clone() };
        if rules.iter().all(|rule| rule.4.is_none()) {
            return self.clone();
        }
        let mut active = Vec::new();
        for (key, selector, property, value, media) in rules.iter() {
            if media.as_ref().is_none_or(|path| path.iter().all(|q| q.matches(viewport))) {
                active.push((*key, selector.clone(), *property, *value, None));
            }
        }
        Self((!active.is_empty()).then(|| active.into()))
    }

    pub fn with_track(&self, track: &Self) -> Self {
        let (Some(document), Some(local)) = (&self.0, &track.0) else {
            return if track.0.is_some() { track.clone() } else { self.clone() };
        };
        let mut rules: Vec<_> = document.iter().chain(local.iter()).cloned().collect();
        rules.sort_by_key(|rule| rule.0);
        Self(Some(rules.into()))
    }

    /// Bare ::cue applies once to the cue box, before markup and scoped rules.
    pub fn root_style(&self) -> CueStyle {
        let mut root = CueStyle::default();
        if let Some(rules) = &self.0 {
            for (_, selector, property, value, media) in rules.iter() {
                if selector.is_some() || media.is_some() {
                    continue;
                }
                match property {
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
