//! Grid properties and their shorthands as text:
//! <https://drafts.csswg.org/css-grid-2/#grid-shorthand>

use super::{length, number, quoted, write_ident, write_tokens};
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::LengthPercentage;
use crate::values::grid::{
    Areas, Breadth, GridLine, LineNames, NamePart, Names, Repeat, Section, Template, Track, grid_lines,
};

const TEMPLATE_PARTS: [&str; 3] = ["grid-template-rows", "grid-template-columns", "grid-template-areas"];
const PARTS: [&str; 6] = [
    "grid-template-rows",
    "grid-template-columns",
    "grid-template-areas",
    "grid-auto-rows",
    "grid-auto-columns",
    "grid-auto-flow",
];

/// The properties that a shorthand sets, in the order of its values.
pub fn part_names(shorthand: &str) -> Option<&'static [&'static str]> {
    Some(match shorthand {
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "grid-area" => &["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"],
        "grid-template" => &TEMPLATE_PARTS,
        "grid" => &PARTS,
        _ => return None,
    })
}

fn ident(name: &str) -> String {
    let mut out = String::new();
    write_ident(name, &mut out);
    out
}

fn bracketed(names: &Names) -> String {
    format!("[{}]", names.iter().map(|name| ident(name)).collect::<Vec<_>>().join(" "))
}

pub fn line(line: &GridLine) -> String {
    match line {
        GridLine::Auto => "auto".to_owned(),
        GridLine::Name(name) => ident(name),
        GridLine::Line(n, None) => n.to_string(),
        GridLine::Line(n, Some(name)) => format!("{n} {}", ident(name)),
        GridLine::Span(n, None) => format!("span {n}"),
        GridLine::Span(1, Some(name)) => format!("span {}", ident(name)),
        GridLine::Span(n, Some(name)) => format!("span {n} {}", ident(name)),
    }
}

/// Lines without those at the end that follow from the others.
fn lines(all: &[GridLine]) -> String {
    let usual = |at: usize| {
        let source = &all[at.saturating_sub(2)];
        if matches!(source, GridLine::Name(_)) { source.clone() } else { GridLine::Auto }
    };
    let mut count = all.len();
    while count > 1 && all[count - 1] == usual(count - 1) {
        count -= 1;
    }
    all[..count].iter().map(line).collect::<Vec<_>>().join(" / ")
}

/// A row of areas with single spaces and dots.
fn row(text: &str) -> String {
    let mut cells: Vec<&str> = Vec::new();
    for mut rest in text.split_ascii_whitespace() {
        while !rest.is_empty() {
            let is_dot = rest.starts_with('.');
            let end = rest.find(|c| (c == '.') != is_dot).unwrap_or(rest.len());
            cells.push(if is_dot { "." } else { &rest[..end] });
            rest = &rest[end..];
        }
    }
    quoted(&cells.join(" "))
}

/// The parts of a value that is known to be valid, each as it is written in
/// the end. Lists of names next to each other become one.
fn pieces(mut cursor: Cursor) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let is_subgrid =
        cursor.tokens().iter().any(|t| matches!(t, Token::Ident(w) if w.eq_ignore_ascii_case("subgrid")));
    loop {
        cursor.skip_whitespace();
        if cursor.eat(&Token::OpenSquare) {
            let own = cursor.block(&Token::CloseSquare);
            let own = own.tokens().iter().filter_map(|token| match token {
                Token::Ident(name) => Some(ident(name)),
                _ => None,
            });
            names.extend(own);
            if !is_subgrid {
                continue;
            }
            all.push(format!("[{}]", std::mem::take(&mut names).join(" ")));
            continue;
        }
        if !names.is_empty() {
            all.push(format!("[{}]", std::mem::take(&mut names).join(" ")));
        }
        all.push(match cursor.next() {
            None => return all,
            Some(Token::Number(0.0)) => "0px".to_owned(),
            Some(Token::Ident(word)) => word.to_ascii_lowercase(),
            Some(Token::String(text)) => row(text),
            Some(Token::Function(name)) => {
                let inner = cursor.block(&Token::CloseParen);
                let name = name.to_ascii_lowercase();
                let inner = match name.as_str() {
                    "repeat" => {
                        let mut parts = inner;
                        let mut times = parts.take_until(|t| *t == Token::Comma);
                        times.trim();
                        parts.next();
                        let tracks = if is_subgrid { subgrid_lines(parts) } else { pieces(parts) };
                        format!("{}, {}", write_tokens(times.tokens()).to_ascii_lowercase(), tracks.join(" "))
                    }
                    "minmax" | "fit-content" => {
                        let parts = inner.split_commas();
                        parts.into_iter().map(|part| pieces(part).join(" ")).collect::<Vec<_>>().join(", ")
                    }
                    _ => write_tokens(inner.tokens()),
                };
                format!("{name}({inner})")
            }
            Some(token) => write_tokens(std::slice::from_ref(token)),
        });
    }
}

