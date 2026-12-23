use super::{
    AttributeMatch, AttributeSelector, Combinator, Compound, PseudoClass, PseudoElement, Selector,
    SelectorList, State,
};
use crate::syntax::{Cursor, Token, tokenize};

const MAX_NESTING: usize = 8;

/// Parses a selector list. One invalid selector invalidates the whole list.
pub fn parse_selector_list(css: &str) -> Option<SelectorList> {
    parse_selectors(Cursor::new(&tokenize(css)))
}

pub fn parse_selectors(cursor: Cursor) -> Option<SelectorList> {
    parse_nested(cursor, 0)
}

fn parse_nested(cursor: Cursor, depth: usize) -> Option<SelectorList> {
    if depth > MAX_NESTING {
        return None;
    }
    cursor
        .split_commas()
        .into_iter()
        .map(|c| parse_selector(c, depth))
        .collect::<Option<Vec<_>>>()
        .map(SelectorList)
}

fn parse_selector(mut cursor: Cursor, depth: usize) -> Option<Selector> {
    cursor.skip_whitespace();
    let mut subject = parse_compound(&mut cursor, depth)?;
    let mut ancestry = Vec::new();
    loop {
        let spaced = cursor.skip_whitespace();
        let combinator = match cursor.peek() {
            None => break,
            Some(Token::Delim('>')) => Combinator::Child,
            Some(Token::Delim('+')) => Combinator::NextSibling,
            Some(Token::Delim('~')) => Combinator::SubsequentSibling,
            Some(_) if spaced => Combinator::Descendant,
            Some(_) => return None,
        };
        if combinator != Combinator::Descendant {
            cursor.next();
            cursor.skip_whitespace();
        }
        // Nothing is inside of a pseudo-element.
        if subject.pseudo_element.is_some() {
            return None;
        }
        let next = parse_compound(&mut cursor, depth)?;
        ancestry.push((combinator, std::mem::replace(&mut subject, next)));
    }
    if depth > 0 && subject.pseudo_element.is_some() {
        return None;
    }
    ancestry.reverse();
    let specificity = ancestry.iter().fold(subject.specificity(), |sum, (_, c)| sum.plus(c.specificity()));
    Some(Selector { subject, ancestry, specificity })
}

fn parse_compound(cursor: &mut Cursor, depth: usize) -> Option<Compound> {
    let mut compound = Compound::default();
    let mut any = true;
    match cursor.peek() {
        Some(Token::Ident(name)) => compound.tag = Some(name.to_ascii_lowercase()),
        Some(Token::Delim('*')) => {}
        _ => any = false,
    }
    if any {
        cursor.next();
    }
    loop {
        match cursor.peek() {
            Some(Token::Hash(id)) => {
                compound.ids.push(id.clone());
                cursor.next();
            }
            Some(Token::Delim('.')) => {
                cursor.next();
                let Some(Token::Ident(class)) = cursor.next() else { return None };
                compound.classes.push(class.clone());
            }
            Some(Token::OpenSquare) => {
                cursor.next();
                compound.attributes.push(parse_attribute(cursor.block(&Token::CloseSquare))?);
            }
            Some(Token::Colon) => {
                cursor.next();
                if let Some(element) = parse_pseudo_element(cursor)? {
                    if compound.pseudo_element.replace(element).is_some() {
                        return None;
                    }
                } else {
                    compound.pseudo_classes.push(parse_pseudo(cursor, depth)?);
                }
            }
            _ => return any.then_some(compound),
        }
        any = true;
    }
}

fn parse_attribute(mut cursor: Cursor) -> Option<AttributeSelector> {
    cursor.skip_whitespace();
    let Some(Token::Ident(name)) = cursor.next() else { return None };
    let mut selector = AttributeSelector {
        name: name.to_ascii_lowercase(),
        operator: AttributeMatch::Exists,
        value: String::new(),
        ignore_case: false,
    };
    cursor.skip_whitespace();
    let Some(token) = cursor.next() else { return Some(selector) };
    selector.operator = match token {
        Token::Delim('=') => AttributeMatch::Equals,
        Token::Delim('~') => AttributeMatch::Includes,
        Token::Delim('|') => AttributeMatch::DashMatch,
        Token::Delim('^') => AttributeMatch::Prefix,
        Token::Delim('$') => AttributeMatch::Suffix,
        Token::Delim('*') => AttributeMatch::Substring,
        _ => return None,
    };
    if selector.operator != AttributeMatch::Equals && !cursor.eat(&Token::Delim('=')) {
        return None;
    }
    cursor.skip_whitespace();
    let (Token::Ident(value) | Token::String(value)) = cursor.next()? else { return None };
    selector.value.clone_from(value);
    cursor.skip_whitespace();
    match cursor.next() {
        None => {}
        Some(Token::Ident(flag)) if flag.eq_ignore_ascii_case("i") => selector.ignore_case = true,
        Some(Token::Ident(flag)) if flag.eq_ignore_ascii_case("s") => {}
        Some(_) => return None,
    }
    Some(selector)
}

