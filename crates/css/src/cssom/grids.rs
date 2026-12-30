//! Grid templates as text, and the shorthands made of them:
//! <https://drafts.csswg.org/css-grid/#explicit-grid-shorthand>

use super::{DeclarationText, length, number, quoted, write_ident, write_tokens};
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::LengthPercentage;
use crate::values::grid::{self, Areas, Breadth, Template, Times, Track, Written};
use std::rc::Rc;

pub static TEMPLATE_PARTS: [&str; 3] = ["grid-template-rows", "grid-template-columns", "grid-template-areas"];
pub static PARTS: [&str; 6] = [
    "grid-template-rows",
    "grid-template-columns",
    "grid-template-areas",
    "grid-auto-rows",
    "grid-auto-columns",
    "grid-auto-flow",
];

pub fn track(track: &Track<LengthPercentage>) -> String {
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

fn names(names: &[Rc<str>]) -> String {
    let mut text = String::from("[");
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        write_ident(name, &mut text);
    }
    text.push(']');
    text
}

fn written(parts: &[Written<LengthPercentage>]) -> String {
    let part = |part: &Written<LengthPercentage>| match part {
        Written::Names(own) => names(own),
        Written::Track(own) => track(own),
        Written::Repeat(times, inner) => {
            let times = match times {
                Times::Count(count) => count.to_string(),
                Times::Fill => "auto-fill".to_owned(),
                Times::Fit => "auto-fit".to_owned(),
            };
            format!("repeat({times}, {})", written(inner))
        }
    };
    parts.iter().map(part).collect::<Vec<_>>().join(" ")
}

/// The computed value of `grid-template-columns` or `grid-template-rows`.
pub fn template(template: &Template<LengthPercentage>) -> String {
    let text = written(&template.written);
    match (&template.subgrid, text.is_empty()) {
        (Some(_), true) => "subgrid".to_owned(),
        (Some(_), false) => format!("subgrid {text}"),
        (None, true) => "none".to_owned(),
        (None, false) => text,
    }
}

pub fn areas(areas: &Areas) -> String {
    if areas.rows == 0 {
        return "none".to_owned();
    }
    let mut cells = vec![vec!["."; areas.columns]; areas.rows];
    for area in &areas.named {
        for row in &mut cells[area.rows[0]..area.rows[1]] {
            row[area.columns[0]..area.columns[1]].fill(&area.name);
        }
    }
    cells.iter().map(|row| quoted(&row.join(" "))).collect::<Vec<_>>().join(" ")
}

pub fn flow(by_column: bool, dense: bool) -> String {
    match (by_column, dense) {
        (false, false) => "row",
        (false, true) => "dense",
        (true, false) => "column",
        (true, true) => "column dense",
    }
    .to_owned()
}

/// One item of a list of tracks as it was written.
enum Piece {
    Names(Vec<String>),
    Row(String),
    Size(String),
}

fn size(tokens: &[Token]) -> String {
    let tokens: Vec<Token> = tokens
        .iter()
        .map(|token| match token {
            Token::Number(0.0) => Token::Dimension(0.0, "px".to_owned()),
            Token::Ident(word) => Token::Ident(word.to_ascii_lowercase()),
            token => token.clone(),
        })
        .collect();
    write_tokens(&tokens)
}

fn pieces(tokens: &[Token]) -> Vec<Piece> {
    let mut cursor = Cursor::new(tokens);
    let mut found = Vec::new();
    loop {
        cursor.skip_whitespace();
        let before = cursor.tokens();
        let Some(token) = cursor.next() else { return found };
        found.push(match token {
            Token::OpenSquare => {
                let inner = cursor.block(&Token::CloseSquare);
                let name = |token: &Token| match token {
                    Token::Whitespace => None,
                    token => Some(write_tokens(std::slice::from_ref(token))),
                };
                Piece::Names(inner.tokens().iter().filter_map(name).collect())
            }
            Token::String(row) => Piece::Row(row.clone()),
            Token::Function(name) if name.eq_ignore_ascii_case("repeat") => {
                let mut inner = cursor.block(&Token::CloseParen);
                let times = write_tokens(inner.take_until(|t| *t == Token::Comma).tokens());
                inner.next();
                Piece::Size(format!("repeat({}, {})", times.to_ascii_lowercase(), tracks(inner.tokens())))
            }
            Token::Function(_) => {
                cursor.block(&Token::CloseParen);
                // Zeros in a sum are numbers.
                let own = &before[..before.len() - cursor.tokens().len()];
                let is_sum = !matches!(token, Token::Function(name)
                    if name.eq_ignore_ascii_case("minmax") || name.eq_ignore_ascii_case("fit-content"));
                Piece::Size(if is_sum { write_tokens(own) } else { size(own) })
            }
            token => Piece::Size(size(std::slice::from_ref(token))),
        });
    }
}

