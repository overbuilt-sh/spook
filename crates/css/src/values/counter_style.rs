//! Ways to write numbers: <https://drafts.csswg.org/css-counter-styles/>

use crate::cssom::{DeclarationText, value_from_tokens, write_tokens};
use crate::syntax::{Cursor, Token, tokenize};
use std::mem::discriminant;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

type Symbol = Rc<str>;

#[derive(Clone, Debug, PartialEq)]
pub enum System {
    Cyclic,
    Numeric,
    Alphabetic,
    Symbolic,
    Additive,
    /// Starts at this number.
    Fixed(i32),
    Extends(Rc<str>),
    /// Digits, and then the marks for tens, hundreds, thousands, ten thousands
    /// and hundred millions. The informal ones shorten 10 to 19.
    Chinese {
        informal: bool,
    },
    /// Additive up to 9999. The symbols are the marks for ten thousands and
    /// hundred millions, what goes between those, and 10,000 itself.
    Myriads,
    Ethiopic,
    NkoOrdinal,
}

/// The descriptors of a `@counter-style` rule. Those that are missing have
/// their initial value, or come from the style that this one extends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterStyle {
    system: Option<System>,
    symbols: Vec<Symbol>,
    /// Weights in falling order.
    additive: Vec<(u32, Symbol)>,
    /// What goes before and after a negative number.
    negative: Option<[Symbol; 2]>,
    prefix: Option<Symbol>,
    suffix: Option<Symbol>,
    range: Option<Vec<[i32; 2]>>,
    pad: Option<(u32, Symbol)>,
    fallback: Option<Rc<str>>,
}

/// Longer numbers are left to the fallback style.
const MAX_LENGTH: usize = 120;

/// Styles that no author can change.
const FIXED_NAMES: [&str; 7] =
    ["none", "decimal", "disc", "circle", "square", "disclosure-open", "disclosure-closed"];

/// Reads a whole rule. `ours` allows what only the user agent can use.
pub fn counter_style(name: Cursor, mut body: Cursor, ours: bool) -> Option<(Rc<str>, CounterStyle)> {
    let name = rule_name(name, ours)?;
    let mut style = CounterStyle::default();
    while !body.is_empty() {
        let mut value = body.take_until(|t| *t == Token::Semicolon);
        body.next();
        value.trim();
        let Some(Token::Ident(descriptor)) = value.next() else { continue };
        value.skip_whitespace();
        if value.eat(&Token::Colon) {
            value.trim();
            // One that is not valid is as good as absent.
            let _ = style.set(&descriptor.to_ascii_lowercase(), value, ours);
        }
    }
    style.is_usable().then_some((name, style))
}

/// The name of a rule, if it can have that.
pub(crate) fn rule_name(mut name: Cursor, ours: bool) -> Option<Rc<str>> {
    name.trim();
    let name = custom_ident(&mut name).filter(|_| name.is_empty())?;
    let is_fixed = FIXED_NAMES.iter().any(|fixed| name.eq_ignore_ascii_case(fixed));
    (ours || !is_fixed).then_some(name)
}

/// `symbols()`: a style without a name.
pub fn symbols(mut body: Cursor) -> Option<CounterStyle> {
    body.trim();
    let system = match body.peek() {
        Some(Token::Ident(word)) => {
            body.next();
            match word.to_ascii_lowercase().as_str() {
                "cyclic" => System::Cyclic,
                "numeric" => System::Numeric,
                "alphabetic" => System::Alphabetic,
                "symbolic" => System::Symbolic,
                "fixed" => System::Fixed(1),
                _ => return None,
            }
        }
        _ => System::Symbolic,
    };
    let mut symbols = Vec::new();
    body.skip_whitespace();
    while !body.is_empty() {
        let Some(Token::String(text)) = body.next() else { return None };
        symbols.push(text.as_str().into());
        body.skip_whitespace();
    }
    let suffix = Some(" ".into());
    let style = CounterStyle { system: Some(system), symbols, suffix, ..CounterStyle::default() };
    style.is_usable().then_some(style)
}

/// A name that an author can choose, which leaves out keywords for every
/// property.
pub fn custom_ident(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    let reserved = ["none", "inherit", "initial", "unset", "revert", "revert-layer", "default"];
    if reserved.iter().any(|word| name.eq_ignore_ascii_case(word)) {
        return None;
    }
    cursor.next();
    Some(name.as_str().into())
}

/// Whether a word that is not in quotes can be a symbol.
fn is_symbol(word: &str) -> bool {
    let reserved = ["inherit", "initial", "unset", "revert", "revert-layer", "revert-rule", "default"];
    !reserved.iter().any(|reserved| word.eq_ignore_ascii_case(reserved))
}

