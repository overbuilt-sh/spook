//! Patterns for one part of an address:
//! <https://urlpattern.spec.whatwg.org/#pattern-strings>

use super::Invalid;
use spook_js::regexp::{MatchError, Program};
use spook_js::{is_id_continue, is_id_start};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Open,
    Close,
    Regexp,
    Name,
    Char,
    Escaped,
    /// `?` or `+`.
    Modifier,
    Asterisk,
    End,
    Invalid,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokenKind,
    /// Where it starts, in characters.
    pub index: usize,
    pub value: String,
}

/// Splits a pattern into tokens. What makes no sense is an error, unless this is
/// `lenient`. <https://urlpattern.spec.whatwg.org/#tokenize>
pub fn tokenize(input: &[char], lenient: bool) -> Result<Vec<Token>, Invalid> {
    let (mut tokens, mut index) = (Vec::new(), 0);
    while let Some(&c) = input.get(index) {
        let whole = |kind| Some((kind, index, index + 1, index + 1));
        // The kind, where the value starts and ends, and where to go on.
        let found = match c {
            '*' => whole(TokenKind::Asterisk),
            '+' | '?' => whole(TokenKind::Modifier),
            '{' => whole(TokenKind::Open),
            '}' => whole(TokenKind::Close),
            '\\' => {
                (index + 1 < input.len()).then_some((TokenKind::Escaped, index + 1, index + 2, index + 2))
            }
            ':' => {
                let rest = &input[index + 1..];
                let is_part =
                    |&(at, &c): &(usize, &char)| if at == 0 { is_id_start(c) } else { is_id_continue(c) };
                let length = rest.iter().enumerate().take_while(is_part).count();
                let end = index + 1 + length;
                (length > 0).then_some((TokenKind::Name, index + 1, end, end))
            }
            '(' => end_of_regexp(input, index + 1).map(|end| (TokenKind::Regexp, index + 1, end, end + 1)),
            _ => whole(TokenKind::Char),
        };
        let next = match found {
            Some((kind, start, end, next)) => {
                tokens.push(Token { kind, index, value: input[start..end].iter().collect() });
                next
            }
            None if lenient => {
                tokens.push(Token { kind: TokenKind::Invalid, index, value: c.to_string() });
                index + 1
            }
            None => return Err("this pattern has characters that need a backslash"),
        };
        index = next;
    }
    tokens.push(Token { kind: TokenKind::End, index, value: String::new() });
    Ok(tokens)
}

/// Where the parenthesis closes that opened before `start`.
fn end_of_regexp(input: &[char], start: usize) -> Option<usize> {
    let (mut depth, mut at) = (1, start);
    if input.get(start) == Some(&'?') {
        return None;
    }
    loop {
        let c = *input.get(at).filter(|c| c.is_ascii())?;
        match c {
            '\\' => {
                input.get(at + 1).filter(|c| c.is_ascii())?;
                at += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return (at > start).then_some(at);
                }
            }
            // Groups that count would confuse which one is which.
            '(' => {
                depth += 1;
                if input.get(at + 1) != Some(&'?') {
                    return None;
                }
            }
            _ => {}
        }
        at += 1;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fixed,
    Regexp,
    /// Anything up to the next delimiter.
    Segment,
    Anything,
}

#[derive(Clone, Debug)]
struct Part {
    kind: Kind,
    value: String,
    /// `?`, `*`, `+` or nothing.
    modifier: &'static str,
    name: String,
    prefix: String,
    suffix: String,
}

impl Part {
    fn fixed(value: String, modifier: &'static str) -> Self {
        let (name, prefix, suffix) = Default::default();
        Self { kind: Kind::Fixed, value, modifier, name, prefix, suffix }
    }

    fn is_once(&self) -> bool {
        matches!(self.modifier, "" | "?")
    }
}

/// How a part of an address is read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// What ends a segment.
    pub delimiter: Option<char>,
    /// What goes with a group after it.
    pub prefix: Option<char>,
    pub ignores_case: bool,
}