/// The names in the `repeat()` of a subgrid, where empty ones count.
fn subgrid_lines(mut cursor: Cursor) -> Vec<String> {
    let mut all = Vec::new();
    loop {
        cursor.skip_whitespace();
        if !cursor.eat(&Token::OpenSquare) {
            return all;
        }
        all.push(write_tokens(cursor.block(&Token::CloseSquare).tokens()));
        if let Some(names) = all.last_mut() {
            *names = format!("[{names}]");
        }
    }
}

/// `grid-auto-flow`.
pub fn flow(by_column: bool, dense: bool) -> &'static str {
    match (by_column, dense) {
        (true, false) => "column",
        (true, true) => "column dense",
        (false, false) => "row",
        (false, true) => "dense",
    }
}

fn is_names(piece: &str) -> bool {
    piece.starts_with('[')
}

fn or<'a>(text: String, usual: &'a str) -> String {
    if text.is_empty() { usual.to_owned() } else { text }
}

/// What a value of `grid` or `grid-template` that has no variables means for
/// the six properties.
fn apart(value: &str) -> [String; 6] {
    let tokens = tokenize(value);
    let all = pieces(Cursor::new(&tokens));
    let mut sides = all.split(|piece| piece == "/");
    let (rows, columns) = (sides.next().unwrap_or_default(), sides.next().unwrap_or_default());
    let mut parts = ["none", "none", "none", "auto", "auto", "row"].map(str::to_owned);
    for (at, side) in [rows, columns].into_iter().enumerate() {
        if side.iter().any(|piece| piece == "auto-flow") {
            let is_flow = |piece: &&String| matches!(piece.as_str(), "auto-flow" | "dense");
            let sizes = side.iter().filter(|piece| !is_flow(piece)).cloned().collect::<Vec<_>>();
            parts[3 + at] = or(sizes.join(" "), "auto");
            parts[5] = flow(at == 1, side.iter().any(|piece| piece == "dense")).to_owned();
        } else if side.iter().any(|piece| piece.starts_with('"')) {
            let is_row = |piece: &&String| piece.starts_with('"');
            parts[2] = side.iter().filter(is_row).cloned().collect::<Vec<_>>().join(" ");
            let mut sizes: Vec<&str> = Vec::new();
            for (at, piece) in side.iter().enumerate() {
                if !is_row(&piece) {
                    sizes.push(piece);
                } else if side.get(at + 1).is_none_or(|next| is_names(next) || is_row(&next)) {
                    sizes.push("auto");
                }
            }
            parts[0] = sizes.join(" ");
        } else {
            parts[at] = or(side.join(" "), "none");
        }
    }
    parts
}

/// The value of one of the properties that a shorthand sets.
pub fn part(shorthand: &str, value: &str, name: &str) -> Option<String> {
    let names = part_names(shorthand)?;
    if shorthand == "grid" && name == "grid-template" {
        return whole_template(&apart(value)[..3]);
    }
    let at = names.iter().position(|part| *part == name)?;
    if names.len() == 3 || names.len() == 6 {
        return Some(apart(value)[at].clone());
    }
    let tokens = tokenize(value);
    grid_lines(Cursor::new(&tokens), names.len())?.get(at).map(line)
}

/// `grid-template` from its rows, columns and areas.
fn whole_template(parts: &[String]) -> Option<String> {
    let [rows, columns, areas] = parts else { return None };
    if areas == "none" {
        let is_none = rows == "none" && columns == "none";
        return Some(if is_none { "none".to_owned() } else { format!("{rows} / {columns}") });
    }
    let has_repeat = |tracks: &str| tracks.contains("repeat(") || tracks.starts_with("subgrid");
    if rows == "none" || has_repeat(rows) || has_repeat(columns) {
        return None;
    }
    let (areas, tracks) = (tokenize(areas), tokenize(rows));
    let mut areas = pieces(Cursor::new(&areas)).into_iter();
    let mut out: Vec<String> = Vec::new();
    for piece in pieces(Cursor::new(&tracks)) {
        if !is_names(&piece) {
            out.push(areas.next()?);
            if piece == "auto" {
                continue;
            }
        }
        out.push(piece);
    }
    if areas.next().is_some() {
        return None;
    }
    if columns != "none" {
        out.extend(["/".to_owned(), columns.clone()]);
    }
    Some(out.join(" "))
}

