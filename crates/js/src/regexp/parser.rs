//! Regular expression text to a syntax tree.

use std::collections::BTreeSet;

use super::set::{self, CharSet};
use super::{emoji, property};
use crate::stack::StackLimit;
use crate::string::JsString;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub has_indices: bool,
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub unicode_sets: bool,
    pub sticky: bool,
}

impl Flags {
    pub fn parse(text: &JsString) -> Option<Self> {
        let mut flags = Self::default();
        for unit in text.units() {
            let flag = match u8::try_from(unit).ok()? {
                b'd' => &mut flags.has_indices,
                b'g' => &mut flags.global,
                b'i' => &mut flags.ignore_case,
                b'm' => &mut flags.multiline,
                b's' => &mut flags.dot_all,
                b'u' => &mut flags.unicode,
                b'v' => &mut flags.unicode_sets,
                b'y' => &mut flags.sticky,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        (!(flags.unicode && flags.unicode_sets)).then_some(flags)
    }

    /// Whether matching goes by code points instead of code units.
    pub fn by_code_point(&self) -> bool {
        self.unicode || self.unicode_sets
    }
}

#[derive(Clone, Debug)]
pub enum Node {
    Empty,
    /// One character out of a set.
    Set(CharSet),
    Sequence(Vec<Node>),
    Choice(Vec<Node>),
    Capture(Box<Node>, u32),
    /// Whichever of these groups took part in the match.
    BackReference {
        groups: Vec<u32>,
        ignore_case: bool,
    },
    /// Resolved to `BackReference` once all groups are known.
    NamedReference {
        name: Vec<u32>,
        ignore_case: bool,
    },
    LineStart {
        multiline: bool,
    },
    LineEnd {
        multiline: bool,
    },
    WordBoundary {
        negate: bool,
        ignore_case: bool,
    },
    Look {
        behind: bool,
        negate: bool,
        node: Box<Node>,
    },
    /// Groups in `first_group..end_group` are inside and reset by each round.
    Repeat {
        node: Box<Node>,
        min: u32,
        max: u32,
        greedy: bool,
        first_group: u32,
        end_group: u32,
    },
}

pub struct Pattern {
    pub node: Node,
    /// Including group 0, the whole match.
    pub group_count: u32,
    /// In order of appearance; a name may stand for several groups.
    pub names: Vec<(Vec<u32>, Vec<u32>)>,
}

/// What a `v` mode class matches: characters and longer strings.
#[derive(Clone, Default)]
struct ClassContents {
    set: CharSet,
    strings: BTreeSet<Vec<u32>>,
    /// Going by its syntax alone. Such a class cannot be negated.
    may_have_strings: bool,
}

impl From<CharSet> for ClassContents {
    fn from(set: CharSet) -> Self {
        Self { set, ..Self::default() }
    }
}

/// Which choice, and which part of it, from the outside in.
type Alternatives = Vec<(u32, u32)>;

struct Parser<'a> {
    source: Vec<u32>,
    at: usize,
    unicode: bool,
    sets: bool,
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    groups: u32,
    total_groups: u32,
    has_names: bool,
    /// Name, group, and the alternatives it is in, to allow repeats in different ones.
    names: Vec<(Vec<u32>, u32, Alternatives)>,
    references: Vec<Vec<u32>>,
    /// The alternatives being parsed.
    alternatives: Alternatives,
    choices: u32,
    stack: &'a StackLimit,
}

const UNBOUNDED: u32 = u32::MAX;
const MAX_GROUPS: u32 = 1 << 16;

pub fn parse(source: &JsString, flags: Flags, stack: &StackLimit) -> Result<Pattern> {
    let by_code_point = flags.by_code_point();
    let source: Vec<u32> =
        if by_code_point { source.code_points().collect() } else { source.units().map(u32::from).collect() };
    let mut parser = Parser {
        source,
        at: 0,
        unicode: by_code_point,
        sets: flags.unicode_sets,
        ignore_case: flags.ignore_case,
        multiline: flags.multiline,
        dot_all: flags.dot_all,
        groups: 1,
        total_groups: 1,
        has_names: false,
        names: Vec::new(),
        references: Vec::new(),
        alternatives: Vec::new(),
        choices: 0,
        stack,
    };
    parser.count_groups();
    if parser.total_groups > MAX_GROUPS {
        return Err("Too many groups".to_owned());
    }
    let mut node = parser.disjunction()?;
    if parser.at < parser.source.len() {
        return Err(if parser.peek() == c(')') { "Unmatched ')'" } else { "Unexpected character" }.to_owned());
    }
    let mut names: Vec<(Vec<u32>, Vec<u32>)> = Vec::new();
    for (name, group, _) in std::mem::take(&mut parser.names) {
        match names.iter_mut().find(|(n, _)| *n == name) {
            Some((_, groups)) => groups.push(group),
            None => names.push((name, vec![group])),
        }
    }
    if parser.references.iter().any(|r| !names.iter().any(|(n, _)| n == r)) {
        return Err("Invalid named capture referenced".to_owned());
    }
    if !parser.references.is_empty() {
        resolve_names(&mut node, &names);
    }
    Ok(Pattern { node, group_count: parser.groups, names })
}

fn resolve_names(node: &mut Node, names: &[(Vec<u32>, Vec<u32>)]) {
    match node {
        Node::NamedReference { name, ignore_case } => {
            let groups = names.iter().find(|(n, _)| n == name).map_or(Vec::new(), |(_, g)| g.clone());
            *node = Node::BackReference { groups, ignore_case: *ignore_case };
        }
        Node::Sequence(nodes) | Node::Choice(nodes) => {
            nodes.iter_mut().for_each(|n| resolve_names(n, names));
        }
        Node::Capture(node, _) | Node::Look { node, .. } | Node::Repeat { node, .. } => {
            resolve_names(node, names);
        }
        _ => {}
    }
}

const fn c(c: char) -> Option<u32> {
    Some(c as u32)
}

/// `\Z`: at the end, or before a line terminator at the end.
fn before_last_line_end() -> Node {
    let end = || Node::LineEnd { multiline: false };
    let unit = |c| Node::Set(CharSet::from_ranges([(c, c)]));
    let line_end = Node::Sequence(vec![Node::Set(set::line_terminators()), end()]);
    let two_unit_line_end = Node::Sequence(vec![unit(0x0D), unit(0x0A), end()]);
    let node = Box::new(Node::Choice(vec![end(), line_end, two_unit_line_end]));
    Node::Look { behind: false, negate: false, node }
}

fn is_syntax_character(p: u32) -> bool {
    char::from_u32(p).is_some_and(|c| "^$\\.*+?()[]{}|".contains(c))
}

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.source.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u32> {
        self.source.get(self.at + offset).copied()
    }