fn join(pieces: Vec<Piece>, keeps_empty: bool) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut open: Vec<String> = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Names(names) if keeps_empty => words.push(format!("[{}]", names.join(" "))),
            // Names next to each other are of the same line.
            Piece::Names(names) => open.extend(names),
            Piece::Row(text) | Piece::Size(text) => {
                if !open.is_empty() {
                    words.push(format!("[{}]", std::mem::take(&mut open).join(" ")));
                }
                words.push(text);
            }
        }
    }
    if !open.is_empty() {
        words.push(format!("[{}]", open.join(" ")));
    }
    words.join(" ")
}

/// A list of tracks, or a keyword, as it was specified.
pub fn tracks(tokens: &[Token]) -> String {
    let pieces = pieces(tokens);
    // Each line counts in a subgrid, also those without a name.
    let is_subgrid = matches!(pieces.first(), Some(Piece::Size(word)) if word == "subgrid");
    let only_names = !pieces.iter().any(|piece| matches!(piece, Piece::Row(_) | Piece::Size(_)));
    if !is_subgrid {
        return join(pieces, only_names);
    }
    join(pieces, true)
}

/// The values of all the properties that `grid` sets, in the order of [`PARTS`].
/// `grid-template` only sets the first ones.
pub fn split(tokens: &[Token]) -> Option<[String; 6]> {
    let mut rest = Cursor::new(tokens);
    let mut rows = rest.take_until(|t| *t == Token::Delim('/'));
    rest.next();
    rows.trim();
    rest.trim();
    let word = |text: &str| text.to_owned();
    let is = |token: &Token, name: &str| matches!(token, Token::Ident(w) if w.eq_ignore_ascii_case(name));
    let automatic = |side: Cursor| {
        let tokens = side.tokens();
        tokens.iter().any(|t| is(t, "auto-flow")).then(|| {
            let dense = tokens.iter().any(|t| is(t, "dense"));
            let sizes: Vec<_> =
                tokens.iter().filter(|t| !is(t, "auto-flow") && !is(t, "dense")).cloned().collect();
            let sizes = tracks(&sizes);
            (if sizes.is_empty() { word("auto") } else { sizes }, dense)
        })
    };
    let (none, auto) = (word("none"), word("auto"));
    if let Some((sizes, dense)) = automatic(rows) {
        return Some([none.clone(), tracks(rest.tokens()), none, sizes, auto, flow(false, dense)]);
    }
    if let Some((sizes, dense)) = automatic(rest) {
        return Some([tracks(rows.tokens()), none.clone(), none, auto, sizes, flow(true, dense)]);
    }
    let columns = if rest.is_empty() { none.clone() } else { tracks(rest.tokens()) };
    let own = pieces(rows.tokens());
    if !own.iter().any(|piece| matches!(piece, Piece::Row(_))) {
        return Some([tracks(rows.tokens()), columns, none, auto.clone(), auto, flow(false, false)]);
    }
    // Every string is a row, and a size after it is that of the row.
    let mut strings = Vec::new();
    let mut sized = Vec::new();
    for piece in own {
        match piece {
            Piece::Row(row) => {
                strings.extend([Token::String(row), Token::Whitespace]);
                sized.push((Piece::Size(auto.clone()), true));
            }
            Piece::Size(size) => match sized.last_mut() {
                Some((last, open)) if *open => (*last, *open) = (Piece::Size(size), false),
                _ => return None,
            },
            names => sized.push((names, false)),
        }
    }
    let rows = join(sized.into_iter().map(|(piece, _)| piece).collect(), false);
    let named = areas(&grid::areas(&mut Cursor::new(&strings))?);
    Some([rows, columns, named, auto.clone(), auto, flow(false, false)])
}