fn symbol(cursor: &mut Cursor) -> Option<Symbol> {
    // Pictures are allowed as well, but not supported.
    let symbol = match cursor.peek()? {
        Token::String(text) => text.as_str().into(),
        Token::Ident(word) if is_symbol(word) => word.as_str().into(),
        _ => return None,
    };
    cursor.next();
    cursor.skip_whitespace();
    Some(symbol)
}

fn integer(cursor: &mut Cursor) -> Option<i32> {
    let Some(Token::Number(number)) = cursor.peek() else { return None };
    if number.fract() != 0.0 {
        return None;
    }
    cursor.next();
    cursor.skip_whitespace();
    Some(*number as i32)
}

/// A number and a symbol, in either order.
fn weighted(cursor: &mut Cursor) -> Option<(u32, Symbol)> {
    let before = integer(cursor);
    let symbol = symbol(cursor)?;
    let weight = before.or_else(|| integer(cursor))?;
    (cursor.is_empty()).then_some((u32::try_from(weight).ok()?, symbol))
}

/// A symbol as scripts see it, which can be a picture.
fn symbol_text(cursor: &mut Cursor) -> Option<String> {
    let start = cursor.tokens();
    let text = match cursor.next()? {
        token @ Token::String(_) => write_tokens(std::slice::from_ref(token)),
        token @ Token::Ident(word) if is_symbol(word) => write_tokens(std::slice::from_ref(token)),
        token @ (Token::Url(_) | Token::Function(_)) => {
            if matches!(token, Token::Function(_)) {
                cursor.block(&Token::CloseParen);
            }
            value_from_tokens("list-style-image", &start[..start.len() - cursor.tokens().len()])?
        }
        _ => return None,
    };
    cursor.skip_whitespace();
    Some(text)
}

/// All symbols in a value, if there is nothing else.
fn symbol_texts(mut value: Cursor) -> Option<Vec<String>> {
    let mut texts = Vec::new();
    value.trim();
    while !value.is_empty() {
        texts.push(symbol_text(&mut value)?);
    }
    Some(texts)
}

fn weighted_text(mut part: Cursor) -> Option<(u32, String)> {
    part.trim();
    let before = integer(&mut part);
    let symbol = symbol_text(&mut part)?;
    let weight = before.or_else(|| integer(&mut part))?;
    part.is_empty().then_some((u32::try_from(weight).ok()?, symbol))
}

fn weighted_texts(value: Cursor) -> Option<Vec<(u32, String)>> {
    let all: Vec<_> = value.split_commas().into_iter().map(weighted_text).collect::<Option<_>>()?;
    all.is_sorted_by(|a, b| a.0 > b.0).then_some(all)
}

/// The value of a descriptor as scripts see it, or `None` if it is not valid.
pub(crate) fn descriptor_text(name: &str, mut value: Cursor) -> Option<String> {
    value.trim();
    let weighted = |(weight, symbol): (u32, String)| format!("{weight} {symbol}");
    let symbols = |least: usize, most: usize| {
        symbol_texts(value).filter(|all| (least..=most).contains(&all.len())).map(|all| all.join(" "))
    };
    match name {
        "system" | "range" | "fallback" => {
            CounterStyle::default().set(name, value, false)?;
            let part = |part: Cursor| {
                let words = part.tokens().iter().filter(|token| **token != Token::Whitespace);
                let words = words.enumerate().map(|(index, token)| match token {
                    // Names keep their case.
                    Token::Ident(word) if name == "range" || name == "system" && index == 0 => {
                        word.to_ascii_lowercase()
                    }
                    token => write_tokens(std::slice::from_ref(token)),
                });
                words.collect::<Vec<_>>().join(" ")
            };
            Some(value.split_commas().into_iter().map(part).collect::<Vec<_>>().join(", "))
        }
        "symbols" => symbols(1, usize::MAX),
        "negative" => symbols(1, 2),
        "prefix" | "suffix" => symbols(1, 1),
        "additive-symbols" => {
            Some(weighted_texts(value)?.into_iter().map(weighted).collect::<Vec<_>>().join(", "))
        }
        "pad" => weighted_text(value).map(weighted),
        "speak-as" => custom_ident(&mut value)
            .filter(|_| value.is_empty())
            .map(|name| write_tokens(&[Token::Ident(name.to_string())])),
        _ => None,
    }
}