/// Checks and encodes text without anything special in it.
pub type Encode = fn(&str) -> Result<String, Invalid>;

const ANYTHING: &str = ".*";

impl Options {
    fn segment(&self) -> String {
        let delimiter = self.delimiter.map(|c| escape_regexp(c.encode_utf8(&mut [0; 4]))).unwrap_or_default();
        format!("[^{delimiter}]+?")
    }

    fn is_prefix(&self, text: &str) -> bool {
        self.prefix.is_some_and(|prefix| text.chars().eq([prefix]))
    }
}

/// <https://urlpattern.spec.whatwg.org/#pattern-parser>
struct Parser<'a> {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
    encode: Encode,
    options: &'a Options,
    parts: Vec<Part>,
    /// Text that may go on.
    pending: String,
    next_name: usize,
}

impl Parser<'_> {
    fn take(&mut self, kind: TokenKind) -> Option<String> {
        self.tokens.next_if(|token| token.kind == kind).map(|token| token.value)
    }

    fn modifier(&mut self) -> &'static str {
        match self.take(TokenKind::Modifier).or_else(|| self.take(TokenKind::Asterisk)).as_deref() {
            Some("?") => "?",
            Some("+") => "+",
            Some(_) => "*",
            None => "",
        }
    }

    /// The name of a group and what is in it, as a regular expression.
    fn group(&mut self) -> (Option<String>, Option<String>) {
        let name = self.take(TokenKind::Name);
        let mut inside = self.take(TokenKind::Regexp);
        if inside.is_none() && name.is_none() {
            inside = self.take(TokenKind::Asterisk).map(|_| ANYTHING.to_owned());
        }
        (name, inside)
    }

    fn text(&mut self) -> String {
        let mut text = String::new();
        while let Some(more) = self.take(TokenKind::Char).or_else(|| self.take(TokenKind::Escaped)) {
            text += &more;
        }
        text
    }

    fn flush(&mut self) -> Result<(), Invalid> {
        if !self.pending.is_empty() {
            let text = (self.encode)(&std::mem::take(&mut self.pending))?;
            self.parts.push(Part::fixed(text, ""));
        }
        Ok(())
    }

    fn parse(mut self) -> Result<Vec<Part>, Invalid> {
        while self.tokens.peek().is_some() {
            let char = self.take(TokenKind::Char);
            let group = self.group();
            if group.0.is_some() || group.1.is_some() {
                let mut prefix = char.unwrap_or_default();
                if !self.options.is_prefix(&prefix) {
                    self.pending += &std::mem::take(&mut prefix);
                }
                self.flush()?;
                let modifier = self.modifier();
                self.add(&prefix, group, "", modifier)?;
            } else if let Some(text) = char.or_else(|| self.take(TokenKind::Escaped)) {
                self.pending += &text;
            } else if self.take(TokenKind::Open).is_some() {
                let prefix = self.text();
                let group = self.group();
                let suffix = self.text();
                self.take(TokenKind::Close).ok_or("a brace in this pattern is not closed")?;
                let modifier = self.modifier();
                self.add(&prefix, group, &suffix, modifier)?;
            } else {
                self.flush()?;
                self.take(TokenKind::End).ok_or("this pattern has something in the wrong place")?;
            }
        }
        Ok(self.parts)
    }

    /// <https://urlpattern.spec.whatwg.org/#add-a-part>
    fn add(
        &mut self,
        prefix: &str,
        (name, inside): (Option<String>, Option<String>),
        suffix: &str,
        modifier: &'static str,
    ) -> Result<(), Invalid> {
        let has_group = name.is_some() || inside.is_some();
        if !has_group && modifier.is_empty() {
            self.pending += prefix;
            return Ok(());
        }
        self.flush()?;
        if !has_group {
            if !prefix.is_empty() {
                let text = (self.encode)(prefix)?;
                self.parts.push(Part::fixed(text, modifier));
            }
            return Ok(());
        }
        let segment = self.options.segment();
        let (kind, value) = match inside {
            None => (Kind::Segment, String::new()),
            Some(inside) if inside == segment => (Kind::Segment, String::new()),
            Some(inside) if inside == ANYTHING => (Kind::Anything, String::new()),
            Some(inside) => (Kind::Regexp, inside),
        };
        let name = name.unwrap_or_else(|| {
            self.next_name += 1;
            (self.next_name - 1).to_string()
        });
        if self.parts.iter().any(|part| part.name == name) {
            return Err("two groups of this pattern have the same name");
        }
        let (prefix, suffix) = ((self.encode)(prefix)?, (self.encode)(suffix)?);
        self.parts.push(Part { kind, value, modifier, name, prefix, suffix });
        Ok(())
    }
}