/// Reads what follows the first colon if it is a pseudo-element. The outer
/// `None` means that it is not valid.
fn parse_pseudo_element(cursor: &mut Cursor) -> Option<Option<PseudoElement>> {
    let mut ahead = *cursor;
    let double = ahead.eat(&Token::Colon);
    let element = match ahead.next()? {
        Token::Ident(name) => match name.to_ascii_lowercase().as_str() {
            "before" => PseudoElement::Before,
            "after" => PseudoElement::After,
            "first-letter" => PseudoElement::FirstLetter,
            "first-line" => PseudoElement::Other,
            "marker" if double => PseudoElement::Marker,
            "placeholder" | "-webkit-input-placeholder" if double => PseudoElement::Placeholder,
            "selection"
            | "backdrop"
            | "file-selector-button"
            | "cue"
            | "target-text"
            | "spelling-error"
            | "grammar-error"
            | "details-content"
            | "view-transition"
                if double =>
            {
                PseudoElement::Other
            }
            name if double && name.starts_with("-webkit-") => PseudoElement::Other,
            _ => return if double { None } else { Some(None) },
        },
        Token::Function(name) if double => {
            ahead.block(&Token::CloseParen);
            match name.to_ascii_lowercase().as_str() {
                "highlight" | "part" | "slotted" | "cue" => PseudoElement::Other,
                name if name.starts_with("view-transition") => PseudoElement::Other,
                _ => return None,
            }
        }
        _ => return Some(None),
    };
    *cursor = ahead;
    Some(Some(element))
}

fn parse_pseudo(cursor: &mut Cursor, depth: usize) -> Option<PseudoClass> {
    match cursor.next()? {
        Token::Ident(name) => {
            let name = name.to_ascii_lowercase();
            let nth = |a, b, from_end, of_type| PseudoClass::Nth { a, b, from_end, of_type };
            Some(match name.as_str() {
                "root" => PseudoClass::Root,
                "empty" => PseudoClass::Empty,
                "link" | "any-link" => PseudoClass::Link,
                "first-child" => nth(0, 1, false, false),
                "last-child" => nth(0, 1, true, false),
                "first-of-type" => nth(0, 1, false, true),
                "last-of-type" => nth(0, 1, true, true),
                "only-child" => PseudoClass::OnlyChild,
                "visited" => PseudoClass::Never,
                // Only means something in the style sheets of a shadow tree,
                // which do not take part in the cascade yet.
                "host" => PseudoClass::Never,
                "hover" => PseudoClass::State(State::Hover),
                "active" => PseudoClass::State(State::Active),
                "focus" => PseudoClass::State(State::Focus),
                "focus-visible" => PseudoClass::State(State::FocusVisible),
                "focus-within" => PseudoClass::State(State::FocusWithin),
                "target" => PseudoClass::State(State::Target),
                "checked" => PseudoClass::State(State::Checked),
                "indeterminate" => PseudoClass::State(State::Indeterminate),
                "enabled" => PseudoClass::State(State::Enabled),
                "disabled" => PseudoClass::State(State::Disabled),
                "placeholder-shown" => PseudoClass::State(State::PlaceholderShown),
                "read-write" => PseudoClass::State(State::ReadWrite),
                "read-only" => PseudoClass::State(State::ReadOnly),
                "required" => PseudoClass::State(State::Required),
                "optional" => PseudoClass::State(State::Optional),
                "defined" => PseudoClass::State(State::Defined),
                "scope" => PseudoClass::State(State::Scope),
                _ => return None,
            })
        }
        Token::Function(name) => {
            let body = cursor.block(&Token::CloseParen);
            Some(match name.as_str() {
                "host" | "host-context" => {
                    let list = parse_nested(body, depth + 1)?;
                    let compound = list.0.len() == 1 && list.0[0].ancestry.is_empty();
                    compound.then_some(PseudoClass::Never)?
                }
                "lang" => PseudoClass::Lang(
                    body.split_commas()
                        .into_iter()
                        .map(|mut part| {
                            part.trim();
                            let (Token::Ident(range) | Token::String(range)) = part.next()? else {
                                return None;
                            };
                            part.is_empty().then(|| range.to_ascii_lowercase())
                        })
                        .collect::<Option<_>>()?,
                ),
                "dir" => {
                    let mut body = body;
                    body.trim();
                    let Some(Token::Ident(direction)) = body.next() else { return None };
                    match direction.to_ascii_lowercase().as_str() {
                        _ if !body.is_empty() => return None,
                        "ltr" => PseudoClass::Dir(false),
                        "rtl" => PseudoClass::Dir(true),
                        _ => PseudoClass::Never,
                    }
                }
                "not" => PseudoClass::Not(parse_nested(body, depth + 1)?),
                "is" => PseudoClass::Is(parse_nested(body, depth + 1)?),
                "where" => PseudoClass::Where(parse_nested(body, depth + 1)?),
                "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                    let (a, b) = parse_nth(body)?;
                    PseudoClass::Nth { a, b, from_end: name.contains("last"), of_type: name.contains("type") }
                }
                _ => return None,
            })
        }
        _ => None,
    }
}

/// <https://drafts.csswg.org/css-syntax/#anb-microsyntax>
///
/// The tokenizer splits `2n+1` and `2n-1` differently, so the tokens are
/// written back out as text and read from that.
fn parse_nth(mut cursor: Cursor) -> Option<(i32, i32)> {
    let mut text = String::new();
    while let Some(token) = cursor.next() {
        match token {
            Token::Whitespace => {}
            Token::Ident(name) => text.push_str(&name.to_ascii_lowercase()),
            Token::Number(n) if text.ends_with('n') && *n >= 0.0 => text.push_str(&format!("+{n}")),
            Token::Number(n) => text.push_str(&n.to_string()),
            Token::Dimension(n, unit) => text.push_str(&format!("{n}{unit}")),
            Token::Delim(c @ ('+' | '-')) => text.push(*c),
            _ => return None,
        }
    }
    match text.as_str() {
        "even" => return Some((2, 0)),
        "odd" => return Some((2, 1)),
        _ => {}
    }
    let Some((a, b)) = text.split_once('n') else { return Some((0, text.parse().ok()?)) };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        _ => a.parse().ok()?,
    };
    let b = if b.is_empty() { 0 } else { b.trim_start_matches('+').parse().ok()? };
    Some((a, b))
}