/// The value of `grid-template` that sets these. There is not always one.
pub fn whole(rows: &str, columns: &str, areas: &str) -> Option<String> {
    if areas == "none" {
        return Some(match (rows, columns) {
            ("none", "none") => "none".to_owned(),
            _ => format!("{rows} / {columns}"),
        });
    }
    let is_plain = |text: &str| !text.contains("repeat(") && !text.starts_with("subgrid");
    if rows == "none" || !is_plain(rows) || !is_plain(columns) {
        return None;
    }
    let strings = tokenize(areas);
    let mut strings = strings.iter().filter(|token| matches!(token, Token::String(_)));
    let mut words = Vec::new();
    for piece in pieces(&tokenize(rows)) {
        match piece {
            Piece::Names(names) => words.push(format!("[{}]", names.join(" "))),
            Piece::Size(size) => {
                words.push(write_tokens(std::slice::from_ref(strings.next()?)));
                if size != "auto" {
                    words.push(size);
                }
            }
            Piece::Row(_) => return None,
        }
    }
    if strings.next().is_some() {
        return None;
    }
    let rows = words.join(" ");
    Some(if columns == "none" { rows } else { format!("{rows} / {columns}") })
}

/// The value of `grid` that sets all its parts. There is not always one.
pub fn all([rows, columns, areas, auto_rows, auto_columns, flow]: &[String; 6]) -> Option<String> {
    if auto_rows == "auto" && auto_columns == "auto" && flow == "row" {
        return whole(rows, columns, areas);
    }
    if areas != "none" {
        return None;
    }
    let side = |sizes: &str| {
        let mut text = String::from("auto-flow");
        if flow.contains("dense") {
            text.push_str(" dense");
        }
        if sizes != "auto" {
            text.push(' ');
            text.push_str(sizes);
        }
        text
    };
    if flow.starts_with("column") {
        return (columns == "none" && auto_rows == "auto")
            .then(|| format!("{rows} / {}", side(auto_columns)));
    }
    (rows == "none" && auto_columns == "auto").then(|| format!("{} / {columns}", side(auto_rows)))
}

/// The parts that a declaration sets, if it is about templates.
fn parts_of(name: &str) -> &'static [&'static str] {
    match name {
        "grid" => &PARTS,
        "grid-template" => &TEMPLATE_PARTS,
        _ => PARTS.iter().position(|part| *part == name).map_or(&[], |at| &PARTS[at..=at]),
    }
}

/// Joins a shorthand with declarations that change parts of it:
/// <https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block>
pub fn merge(list: &mut Vec<DeclarationText>) {
    let Some(at) = list.iter().position(|d| !parts_of(&d.name).is_empty()) else { return };
    let own = || list.iter().filter(|d| !parts_of(&d.name).is_empty());
    let important = list[at].important;
    let agree = own().all(|d| d.important == important && d.is_plain());
    if !agree || own().count() < 2 || !own().any(|d| parts_of(&d.name).len() > 1) {
        return;
    }
    let mut values: [Option<String>; 6] = Default::default();
    for declaration in own() {
        for part in parts_of(&declaration.name) {
            let value = if declaration.name == *part {
                declaration.value.clone()
            } else {
                let Some(own) = declaration.value_of(part) else { return };
                own.value
            };
            if let Some(index) = PARTS.iter().position(|name| name == part) {
                values[index] = Some(value);
            }
        }
    }
    let mut joined = Vec::new();
    let full: Option<Vec<String>> = values.iter().cloned().collect();
    let full = full.and_then(|full| <[String; 6]>::try_from(full).ok());
    if let Some(text) = full.and_then(|full| all(&full)) {
        joined.push(("grid", text));
    } else {
        let text = match &values[..3] {
            [Some(rows), Some(columns), Some(areas)] => whole(rows, columns, areas),
            _ => None,
        };
        let rest = if text.is_some() { 3 } else { 0 };
        joined.extend(text.map(|text| ("grid-template", text)));
        let left = PARTS.into_iter().zip(values).skip(rest);
        joined.extend(left.filter_map(|(name, value)| Some((name, value?))));
    }
    list.retain(|d| parts_of(&d.name).is_empty());
    let joined =
        joined.into_iter().map(|(name, value)| DeclarationText { name: name.to_owned(), value, important });
    list.splice(at..at, joined);
}
