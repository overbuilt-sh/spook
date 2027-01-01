//! Generated content: <https://drafts.csswg.org/css-content/> and
//! <https://drafts.csswg.org/css-lists/#auto-numbering>

use super::counter_style::custom_ident;
use super::image::{self, ImageSet};
use super::link;
use super::property::{self, list_style};
use super::{Length, ListStyle, Value};
use crate::cssom::write_tokens;
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// One part of a `content` value.
#[derive(Clone, Debug, PartialEq)]
pub enum ContentItem {
    Text(Rc<str>),
    Attribute(Rc<str>),
    Image(Rc<str>),
    /// Known gap: gradients in it do not show.
    Set(Rc<ImageSet<Length>>),
    Counter(Rc<str>, ListStyle),
    /// All counters of that name, with a text in between.
    Counters(Rc<str>, Rc<str>, ListStyle),
    /// Whether it opens or closes, and whether it shows.
    Quote {
        open: bool,
        visible: bool,
    },
}

impl ContentItem {
    /// The address of a picture.
    pub fn picture(&self) -> Option<&Rc<str>> {
        match self {
            Self::Image(address) => Some(address),
            Self::Set(set) => set.address(),
            _ => None,
        }
    }
}

/// What `content` says, unless that is `normal` or `none`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub items: Vec<ContentItem>,
    /// What screen readers get in place of these:
    /// <https://drafts.csswg.org/css-content/#alt>
    pub alternative: Option<Vec<ContentItem>>,
}

/// Counter names and what they are set to or changed by.
pub type CounterChanges = Rc<[(Rc<str>, i32)]>;

/// Opening and closing marks for each level of quotes.
pub type Pairs = Rc<[[Rc<str>; 2]]>;

/// <https://drafts.csswg.org/css-content/#quotes>
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Quotes {
    /// Those of the language around the element.
    #[default]
    Auto,
    /// Those that the parent uses, whatever the language.
    MatchParent,
    /// There are no pairs if it is `none`.
    Pairs(Pairs),
}

/// Properties of generated content that few elements have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeneratedStyle {
    /// The generated group shares its node with a distinct scroll container.
    pub is_marker_group: bool,
    /// Set on layout copies of ::scroll-marker styles to identify the
    /// scroller separately from the originating element of the hit.
    pub marker_owner: Option<spook_dom::NodeId>,
    pub marker_column: Option<usize>,
    /// Set on the summary that a `<details>` without one has, for hits.
    pub is_default_summary: bool,
    /// Set on markers that are a bullet or a triangle. These are drawings, so
    /// the font that has them does not make lines higher.
    pub is_symbol: bool,
    pub view_name: Option<Rc<str>>,
    pub view_classes: Option<Rc<[Rc<str>]>>,
    /// `None` is `normal` or `none`.
    pub content: Option<Rc<Content>>,
    /// Whether that is `none`, as only `normal` leaves markers as they are.
    pub is_without: bool,
    pub reset: Option<CounterResets>,
    pub increment: Option<CounterChanges>,
    pub set: Option<CounterChanges>,
}

pub fn view_names(mut cursor: Cursor, multiple: bool) -> Option<Rc<[Rc<str>]>> {
    cursor.trim();
    if matches!(cursor.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none")) {
        return Some(Rc::from([]));
    }
    let mut names = vec![custom_ident(&mut cursor)?];
    if !multiple && ["auto", "match-element"].iter().any(|word| names[0].eq_ignore_ascii_case(word)) {
        names[0] = names[0].to_ascii_lowercase().into();
    }
    while multiple && cursor.skip_whitespace() {
        names.push(custom_ident(&mut cursor)?);
    }
    cursor.is_empty().then(|| names.into())
}

fn counter(name: &str, mut body: Cursor) -> Option<ContentItem> {
    body.skip_whitespace();
    let counter = custom_ident(&mut body)?;
    body.skip_whitespace();
    let mut separator = None;
    if name == "counters" {
        if !body.eat(&Token::Comma) {
            return None;
        }
        body.skip_whitespace();
        let Some(Token::String(text)) = body.next() else { return None };
        separator = Some(text.as_str().into());
        body.skip_whitespace();
    }
    let mut style = ListStyle::Named("decimal".into());
    if body.eat(&Token::Comma) {
        body.skip_whitespace();
        style = list_style(&mut body)?;
        body.skip_whitespace();
    }
    body.is_empty().then_some(match separator {
        Some(separator) => ContentItem::Counters(counter, separator, style),
        None => ContentItem::Counter(counter, style),
    })
}

/// The address in `url(a)` or `url("a")`.
pub fn url(cursor: &mut Cursor) -> Option<Rc<str>> {
    let mut ahead = *cursor;
    let address = match ahead.next()? {
        Token::Url(address) => address.as_str().into(),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            let mut body = ahead.block(&Token::CloseParen);
            body.skip_whitespace();
            let Some(Token::String(address)) = body.next() else { return None };
            body.trim();
            if body.is_empty() {
                address.as_str().into()
            } else {
                link::of_url(body)?;
                format!("{address}{}{}", link::OF_URL, write_tokens(&link::ordered(body))).into()
            }
        }
        _ => return None,
    };
    *cursor = ahead;
    Some(address)
}

