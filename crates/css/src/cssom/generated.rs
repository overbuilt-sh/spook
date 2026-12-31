//! Generated content and counters, as computed styles write them out:
//! <https://drafts.csswg.org/css-lists/#auto-numbering>

use super::{image_set, quoted, url_text, write_ident};
use crate::content::{Content, ContentItem, CounterReset, Quotes};
use crate::values::{Color, Length, LengthPercentage, ListStyle};
use std::rc::Rc;

fn ident(name: &str) -> String {
    let mut text = String::new();
    write_ident(name, &mut text);
    text
}

/// Several parts, or `empty` if there are none.
fn joined(parts: impl Iterator<Item = String>, empty: &str) -> String {
    let text = parts.collect::<Vec<_>>().join(" ");
    if text.is_empty() { empty.to_owned() } else { text }
}

pub fn list_style(style: &ListStyle) -> String {
    match style {
        ListStyle::None => "none".to_owned(),
        ListStyle::Named(name) => name.to_string(),
        ListStyle::Text(text) => quoted(text),
        ListStyle::Symbols(_) => "symbols()".to_owned(),
    }
}

pub fn content(content: Option<&Content>) -> String {
    let Some(Content { items, alternative }) = content else { return "normal".to_owned() };
    let style = |style: &ListStyle| match style {
        ListStyle::Named(name) if **name == *"decimal" => String::new(),
        style => format!(", {}", list_style(style)),
    };
    let write = |item: &ContentItem| match item {
        ContentItem::Text(text) => quoted(text),
        ContentItem::Attribute(name) => format!("attr({})", ident(name)),
        ContentItem::Image(address) => url_text(address),
        ContentItem::Set(set) => image_set(&set.map(Color::BLACK, &|length| match length {
            Length::Px(px) => LengthPercentage::Px(*px),
            Length::Percent(percent) => LengthPercentage::Percent(*percent),
            Length::Calc(calc) => LengthPercentage::Calc(calc.clone()),
            // There are no others once they are computed.
            _ => LengthPercentage::ZERO,
        })),
        ContentItem::Counter(name, own) => format!("counter({}{})", ident(name), style(own)),
        ContentItem::Counters(name, between, own) => {
            format!("counters({}, {}{})", ident(name), quoted(between), style(own))
        }
        ContentItem::Quote { open, visible } => {
            let [hidden, side] = [["no-", ""][usize::from(*visible)], ["close", "open"][usize::from(*open)]];
            format!("{hidden}{side}-quote")
        }
    };
    let shown = joined(items.iter().map(write), "normal");
    match alternative {
        Some(items) => format!("{shown} / {}", joined(items.iter().map(write), "")),
        None => shown,
    }
}

pub fn quotes(quotes: &Quotes) -> String {
    match quotes {
        Quotes::Auto => "auto".to_owned(),
        Quotes::MatchParent => "match-parent".to_owned(),
        Quotes::Pairs(pairs) => joined(pairs.iter().flatten().map(|mark| quoted(mark)), "none"),
    }
}

pub fn resets(list: Option<&[CounterReset]>) -> String {
    let write = |CounterReset { name, value, reversed }: &CounterReset| {
        let name = if *reversed { format!("reversed({})", ident(name)) } else { ident(name) };
        match value {
            None if *reversed => name,
            value => format!("{name} {}", value.unwrap_or(0)),
        }
    };
    joined(list.into_iter().flatten().map(write), "none")
}

pub fn changes(list: Option<&[(Rc<str>, i32)]>) -> String {
    let write = |(name, value): &(Rc<str>, i32)| format!("{} {value}", ident(name));
    joined(list.into_iter().flatten().map(write), "none")
}