fn escape(text: &str, special: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if special.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn escape_regexp(text: &str) -> String {
    escape(text, r".+*?^${}()[]|/\")
}

/// Text as a pattern that only matches that.
pub fn escape_pattern(text: &str) -> String {
    escape(text, r"+*?:{}()\")
}

/// <https://urlpattern.spec.whatwg.org/#generate-a-regular-expression-and-name-list>
fn regexp(parts: &[Part], options: &Options) -> String {
    let mut out = "^".to_owned();
    for Part { kind, value, modifier, prefix, suffix, .. } in parts {
        let (value, prefix, suffix) = match kind {
            Kind::Fixed if modifier.is_empty() => {
                out += &escape_regexp(value);
                continue;
            }
            Kind::Fixed => {
                let _ = write!(out, "(?:{}){modifier}", escape_regexp(value));
                continue;
            }
            Kind::Segment => (options.segment(), prefix, suffix),
            Kind::Anything => (ANYTHING.to_owned(), prefix, suffix),
            Kind::Regexp => (value.clone(), prefix, suffix),
        };
        let is_bare = prefix.is_empty() && suffix.is_empty();
        let (prefix, suffix) = (escape_regexp(prefix), escape_regexp(suffix));
        let _ = match *modifier {
            "" | "?" if is_bare => write!(out, "({value}){modifier}"),
            "" | "?" => write!(out, "(?:{prefix}({value}){suffix}){modifier}"),
            _ if is_bare => write!(out, "((?:{value}){modifier})"),
            // What is between the repeated ones belongs to the group.
            _ => {
                let end = if *modifier == "*" { "?" } else { "" };
                write!(out, "(?:{prefix}((?:{value})(?:{suffix}{prefix}(?:{value}))*){suffix}){end}")
            }
        };
    }
    out + "$"
}

/// <https://urlpattern.spec.whatwg.org/#generate-a-pattern-string>
fn write_parts(parts: &[Part], options: &Options) -> String {
    let starts_name = |text: &str| text.chars().next().is_some_and(is_id_continue);
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        let before = index.checked_sub(1).map(|index| &parts[index]);
        let after = parts.get(index + 1);
        if part.kind == Kind::Fixed {
            let text = escape_pattern(&part.value);
            let _ = match part.modifier {
                "" => write!(out, "{text}"),
                modifier => write!(out, "{{{text}}}{modifier}"),
            };
            continue;
        }
        let is_named = |part: &Part| !part.name.starts_with(|c: char| c.is_ascii_digit());
        let has_name = is_named(part);
        let mut needs_braces =
            !part.suffix.is_empty() || (!part.prefix.is_empty() && !options.is_prefix(&part.prefix));
        // The name must not go on into what follows.
        if !needs_braces
            && has_name
            && part.kind == Kind::Segment
            && part.modifier.is_empty()
            && let Some(after) = after.filter(|after| after.prefix.is_empty() && after.suffix.is_empty())
        {
            needs_braces =
                if after.kind == Kind::Fixed { starts_name(&after.value) } else { !is_named(after) };
        }
        // The text before must not become a part of this.
        needs_braces |= part.prefix.is_empty()
            && before.is_some_and(|before| {
                before.kind == Kind::Fixed
                    && options.prefix.is_some_and(|prefix| before.value.ends_with(prefix))
            });
        if needs_braces {
            out.push('{');
        }
        out += &escape_pattern(&part.prefix);
        if has_name {
            let _ = write!(out, ":{}", part.name);
        }
        match part.kind {
            Kind::Regexp => _ = write!(out, "({})", part.value),
            Kind::Segment if !has_name => _ = write!(out, "({})", options.segment()),
            Kind::Anything => {
                let is_short = !has_name
                    && (before
                        .is_none_or(|before| before.kind == Kind::Fixed || !before.modifier.is_empty())
                        || needs_braces
                        || !part.prefix.is_empty());
                out += if is_short { "*" } else { "(.*)" };
            }
            Kind::Segment | Kind::Fixed => {}
        }
        if part.kind == Kind::Segment && has_name && starts_name(&part.suffix) {
            out.push('\\');
        }
        out += &escape_pattern(&part.suffix);
        if needs_braces {
            out.push('}');
        }
        out += part.modifier;
    }
    out
}

#[derive(Debug)]
enum Test {
    /// With one group that is everything.
    Anything,
    Exactly(String),
    Regexp(Box<Program>),
}

/// What one part of addresses has to be.
#[derive(Debug)]
pub struct Component {
    /// The pattern as it is always written.
    pub text: String,
    /// The names of the groups.
    names: Vec<String>,
    /// Whether someone wrote a regular expression.
    pub has_regexp: bool,
    test: Test,
}

/// What each group of a pattern found, by name.
pub type Groups = Vec<(String, Option<String>)>;

impl Component {
    /// <https://urlpattern.spec.whatwg.org/#compile-a-component>
    pub fn new(text: &str, encode: Encode, options: &Options) -> Result<Self, Invalid> {
        let tokens = tokenize(&text.chars().collect::<Vec<_>>(), false)?.into_iter().peekable();
        let (parts, pending) = (Vec::new(), String::new());
        let parts = Parser { tokens, encode, options, parts, pending, next_name: 0 }.parse()?;
        let test = match &parts[..] {
            [] => Test::Exactly(String::new()),
            [part] if part.kind == Kind::Fixed && part.modifier.is_empty() && !options.ignores_case => {
                Test::Exactly(part.value.clone())
            }
            [part]
                if part.kind == Kind::Anything
                    && part.is_once()
                    && part.prefix.is_empty()
                    && part.suffix.is_empty() =>
            {
                Test::Anything
            }
            parts => {
                let flags = if options.ignores_case { "vi" } else { "v" };
                let program = Program::new(&regexp(parts, options), flags);
                Test::Regexp(program.map_err(|_| "this pattern has a broken regular expression")?.into())
            }
        };
        Ok(Self {
            text: write_parts(&parts, options),
            has_regexp: parts.iter().any(|part| part.kind == Kind::Regexp),
            names: parts.into_iter().map(|part| part.name).filter(|name| !name.is_empty()).collect(),
            test,
        })
    }

    pub fn find(
        &self,
        input: &str,
        interrupt: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Groups>, MatchError> {
        let program = match &self.test {
            Test::Anything => return Ok(Some(vec![(self.names[0].clone(), Some(input.to_owned()))])),
            Test::Exactly(text) => return Ok((text == input).then(Vec::new)),
            Test::Regexp(program) => program,
        };
        let Some(found) = program.find_in(input, interrupt)? else { return Ok(None) };
        let units: Vec<u16> = input.encode_utf16().collect();
        let text = |(start, end): (usize, usize)| String::from_utf16_lossy(&units[start..end]);
        let groups = found.into_iter().skip(1).map(|group| group.map(text));
        Ok(Some(self.names.iter().cloned().zip(groups).collect()))
    }
}