/// A list of parts, or `None` inside for `none` and `normal`.
pub fn content(mut cursor: Cursor) -> Option<Option<Rc<Content>>> {
    let mut items = Vec::new();
    let mut alternative = None;
    while !cursor.is_empty() {
        if let Some(address) = url(&mut cursor) {
            items.push(ContentItem::Image(address));
            cursor.skip_whitespace();
            continue;
        }
        let mut ahead = cursor;
        if let Some(image::Image::Set(set)) = image::image(&mut ahead) {
            items.push(ContentItem::Set(set));
            cursor = ahead;
            cursor.skip_whitespace();
            continue;
        }
        items.push(match cursor.next()? {
            Token::String(text) => ContentItem::Text(text.as_str().into()),
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                let mut body = cursor.block(&Token::CloseParen);
                match name.as_str() {
                    "attr" => {
                        body.skip_whitespace();
                        let Some(Token::Ident(attribute)) = body.next() else { return None };
                        ContentItem::Attribute(attribute.as_str().into())
                    }
                    "counter" | "counters" => counter(&name, body)?,
                    _ => return None,
                }
            }
            Token::Ident(word) => {
                let word = word.to_ascii_lowercase();
                let quote = |open, visible| ContentItem::Quote { open, visible };
                match word.as_str() {
                    "none" | "normal" if items.is_empty() => {
                        cursor.skip_whitespace();
                        // Nothing at all is `none`.
                        let content = (word == "none").then(Rc::default);
                        return cursor.is_empty().then_some(content);
                    }
                    "open-quote" => quote(true, true),
                    "close-quote" => quote(false, true),
                    "no-open-quote" => quote(true, false),
                    "no-close-quote" => quote(false, false),
                    _ => return None,
                }
            }
            Token::Delim('/') if !items.is_empty() => {
                cursor.skip_whitespace();
                let spoken = content(cursor)??;
                let is_text = |item: &ContentItem| {
                    !matches!(item, ContentItem::Image(_) | ContentItem::Set(_) | ContentItem::Quote { .. })
                };
                if spoken.items.is_empty()
                    || spoken.alternative.is_some()
                    || !spoken.items.iter().all(is_text)
                {
                    return None;
                }
                alternative = Some(spoken.items.clone());
                break;
            }
            _ => return None,
        });
        cursor.skip_whitespace();
    }
    (!items.is_empty()).then(|| Some(Content { items, alternative }.into()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct CounterReset {
    pub name: Rc<str>,
    /// Without a number, reversed counters start with that of their items.
    pub value: Option<i32>,
    pub reversed: bool,
}

pub type CounterResets = Rc<[CounterReset]>;

/// `none`, or names that each may have a number after them. Those in
/// `reversed()` count down.
pub fn counter_resets(mut cursor: Cursor) -> Option<CounterResets> {
    let mut resets = Vec::new();
    if matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("none")) {
        cursor.next();
        cursor.skip_whitespace();
        return cursor.is_empty().then(|| resets.into());
    }
    while !cursor.is_empty() {
        let reversed = matches!(cursor.peek(), Some(Token::Function(name)) if name == "reversed");
        let name = if reversed {
            cursor.next();
            let mut body = cursor.block(&Token::CloseParen);
            body.trim();
            custom_ident(&mut body).filter(|_| body.is_empty())?
        } else {
            custom_ident(&mut cursor)?
        };
        cursor.skip_whitespace();
        resets.push(CounterReset { name, value: integer(&mut cursor), reversed });
    }
    (!resets.is_empty()).then(|| resets.into())
}

/// Leave the next counter name or reversed() untouched. Anything else left
/// over will fail to parse as the next counter.
fn integer(cursor: &mut Cursor) -> Option<i32> {
    let mut ahead = *cursor;
    let Value::Number(number) = property::integer(&mut ahead)? else { return None };
    *cursor = ahead;
    cursor.skip_whitespace();
    Some(number as i32)
}

/// `none`, or names that each may have a number after them.
pub fn counter_changes(mut cursor: Cursor, default: i32) -> Option<CounterChanges> {
    let mut changes = Vec::new();
    if matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("none")) {
        cursor.next();
        cursor.skip_whitespace();
        return cursor.is_empty().then(|| changes.into());
    }
    while !cursor.is_empty() {
        let name = custom_ident(&mut cursor)?;
        cursor.skip_whitespace();
        let value = integer(&mut cursor).unwrap_or(default);
        changes.push((name, value));
    }
    (!changes.is_empty()).then(|| changes.into())
}

pub fn quotes(mut cursor: Cursor) -> Option<Quotes> {
    if let Some(Token::Ident(word)) = cursor.peek() {
        cursor.next();
        cursor.skip_whitespace();
        return match word.to_ascii_lowercase().as_str() {
            _ if !cursor.is_empty() => None,
            "auto" => Some(Quotes::Auto),
            "match-parent" => Some(Quotes::MatchParent),
            "none" => Some(Quotes::Pairs(Vec::new().into())),
            _ => None,
        };
    }
    let mut marks: Vec<Rc<str>> = Vec::new();
    while !cursor.is_empty() {
        let Some(Token::String(mark)) = cursor.next() else { return None };
        marks.push(mark.as_str().into());
        cursor.skip_whitespace();
    }
    let (pairs, rest) = marks.as_chunks::<2>();
    (!pairs.is_empty() && rest.is_empty()).then(|| Quotes::Pairs(pairs.to_vec().into()))
}