/// What a descriptor of a rule is after a script set it, or `None` if it stays
/// as it is: <https://drafts.csswg.org/css-counter-styles/#dom-csscounterstylerule-system>
pub fn counter_descriptor(name: &str, value: &str, rule: &[DeclarationText]) -> Option<String> {
    let text = descriptor_text(name, Cursor::new(&tokenize(value)))?;
    let current = |wanted: &str| rule.iter().find(|d| d.name == wanted).map(|d| d.value.as_str());
    let read = |changed: bool| {
        let get = |wanted: &str| match changed && wanted == name {
            true => Some(text.as_str()),
            false => current(wanted),
        };
        let system = get("system")
            .and_then(|text| system(Cursor::new(&tokenize(text)), false))
            .unwrap_or(System::Symbolic);
        let count = |all: Option<usize>| all.unwrap_or(0);
        let symbols =
            count(get("symbols").and_then(|text| Some(symbol_texts(Cursor::new(&tokenize(text)))?.len())));
        let additive = count(
            get("additive-symbols")
                .and_then(|text| Some(weighted_texts(Cursor::new(&tokenize(text)))?.len())),
        );
        let is_usable = system.is_usable_with(symbols, additive);
        (system, is_usable)
    };
    let ((old, was_usable), (new, is_usable)) = (read(false), read(true));
    (discriminant(&old) == discriminant(&new) && (is_usable || !was_usable)).then_some(text)
}

/// The name that a script gives to a rule, if it can have that.
pub fn counter_style_name(name: &str) -> Option<String> {
    let name = rule_name(Cursor::new(&tokenize(name)), false)?;
    Some(crate::cascade::CounterStyles::usual_name(&name).to_string())
}

impl System {
    /// Whether these are enough symbols.
    fn is_usable_with(&self, count: usize, additive: usize) -> bool {
        match self {
            Self::Cyclic | Self::Symbolic | Self::Fixed(_) => count > 0,
            Self::Numeric | Self::Alphabetic => count > 1,
            Self::Additive => additive > 0,
            Self::Extends(_) => count == 0 && additive == 0,
            Self::Chinese { .. } => count == 15,
            Self::Myriads => additive > 0 && count == 4,
            Self::Ethiopic => count == 20,
            Self::NkoOrdinal => count == 10,
        }
    }
}

impl CounterStyle {
    /// Returns `None` if the value is not valid.
    fn set(&mut self, descriptor: &str, mut value: Cursor, ours: bool) -> Option<()> {
        match descriptor {
            "system" => self.system = Some(system(value, ours)?),
            "symbols" => {
                let mut symbols = Vec::new();
                while !value.is_empty() {
                    symbols.push(symbol(&mut value)?);
                }
                self.symbols = (!symbols.is_empty()).then_some(symbols)?;
            }
            "additive-symbols" => {
                let tuples = value.split_commas().into_iter().map(|mut part| {
                    part.trim();
                    weighted(&mut part)
                });
                let tuples: Vec<_> = tuples.collect::<Option<_>>()?;
                self.additive = tuples.is_sorted_by(|a, b| a.0 > b.0).then_some(tuples)?;
            }
            "negative" => {
                let before = symbol(&mut value)?;
                let after = if value.is_empty() { "".into() } else { symbol(&mut value)? };
                self.negative = value.is_empty().then_some(Some([before, after]))?;
            }
            "prefix" | "suffix" => {
                let symbol = Some(symbol(&mut value).filter(|_| value.is_empty())?);
                *(if descriptor == "prefix" { &mut self.prefix } else { &mut self.suffix }) = symbol;
            }
            "range" => {
                if matches!(value.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("auto")) {
                    value.next();
                    self.range = value.is_empty().then_some(None)?;
                    return Some(());
                }
                let bound = |part: &mut Cursor, infinite: i32| match part.peek() {
                    Some(Token::Ident(word)) if word.eq_ignore_ascii_case("infinite") => {
                        part.next();
                        part.skip_whitespace();
                        Some(infinite)
                    }
                    _ => integer(part),
                };
                let ranges = value.split_commas().into_iter().map(|mut part| {
                    part.trim();
                    let range = [bound(&mut part, i32::MIN)?, bound(&mut part, i32::MAX)?];
                    (part.is_empty() && range[0] <= range[1]).then_some(range)
                });
                self.range = Some(ranges.collect::<Option<_>>()?);
            }
            "pad" => self.pad = Some(weighted(&mut value)?),
            "fallback" => self.fallback = Some(custom_ident(&mut value).filter(|_| value.is_empty())?),
            _ => {}
        }
        Some(())
    }