/// The value of a shorthand if there is one that means the same as these.
pub fn join(shorthand: &str, parts: &[String]) -> Option<String> {
    if shorthand == "grid-template" {
        return whole_template(parts);
    }
    if shorthand != "grid" {
        let line = |text: &String| grid_lines(Cursor::new(&tokenize(text)), 1)?.pop();
        return Some(lines(&parts.iter().map(line).collect::<Option<Vec<_>>>()?));
    }
    let [rows, columns, areas, auto_rows, auto_columns, flow] = parts else { return None };
    if auto_rows == "auto" && auto_columns == "auto" && flow == "row" {
        return whole_template(&parts[..3]);
    }
    let by_column = flow.starts_with("column");
    let (own, other, size, unused) = match by_column {
        true => (columns, rows, auto_columns, auto_rows),
        false => (rows, columns, auto_rows, auto_columns),
    };
    if areas != "none" || own != "none" || unused != "auto" {
        return None;
    }
    let mut auto = vec!["auto-flow"];
    auto.extend(flow.ends_with("dense").then_some("dense"));
    auto.extend((size != "auto").then_some(size.as_str()));
    let auto = auto.join(" ");
    Some(if by_column { format!("{other} / {auto}") } else { format!("{auto} / {other}") })
}

/// A valid value without variables as scripts see it.
pub fn specified(name: &str, tokens: &[Token]) -> Option<String> {
    if !name.starts_with("grid") || name.ends_with("gap") {
        return None;
    }
    if let [Token::Ident(word)] = tokens
        && ["inherit", "initial", "unset", "revert", "revert-layer"]
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
    {
        return Some(word.to_ascii_lowercase());
    }
    if let "grid" | "grid-template" = name {
        let parts = apart(&write_tokens(tokens));
        return join(name, if name == "grid" { &parts } else { &parts[..3] });
    }
    let count = match name {
        "grid-auto-flow" => {
            let mut cursor = Cursor::new(tokens);
            let (by_column, dense) = crate::values::grid::flow(&mut cursor)?;
            return Some(flow(by_column, dense).to_owned());
        }
        _ => part_names(name).map_or(1, <[_]>::len),
    };
    if name.contains("template") || name.contains("auto") {
        return Some(pieces(Cursor::new(tokens)).join(" "));
    }
    Some(lines(&grid_lines(Cursor::new(tokens), count)?))
}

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

/// `subgrid` and the names of its lines.
fn subgrid(names: &LineNames) -> String {
    let part = |part: &NamePart| match part {
        NamePart::Line(names) => format!(" {}", bracketed(names)),
        NamePart::Repeat(times, lines) => {
            let times = times.map_or("auto-fill".to_owned(), |times| times.to_string());
            format!(" repeat({times}, {})", lines.iter().map(bracketed).collect::<Vec<_>>().join(" "))
        }
    };
    names.0.iter().map(part).fold("subgrid".to_owned(), |all, part| all + &part)
}

/// Tracks with the names of the lines between them.
fn tracks(tracks: impl Iterator<Item = String>, names: &[Names]) -> Vec<String> {
    let mut names = names.iter().map(|names| (!names.is_empty()).then(|| bracketed(names)));
    let mut parts: Vec<String> = names.next().flatten().into_iter().collect();
    for track in tracks {
        parts.push(track);
        parts.extend(names.next().flatten());
    }
    parts
}

/// Tracks with their `repeat()` as it was written.
fn section(section: &Section<LengthPercentage>) -> Vec<String> {
    let mut parts = Vec::new();
    let mut at = 0;
    // How many names of the line at `at` are written already.
    let mut done = 0;
    for Repeat { start, length, times, before, after } in &section.repeats {
        let end = start + length * times;
        let mut names = section.names[at..=*start].to_vec();
        names[start - at].truncate(*before);
        let count = done.min(names[0].len());
        names[0].drain(..count);
        parts.extend(tracks(section.tracks[at..*start].iter().map(track), &names));
        let mut names = section.names[*start..=start + length].to_vec();
        names[0].drain(..before);
        // Where one repetition ends the next one begins.
        names[*length] = section.names[end][..*after].to_vec();
        let inner = tracks(section.tracks[*start..start + length].iter().map(track), &names);
        parts.push(format!("repeat({times}, {})", inner.join(" ")));
        (at, done) = (end, *after);
    }
    let mut names = section.names[at..].to_vec();
    names[0].drain(..done);
    parts.extend(tracks(section.tracks[at..].iter().map(track), &names));
    parts
}