    fn looking_at(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(i, ch)| self.peek_at(i) == Some(u32::from(ch)))
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.looking_at(text);
        if found {
            self.at += text.len();
        }
        found
    }

    /// Counts capture groups ahead of time, as `\2` may come before group 2.
    fn count_groups(&mut self) {
        let mut depth = 0;
        let mut at = 0;
        while let Some(point) = self.source.get(at) {
            match char::from_u32(*point) {
                Some('\\') => at += 1,
                Some('[') if depth == 0 || self.sets => depth += 1,
                Some(']') if depth > 0 => depth -= 1,
                Some('(') if depth == 0 => {
                    let next = |i: usize| self.source.get(at + i).copied();
                    if next(1) != c('?') {
                        self.total_groups += 1;
                    } else if next(2) == c('<') && next(3) != c('=') && next(3) != c('!') {
                        self.total_groups += 1;
                        self.has_names = true;
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }

    fn disjunction(&mut self) -> Result<Node> {
        if self.stack.is_exceeded() {
            return Err("Regular expression too large".to_owned());
        }
        self.choices += 1;
        let choice = self.choices;
        let mut options = Vec::new();
        loop {
            self.alternatives.push((choice, options.len() as u32));
            let option = self.alternative();
            self.alternatives.pop();
            options.push(option?);
            if !self.eat("|") {
                break;
            }
        }
        Ok(if options.len() == 1 { options.remove(0) } else { Node::Choice(options) })
    }

    fn alternative(&mut self) -> Result<Node> {
        let mut nodes = Vec::new();
        while let Some(next) = self.peek() {
            if Some(next) == c('|') || Some(next) == c(')') {
                break;
            }
            nodes.push(self.term()?);
        }
        Ok(match nodes.len() {
            0 => Node::Empty,
            1 => nodes.remove(0),
            _ => Node::Sequence(nodes),
        })
    }

    fn term(&mut self) -> Result<Node> {
        let first_group = self.groups;
        let mut quantifiable = true;
        let node = if self.eat("^") {
            return Ok(Node::LineStart { multiline: self.multiline });
        } else if self.eat("$") {
            return Ok(Node::LineEnd { multiline: self.multiline });
        } else if self.eat("(") {
            let (node, is_look) = self.group()?;
            if is_look {
                let behind = matches!(node, Node::Look { behind: true, .. });
                quantifiable = !self.unicode && !behind;
            }
            node
        } else if self.eat(".") {
            Node::Set(if self.dot_all { CharSet::all() } else { set::line_terminators().complement() })
        } else if self.looking_at("[") {
            self.class()?
        } else if self.eat("\\b") {
            return Ok(Node::WordBoundary { negate: false, ignore_case: self.ignore_case });
        } else if self.eat("\\B") {
            return Ok(Node::WordBoundary { negate: true, ignore_case: self.ignore_case });
        } else if self.unicode && self.eat("\\A") {
            return Ok(Node::LineStart { multiline: false });
        } else if self.unicode && self.eat("\\z") {
            return Ok(Node::LineEnd { multiline: false });
        } else if self.unicode && self.eat("\\Z") {
            return Ok(before_last_line_end());
        } else if self.eat("\\") {
            self.atom_escape()?
        } else {
            let Some(point) = self.peek() else { return Ok(Node::Empty) };
            match char::from_u32(point) {
                Some('*' | '+' | '?') => return Err("Nothing to repeat".to_owned()),
                Some('{') if self.unicode || self.braces()?.is_some() => {
                    return Err("Nothing to repeat".to_owned());
                }
                Some(']' | '}') if self.unicode => return Err("Lone quantifier brackets".to_owned()),
                _ => {}
            }
            self.at += 1;
            self.character(point)
        };
        self.quantifier(node, first_group, quantifiable)
    }

    fn character(&self, point: u32) -> Node {
        Node::Set(self.fold(CharSet::from_ranges([(point, point)])))
    }

    /// Prepares a set for matching without regard to case, if asked to.
    fn fold(&self, mut set: CharSet) -> CharSet {
        if self.ignore_case {
            set.close_over_case(self.unicode);
        }
        set
    }

    fn quantifier(&mut self, node: Node, first_group: u32, quantifiable: bool) -> Result<Node> {
        let start = self.at;
        let (min, max) = if self.eat("*") {
            (0, UNBOUNDED)
        } else if self.eat("+") {
            (1, UNBOUNDED)
        } else if self.eat("?") {
            (0, 1)
        } else if self.looking_at("{") {
            match self.braces()? {
                Some(range) => range,
                None if self.unicode => return Err("Incomplete quantifier".to_owned()),
                None => return Ok(node),
            }
        } else {
            return Ok(node);
        };
        if !quantifiable {
            self.at = start;
            return Err("Invalid quantifier".to_owned());
        }
        let greedy = !self.eat("?");
        let end_group = self.groups;
        Ok(Node::Repeat { node: Box::new(node), min, max, greedy, first_group, end_group })
    }

    /// `{n}`, `{n,}` or `{n,m}`. Moves past it only if it is one.
    fn braces(&mut self) -> Result<Option<(u32, u32)>> {
        let start = self.at;
        self.at += 1;
        let range = (|| {
            let min = self.number()?;
            let max = if self.eat(",") {
                if self.looking_at("}") { UNBOUNDED } else { self.number()? }
            } else {
                min
            };
            self.eat("}").then_some((min, max))
        })();
        match range {
            Some((min, max)) if min > max => Err("numbers out of order in {} quantifier".to_owned()),
            Some(range) => Ok(Some(range)),
            None => {
                self.at = start;
                Ok(None)
            }
        }
    }

    /// Decimal digits, saturating.
    fn number(&mut self) -> Option<u32> {
        let mut value = None;
        while let Some(digit) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(10)) {
            value = Some(value.unwrap_or(0u32).saturating_mul(10).saturating_add(digit));
            self.at += 1;
        }
        value
    }

    /// After `(`. Also returns whether it is a lookaround.
    fn group(&mut self) -> Result<(Node, bool)> {
        if !self.eat("?") {
            return self.capture().map(|n| (n, false));
        }
        for (text, behind, negate) in
            [("=", false, false), ("!", false, true), ("<=", true, false), ("<!", true, true)]
        {
            if self.eat(text) {
                let node = Box::new(self.disjunction()?);
                self.close_group()?;
                return Ok((Node::Look { behind, negate, node }, true));
            }
        }
        if self.eat("<") {
            let name = self.group_name()?;
            let place = self.alternatives.clone();
            let conflicts = |(other, _, theirs): &(Vec<u32>, u32, Vec<(u32, u32)>)| {
                // Fine if they are in different alternatives of the same choice.
                *other == name
                    && !place
                        .iter()
                        .any(|(choice, part)| theirs.iter().any(|(c, p)| c == choice && p != part))
            };
            if self.names.iter().any(conflicts) {
                return Err("Duplicate capture group name".to_owned());
            }
            self.names.push((name, self.groups, place));
            return self.capture().map(|n| (n, false));
        }
        let outer = (self.ignore_case, self.multiline, self.dot_all);
        if !self.eat(":") {
            self.modifiers()?;
        }
        let node = self.disjunction()?;
        self.close_group()?;
        (self.ignore_case, self.multiline, self.dot_all) = outer;
        // Kept apart from what is around it, so that a quantifier takes all of it.
        Ok((node, false))
    }

    fn capture(&mut self) -> Result<Node> {
        let index = self.groups;
        self.groups += 1;
        let node = self.disjunction()?;
        self.close_group()?;
        Ok(Node::Capture(Box::new(node), index))
    }

    fn close_group(&mut self) -> Result<()> {
        if self.eat(")") { Ok(()) } else { Err("Unterminated group".to_owned()) }
    }

    /// `ims-ims:`
    fn modifiers(&mut self) -> Result<()> {
        let mut seen = Vec::new();
        let mut on = true;
        loop {
            let Some(next) = self.peek().and_then(char::from_u32) else {
                return Err("Invalid group".to_owned());
            };
            self.at += 1;
            match next {
                'i' | 'm' | 's' if !seen.contains(&next) => {
                    seen.push(next);
                    match next {
                        'i' => self.ignore_case = on,
                        'm' => self.multiline = on,
                        _ => self.dot_all = on,
                    }
                }
                '-' if on => on = false,
                ':' if !seen.is_empty() => return Ok(()),
                _ => return Err("Invalid group".to_owned()),
            }
        }
    }

    /// `name>`
    fn group_name(&mut self) -> Result<Vec<u32>> {
        let mut name = Vec::new();
        let invalid = || "Invalid capture group name".to_owned();
        loop {
            let Some(mut point) = self.peek() else { return Err(invalid()) };
            self.at += 1;
            if Some(point) == c('>') {
                break;
            }
            if Some(point) == c('\\') {
                if !self.eat("u") {
                    return Err(invalid());
                }
                point = self.unicode_escape(true).ok_or_else(invalid)?;
            } else if (0xD800..0xDC00).contains(&point)
                && let Some(low @ 0xDC00..=0xDFFF) = self.peek()
            {
                self.at += 1;
                point = 0x10000 + ((point - 0xD800) << 10) + (low - 0xDC00);
            }
            let valid = char::from_u32(point).is_some_and(|c| {
                if name.is_empty() {
                    crate::syntax::lexer::is_id_start(c)
                } else {
                    crate::syntax::lexer::is_id_continue(c)
                }
            });
            if !valid {
                return Err(invalid());
            }
            name.push(point);
        }
        if name.is_empty() { Err(invalid()) } else { Ok(name) }
    }

    fn hex(&mut self, digits: usize) -> Option<u32> {
        let mut value = 0;
        for offset in 0..digits {
            value = value * 16 + self.peek_at(offset).and_then(char::from_u32)?.to_digit(16)?;
        }
        self.at += digits;
        Some(value)
    }

    /// After `\u`. Joins surrogate pairs and allows braces if `unicode`.
    fn unicode_escape(&mut self, unicode: bool) -> Option<u32> {
        let start = self.at;
        if unicode && self.eat("{") {
            let mut value = 0u32;
            let mut digits = 0;
            while let Some(digit) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(16)) {
                value = value.saturating_mul(16).saturating_add(digit);
                digits += 1;
                self.at += 1;
            }
            if digits > 0 && value <= 0x10_FFFF && self.eat("}") {
                return Some(value);
            }
            self.at = start;
            return None;
        }
        let high = self.hex(4)?;
        if unicode && (0xD800..0xDC00).contains(&high) {
            let after_high = self.at;
            if self.eat("\\u")
                && let Some(low @ 0xDC00..=0xDFFF) = self.hex(4)
            {
                return Some(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
            }
            self.at = after_high;
        }
        Some(high)
    }

    /// After a backslash outside of a class.
    fn atom_escape(&mut self) -> Result<Node> {
        let start = self.at;
        let ignore_case = self.ignore_case;
        if self.peek().is_some_and(|p| (0x31..=0x39).contains(&p)) {
            let group = self.number().unwrap_or(UNBOUNDED);
            if group < self.total_groups {
                return Ok(Node::BackReference { groups: vec![group], ignore_case });
            }
            if self.unicode {
                return Err("Invalid escape".to_owned());
            }
            self.at = start;
        }
        if self.looking_at("k") && (self.unicode || self.has_names) {
            self.at += 1;
            if !self.eat("<") {
                return Err("Invalid named reference".to_owned());
            }
            let name = self.group_name()?;
            self.references.push(name.clone());
            return Ok(Node::NamedReference { name, ignore_case });
        }
        if let Some(contents) = self.class_escape()? {
            return Ok(self.contents_node(contents));
        }
        let point = self.character_escape(false)?;
        Ok(self.character(point))
    }

    /// `\d`, `\w`, `\p{...}` and so on.
    fn class_escape(&mut self) -> Result<Option<ClassContents>> {
        let Some(point) = self.peek() else { return Err("\\ at end of pattern".to_owned()) };
        // A surrogate, which is not a `char`, stands for itself.
        let Some(letter) = char::from_u32(point) else { return Ok(None) };
        let set = match letter {
            'd' => set::digits(),
            'D' => set::digits().complement(),
            's' => set::spaces(),
            'S' => set::spaces().complement(),
            'w' => self.fold(set::word(self.ignore_case, self.unicode)),
            'W' => set::word(self.ignore_case, self.unicode).complement(),
            'p' | 'P' if self.unicode => {
                self.at += 1;
                return self.property(letter == 'P').map(Some);
            }
            _ => return Ok(None),
        };
        self.at += 1;
        let set = if letter == 'W' && !self.unicode { self.fold(set) } else { set };
        Ok(Some(set.into()))
    }

    fn property(&mut self, negate: bool) -> Result<ClassContents> {
        let invalid = || "Invalid property name".to_owned();
        if !self.eat("{") {
            return Err(invalid());
        }
        let mut name = String::new();
        loop {
            let next = self.peek().and_then(char::from_u32).ok_or_else(invalid)?;
            self.at += 1;
            if next == '}' {
                break;
            }
            name.push(next);
        }
        if let Some(strings) = self.sets.then(|| emoji::lookup(&name)).flatten() {
            if negate {
                return Err(invalid());
            }
            let mut contents = ClassContents { may_have_strings: true, ..ClassContents::default() };
            self.add_strings(&mut contents, strings);
            return Ok(contents);
        }
        let set = property::lookup(&name).ok_or_else(invalid)?;
        let set = match (negate, self.sets) {
            (false, _) => self.fold(set),
            (true, false) => self.fold(set.complement()),
            (true, true) => self.fold(set).complement(),
        };
        Ok(set.into())
    }

    fn add_strings(&self, contents: &mut ClassContents, strings: impl IntoIterator<Item = Vec<u32>>) {
        let mut single = Vec::new();
        for string in strings {
            if let [point] = string[..] {
                single.push((point, point));
                continue;
            }
            // One representative of each character, so that equal strings compare equal.
            let first = |point: &u32| {
                let folded = self.fold(CharSet::from_ranges([(*point, *point)]));
                folded.ranges().first().map_or(*point, |(first, _)| *first)
            };
            contents.strings.insert(if self.ignore_case {
                string.iter().map(first).collect()
            } else {
                string
            });
        }
        contents.set.union(&self.fold(CharSet::from_ranges(single)));
    }

    /// Escapes for one character, after the backslash.
    fn character_escape(&mut self, in_class: bool) -> Result<u32> {
        let invalid = || Err("Invalid escape".to_owned());
        let Some(point) = self.peek() else { return Err("\\ at end of pattern".to_owned()) };
        self.at += 1;
        let Some(letter) = char::from_u32(point) else { return Ok(point) };
        Ok(match letter {
            't' => 0x09,
            'n' => 0x0A,
            'v' => 0x0B,
            'f' => 0x0C,
            'r' => 0x0D,
            'b' if in_class => 0x08,
            '-' if in_class && self.unicode => point,
            'c' => {
                let next = self.peek().and_then(char::from_u32);
                match next {
                    Some(l) if l.is_ascii_alphabetic() => {
                        self.at += 1;
                        u32::from(l) % 32
                    }
                    Some(l) if in_class && !self.unicode && (l.is_ascii_digit() || l == '_') => {
                        self.at += 1;
                        u32::from(l) % 32
                    }
                    _ if self.unicode => return invalid(),
                    _ => {
                        // The backslash stands for itself, and the `c` is read again.
                        self.at -= 1;
                        0x5C
                    }
                }
            }
            '0' if !self.peek().is_some_and(|p| (0x30..=0x39).contains(&p)) => 0,
            '0'..='7' if !self.unicode => {
                let mut value = point - 0x30;
                // At most three digits, and at most 0o377.
                for _ in 0..2 {
                    if let Some(digit) = self.peek().filter(|p| (0x30..=0x37).contains(p))
                        && value * 8 + digit - 0x30 <= 0o377
                    {
                        value = value * 8 + digit - 0x30;
                        self.at += 1;
                    }
                }
                value
            }
            'x' => match self.hex(2) {
                Some(value) => value,
                None if self.unicode => return invalid(),
                None => point,
            },
            'u' => match self.unicode_escape(self.unicode) {
                Some(value) => value,
                None if self.unicode => return invalid(),
                None => point,
            },
            _ if self.unicode && !is_syntax_character(point) && letter != '/' => return invalid(),
            'k' if self.has_names => return invalid(),
            _ => point,
        })
    }

    // Classes.

    fn class(&mut self) -> Result<Node> {
        if self.sets {
            let contents = self.set_class()?;
            return Ok(self.contents_node(contents));
        }
        self.at += 1;
        let negate = self.eat("^");
        let mut set = Vec::new();
        let mut members = CharSet::default();
        loop {
            if self.eat("]") {
                break;
            }
            let first = self.class_atom()?;
            if self.looking_at("-") && self.peek_at(1) != c(']') && self.peek_at(1).is_some() {
                self.at += 1;
                let second = self.class_atom()?;
                match (&first, &second) {
                    (Ok(first), Ok(second)) => {
                        if first > second {
                            return Err("Range out of order in character class".to_owned());
                        }
                        set.push((*first, *second));
                    }
                    _ if self.unicode => return Err("Invalid character class".to_owned()),
                    _ => {
                        set.push((0x2D, 0x2D));
                        for atom in [first, second] {
                            match atom {
                                Ok(point) => set.push((point, point)),
                                Err(class) => members.union(&class),
                            }
                        }
                    }
                }
                continue;
            }
            match first {
                Ok(point) => set.push((point, point)),
                Err(class) => members.union(&class),
            }
        }
        members.union(&CharSet::from_ranges(set));
        let members = self.fold(members);
        Ok(Node::Set(if negate { members.complement() } else { members }))
    }

    /// A single character, or as the `Err` a class such as `\d`.
    fn class_atom(&mut self) -> Result<std::result::Result<u32, CharSet>> {
        let Some(point) = self.peek() else { return Err("Unterminated character class".to_owned()) };
        self.at += 1;
        if Some(point) != c('\\') {
            return Ok(Ok(point));
        }
        if let Some(contents) = self.class_escape()? {
            return Ok(Err(contents.set));
        }
        self.character_escape(true).map(Ok)
    }

    fn contents_node(&self, contents: ClassContents) -> Node {
        let ClassContents { set, strings, .. } = contents;
        if strings.is_empty() {
            return Node::Set(set);
        }
        let mut strings: Vec<_> = strings.into_iter().collect();
        // Longer strings win. Single characters come before the empty string.
        strings.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let has_empty = strings.last().is_some_and(Vec::is_empty);
        if has_empty {
            strings.pop();
        }
        let string = |s: Vec<u32>| Node::Sequence(s.into_iter().map(|p| self.character(p)).collect());
        let mut options: Vec<Node> = strings.into_iter().map(string).collect();
        options.push(Node::Set(set));
        if has_empty {
            options.push(Node::Empty);
        }
        Node::Choice(options)
    }

    /// A class in `v` mode, with nested classes and set operations.
    fn set_class(&mut self) -> Result<ClassContents> {
        if self.stack.is_exceeded() {
            return Err("Regular expression too large".to_owned());
        }
        self.at += 1;
        let negate = self.eat("^");
        let mut contents = ClassContents::default();
        if !self.looking_at("]") {
            contents = self.set_operand_or_range()?.0;
        }
        let operator = ["&&", "--"].into_iter().find(|o| self.looking_at(o));
        if let Some(operator) = operator {
            // The first operand must not have been a range, which would have eaten more.
            while self.eat(operator) {
                if operator == "&&" && self.looking_at("&") {
                    return Err("Invalid character in character class".to_owned());
                }
                let (other, is_range) = self.set_operand_or_range()?;
                if is_range {
                    return Err("Invalid set operation in character class".to_owned());
                }
                let is_common = |s: &Vec<u32>| other.strings.contains(s);
                if operator == "&&" {
                    contents.may_have_strings &= other.may_have_strings;
                    contents.set = contents.set.intersect(&other.set);
                    contents.strings.retain(is_common);
                } else {
                    contents.set = contents.set.subtract(&other.set);
                    contents.strings.retain(|s| !is_common(s));
                }
            }
            if !self.looking_at("]") {
                return Err("Invalid set operation in character class".to_owned());
            }
        }
        while !self.eat("]") {
            if self.looking_at("&&") || self.looking_at("--") {
                return Err("Invalid set operation in character class".to_owned());
            }
            let (other, _) = self.set_operand_or_range()?;
            contents.set.union(&other.set);
            contents.strings.extend(other.strings);
            contents.may_have_strings |= other.may_have_strings;
        }
        if negate {
            if contents.may_have_strings {
                return Err("Negated character class may contain strings".to_owned());
            }
            contents.set = contents.set.complement();
        }
        Ok(contents)
    }

    /// Also returns whether it was a range such as `a-z`.
    fn set_operand_or_range(&mut self) -> Result<(ClassContents, bool)> {
        if self.looking_at("[") {
            return Ok((self.set_class()?, false));
        }
        if self.eat("\\q{") {
            return Ok((self.class_strings()?, false));
        }
        if self.looking_at("\\") {
            self.at += 1;
            if let Some(contents) = self.class_escape()? {
                return Ok((contents, false));
            }
            self.at -= 1;
        }
        let first = self.set_character()?;
        let mut last = first;
        let is_range = self.looking_at("-") && !self.looking_at("--");
        if is_range {
            self.at += 1;
            last = self.set_character()?;
            if first > last {
                return Err("Range out of order in character class".to_owned());
            }
            if self.looking_at("&&") || self.looking_at("--") {
                return Err("Invalid set operation in character class".to_owned());
            }
        }
        let set = self.fold(CharSet::from_ranges([(first, last)]));
        Ok((set.into(), is_range))
    }

    /// `ClassSetCharacter`
    fn set_character(&mut self) -> Result<u32> {
        let Some(point) = self.peek() else { return Err("Unterminated character class".to_owned()) };
        let letter = char::from_u32(point).unwrap_or(' ');
        if letter == '\\' {
            self.at += 1;
            if let Some(next) = self.peek().and_then(char::from_u32)
                && "&-!#%,:;<=>@`~".contains(next)
            {
                self.at += 1;
                return Ok(u32::from(next));
            }
            return self.character_escape(true);
        }
        let is_double = self.peek_at(1) == Some(point) && "&!#$%*+,.:;<=>?@^`~".contains(letter);
        if is_double || "()[]{}/-|".contains(letter) {
            return Err("Invalid character in character class".to_owned());
        }
        self.at += 1;
        Ok(point)
    }

    /// After `\q{`: alternatives separated by `|`.
    fn class_strings(&mut self) -> Result<ClassContents> {
        let mut strings = vec![Vec::new()];
        while !self.eat("}") {
            if self.eat("|") {
                strings.push(Vec::new());
                continue;
            }
            let point = self.set_character()?;
            if let Some(string) = strings.last_mut() {
                string.push(point);
            }
        }
        let may_have_strings = strings.iter().any(|s| s.len() != 1);
        let mut contents = ClassContents { may_have_strings, ..ClassContents::default() };
        self.add_strings(&mut contents, strings);
        Ok(contents)
    }
}