    /// Whether there are enough symbols for the system.
    fn is_usable(&self) -> bool {
        let system = self.system.as_ref().unwrap_or(&System::Symbolic);
        system.is_usable_with(self.symbols.len(), self.additive.len())
    }

    /// The name of the style that this one changes.
    pub fn extends(&self) -> Option<&Rc<str>> {
        match &self.system {
            Some(System::Extends(name)) => Some(name),
            _ => None,
        }
    }

    /// Takes everything that is not set here from `other`.
    pub fn extend(&self, other: &Self) -> Self {
        Self {
            system: other.system.clone(),
            symbols: other.symbols.clone(),
            additive: other.additive.clone(),
            negative: self.negative.clone().or_else(|| other.negative.clone()),
            prefix: self.prefix.clone().or_else(|| other.prefix.clone()),
            suffix: self.suffix.clone().or_else(|| other.suffix.clone()),
            range: self.range.clone().or_else(|| other.range.clone()),
            pad: self.pad.clone().or_else(|| other.pad.clone()),
            fallback: self.fallback.clone().or_else(|| other.fallback.clone()),
        }
    }

    pub fn fallback(&self) -> &str {
        self.fallback.as_deref().unwrap_or("decimal")
    }

    /// What goes before and after the number in a list item's marker.
    pub fn affixes(&self) -> [&str; 2] {
        [self.prefix.as_deref().unwrap_or(""), self.suffix.as_deref().unwrap_or(". ")]
    }

    /// Writes a number, or returns `None` if this style cannot:
    /// <https://drafts.csswg.org/css-counter-styles/#generate-a-counter>
    pub fn write(&self, value: i32) -> Option<String> {
        let system = self.system.as_ref().unwrap_or(&System::Symbolic);
        let in_range = match &self.range {
            Some(ranges) => ranges.iter().any(|[from, to]| (*from..=*to).contains(&value)),
            None => match system {
                System::Alphabetic | System::Symbolic => value > 0,
                System::Additive => value >= 0,
                _ => true,
            },
        };
        if !in_range {
            return None;
        }
        let signed = value < 0 && !matches!(system, System::Cyclic | System::Fixed(_));
        let mut text = self.digits(system, value)?;
        let [before, after] = match &self.negative {
            Some([before, after]) => [&**before, &**after],
            None => ["-", ""],
        };
        if let Some((width, padding)) = &self.pad {
            // Letters count along with their marks.
            let length = |text: &str| text.graphemes(true).count();
            let sign = if signed { length(before) + length(after) } else { 0 };
            let missing = (*width as usize).saturating_sub(length(&text) + sign);
            if missing.saturating_mul(padding.chars().count()) > MAX_LENGTH {
                return None;
            }
            text = padding.repeat(missing) + &text;
        }
        Some(if signed { format!("{before}{text}{after}") } else { text })
    }