/// The computed value of `grid-template-rows` or `grid-template-columns`.
pub fn template(template: &Template<LengthPercentage>) -> String {
    if let Some(names) = &template.subgrid {
        return subgrid(names);
    }
    let mut parts = section(&template.before);
    if let Some(repeated) = &template.repeated {
        let how = if repeated.collapses { "auto-fit" } else { "auto-fill" };
        parts.push(format!("repeat({how}, {})", section(&repeated.section).join(" ")));
    }
    parts.extend(section(&template.after));
    or(parts.join(" "), "none")
}

/// What `getComputedStyle` says about the tracks of a grid that was laid out.
pub fn used_tracks(sizes: impl Iterator<Item = String>, names: &[Names], is_subgrid: bool) -> String {
    if is_subgrid {
        return subgrid(&LineNames(names.iter().cloned().map(NamePart::Line).collect()));
    }
    or(tracks(sizes, names).join(" "), "none")
}

pub fn areas(areas: &Areas) -> String {
    let row = |row: usize| {
        let mut cells = vec![".".to_owned(); areas.columns];
        for area in areas.named.iter().filter(|area| (area.rows[0]..area.rows[1]).contains(&row)) {
            cells[area.columns[0]..area.columns[1]].fill(area.name.to_string());
        }
        quoted(&cells.join(" "))
    };
    or((0..areas.rows).map(row).collect::<Vec<_>>().join(" "), "none")
}

#[cfg(test)]
mod tests {
    use crate::{declaration_texts, find_sided, value_text};

    #[test]
    fn values_have_one_form() {
        let is = |name: &str, value: &str, expected: &str| {
            assert_eq!(value_text(name, value).as_deref(), Some(expected), "{name}: {value}");
        };
        is("grid-area", "i 2 SpAn", "span 2 i");
        is("grid-area", "auto / auto / auto", "auto");
        is("grid-row", "a / a", "a");
        is("grid-row", "a / auto", "a / auto");
        is("grid-column", "-A0 33 / auto", "33 -A0");
        is(
            "grid-template-columns",
            "[] 0 [a  b]repeat(2, [] 10PX) minmax(0, 1fr)",
            "0px [a b] repeat(2, 10px) minmax(0px, 1fr)",
        );
        is(
            "grid-template-columns",
            "subgrid [] repeat(auto-fill, [a] [])",
            "subgrid [] repeat(auto-fill, [a] [])",
        );
        is("grid-template-areas", "\"  a  \t b ...\"", "\"a b .\"");
        is("grid-template", "[] \"a\" auto [b] [c] \"b\" 0 [] / 10px", "\"a\" [b c] \"b\" 0px / 10px");
        is("grid", "none / none", "none");
        is("grid", "auto-flow auto / 1px", "none / 1px");
        is("grid", "1px / dense auto-flow 2px", "1px / auto-flow dense 2px");
        for wrong in ["2 span a", "a span 7", "\"a\" [a] [b]"] {
            assert_eq!(value_text("grid-row", wrong).or(value_text("grid", wrong)), None, "{wrong}");
        }
        for wrong in ["[a] 1px [b] [c]", "\"a\" / none", "\"a\" / repeat(2, 1px)"] {
            assert_eq!(
                value_text("grid-template-rows", wrong).or(value_text("grid", wrong)),
                None,
                "{wrong}"
            );
        }
    }

    #[test]
    fn shorthands_and_their_parts_know_each_other() {
        let is = |css: &str, name: &str, value: &str| {
            let found = find_sided(&declaration_texts(css), name).map(|d| d.value);
            assert_eq!(found.as_deref(), Some(value), "{name} of {css}");
        };
        is("grid-area: a / 2", "grid-row-end", "a");
        is("grid-area: a / 2", "grid-column-end", "auto");
        is("grid-row-start: 2; grid-row-end: auto", "grid-row", "2");
        is("grid: auto-flow / 10px; grid-template-rows: 20px", "grid", "20px / 10px");
        is("grid: 1px / 2px", "grid-template", "1px / 2px");
        is("grid: 1px / 2px; grid-auto-flow: column", "grid", "");
        is("grid: 1px / auto-flow dense 2px", "grid-auto-flow", "column dense");
        is("grid-template: [a] \"b\" [c] \"d\" 1fr / 1px", "grid-template-rows", "[a] auto [c] 1fr");
        is("grid-template: [a] \"b\" [c] \"d\" 1fr / 1px", "grid-template-areas", "\"b\" \"d\"");
    }
}