    fn digits(&self, system: &System, value: i32) -> Option<String> {
        let symbols = &self.symbols;
        let count = symbols.len() as u32;
        let mut rest = value.unsigned_abs();
        let mut reversed: Vec<&str> = Vec::new();
        match system {
            System::Cyclic => {
                let index = (i64::from(value) - 1).rem_euclid(i64::from(count.max(1)));
                return Some(symbols.get(index as usize)?.to_string());
            }
            System::Fixed(first) => {
                let index = usize::try_from(i64::from(value) - i64::from(*first)).ok()?;
                return Some(symbols.get(index)?.to_string());
            }
            System::Symbolic => {
                let index = rest.checked_sub(1)?;
                let symbol = symbols.get((index % count) as usize)?;
                let times = (index / count) as usize + 1;
                let short = times.saturating_mul(symbol.len().max(1)) <= MAX_LENGTH * 4;
                return short.then(|| symbol.repeat(times));
            }
            System::Alphabetic => {
                while rest > 0 {
                    rest -= 1;
                    reversed.push(symbols.get((rest % count) as usize)?);
                    rest /= count;
                }
            }
            System::Numeric | System::NkoOrdinal => loop {
                reversed.push(symbols.get((rest % count) as usize)?);
                rest /= count;
                if rest == 0 {
                    break;
                }
            },
            System::Additive => return self.additive(rest),
            System::Chinese { informal } => {
                if rest == 0 {
                    return Some(symbols.first()?.to_string());
                }
                let zero: &str = symbols.first()?;
                for (group, mark) in [None, symbols.get(13), symbols.get(14)].into_iter().enumerate() {
                    let mut digits = if group == 2 { rest } else { rest % 10_000 };
                    rest = if group == 2 { 0 } else { rest / 10_000 };
                    if digits > 0 {
                        reversed.extend(mark.map(|mark| &**mark));
                    }
                    let is_short = *informal && (10..20).contains(&digits);
                    // Zeros at the end of a group are left out, and others are
                    // written once.
                    let mut is_started = digits == 0 && !reversed.is_empty();
                    for place in 0..4usize {
                        let digit = digits % 10;
                        digits /= 10;
                        if digit > 0 {
                            let mark = place.checked_sub(1).and_then(|mark| symbols.get(10 + mark));
                            reversed.extend(mark.map(|mark| &**mark));
                            if !(is_short && place == 1) {
                                reversed.push(symbols.get(digit as usize)?);
                            }
                            is_started = true;
                        } else if is_started
                            && (digits > 0 || rest > 0)
                            && reversed.last().is_some_and(|last| *last != zero)
                        {
                            reversed.push(zero);
                        }
                    }
                }
            }
            System::Myriads => {
                let [ten_thousands, millions, between, one] = &symbols[..] else { return None };
                if rest < 10_000 {
                    return self.additive(rest);
                }
                let groups = [
                    (rest / 100_000_000, &**millions),
                    (rest / 10_000 % 10_000, &**ten_thousands),
                    (rest % 10_000, ""),
                ];
                let groups = groups.into_iter().filter(|(number, _)| *number > 0);
                let groups = groups.map(|(number, mark)| match number {
                    1 if mark == &**ten_thousands => Some(one.to_string()),
                    _ => Some(self.additive(number)? + mark),
                });
                let groups: Option<Vec<_>> = groups.collect();
                return Some(groups?.join(&**between));
            }
            System::Ethiopic => {
                if rest == 1 {
                    return Some(symbols.first()?.to_string());
                }
                let mut index = 0;
                while rest > 0 {
                    let group = rest % 100;
                    rest /= 100;
                    let odd = index % 2 == 1;
                    if odd && group > 0 {
                        reversed.push(symbols.get(18)?);
                    } else if !odd && index > 0 {
                        reversed.push(symbols.get(19)?);
                    }
                    if !(group == 0 || (group == 1 && (rest == 0 || odd))) {
                        let (tens, ones) = (group / 10, group % 10);
                        reversed
                            .extend(ones.checked_sub(1).and_then(|i| symbols.get(i as usize)).map(|s| &**s));
                        reversed.extend(
                            tens.checked_sub(1).and_then(|i| symbols.get(9 + i as usize)).map(|s| &**s),
                        );
                    }
                    index += 1;
                }
            }
            System::Extends(_) => return None,
        }
        let mut text: String = reversed.into_iter().rev().collect();
        if *system == System::NkoOrdinal {
            text.push(if value.unsigned_abs() % 10 == 1 { '\u{307}' } else { '\u{323}' });
        }
        Some(text)
    }

    /// <https://drafts.csswg.org/css-counter-styles/#additive-system>
    fn additive(&self, mut rest: u32) -> Option<String> {
        if rest == 0 {
            let zero = self.additive.iter().find(|(weight, _)| *weight == 0);
            return zero.map(|(_, symbol)| symbol.to_string());
        }
        let mut text = String::new();
        for (weight, symbol) in self.additive.iter().filter(|(weight, _)| *weight > 0) {
            let times = (rest / weight) as usize;
            if times.saturating_mul(symbol.len().max(1)) > MAX_LENGTH * 4 {
                return None;
            }
            text.push_str(&symbol.repeat(times));
            rest %= weight;
        }
        (rest == 0).then_some(text)
    }
}

fn system(mut value: Cursor, ours: bool) -> Option<System> {
    let Some(Token::Ident(word)) = value.next() else { return None };
    value.skip_whitespace();
    let system = match word.to_ascii_lowercase().as_str() {
        "cyclic" => System::Cyclic,
        "numeric" => System::Numeric,
        "alphabetic" => System::Alphabetic,
        "symbolic" => System::Symbolic,
        "additive" => System::Additive,
        "fixed" if value.is_empty() => System::Fixed(1),
        "fixed" => System::Fixed(integer(&mut value)?),
        "extends" => System::Extends(custom_ident(&mut value)?),
        "-spook-chinese-informal" if ours => System::Chinese { informal: true },
        "-spook-chinese-formal" if ours => System::Chinese { informal: false },
        "-spook-myriads" if ours => System::Myriads,
        "-spook-ethiopic" if ours => System::Ethiopic,
        "-spook-nko-ordinal" if ours => System::NkoOrdinal,
        _ => return None,
    };
    value.is_empty().then_some(system)
}
