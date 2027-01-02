//! <https://html.spec.whatwg.org/multipage/parsing.html#tokenization>
//!
//! The spec's character-by-character states are folded into functions that scan
//! to the next delimiter. Every delimiter is ASCII, so byte offsets found this
//! way are always valid `str` boundaries.

use crate::character_references::decode;
use spook_dom::Attribute;
use std::borrow::Cow;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doctype {
    pub name: String,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub force_quirks: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(Doctype),
    StartTag {
        name: String,
        attributes: Vec<Attribute>,
        self_closing: bool,
    },
    EndTag(String),
    Comment(String),
    Text(String),
    /// A target and its data.
    ProcessingInstruction(String, String),
    Eof,
}

/// How character data is read, chosen by the tree builder after a start tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentModel {
    Data,
    /// Text with character references, until the named end tag, if there is one.
    RcData(Option<String>),
    /// Raw text, until the named end tag.
    RawText(String),
    /// Raw text in which comments can hide the end tag.
    Script,
    PlainText,
}

pub struct Tokenizer {
    input: String,
    position: usize,
    /// How much of the input may be read. What follows it comes after whatever
    /// `document.write` is still going to add.
    limit: usize,
    /// A script can still write more, even at the very end of the file.
    at_insertion_point: bool,
    /// Whether more input may be added at the end.
    open: bool,
    content_model: ContentModel,
    /// Whether `<![CDATA[` is not a comment, as in SVG.
    pub in_foreign_content: bool,
    /// Whether the last tag had two attributes of the same name.
    pub had_duplicates: bool,
    /// Whether the last text added ends in a carriage return, which a newline
    /// may still complete.
    after_return: bool,
    /// The same for the end of all input.
    ends_in_return: bool,
    /// Whether a token needed to see past the limit.
    starved: bool,
    /// How far lines were counted, how many there were before that, and where
    /// the last of them starts.
    counted: (usize, u32, usize),
    /// Where the text of the last script starts.
    script_start: (u32, u32),
}

/// Makes every line end in `\n`.
pub fn normalize_newlines(text: &str) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() }
}

impl Tokenizer {
    pub fn new(text: &str) -> Self {
        let input = normalize_newlines(text.strip_prefix('\u{feff}').unwrap_or(text));
        Self {
            position: 0,
            limit: input.len(),
            at_insertion_point: false,
            open: false,
            input,
            content_model: ContentModel::Data,
            in_foreign_content: false,
            had_duplicates: false,
            starved: false,
            counted: (0, 0, 0),
            script_start: (0, 0),
            after_return: false,
            ends_in_return: false,
        }
    }

    pub fn set_content_model(&mut self, model: ContentModel) {
        if model == ContentModel::Script {
            self.script_start = self.place();
        }
        self.content_model = model;
    }

    // Input that arrives later.

    /// Starts to wait for more input, instead of ending.
    pub fn keep_open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.limit = self.input.len();
    }

    /// Where the tokenizer will go on reading.
    pub fn position(&self) -> usize {
        self.position
    }

    /// Where all input so far ends.
    pub fn end(&self) -> usize {
        self.input.len()
    }

    /// Part of the input, or nothing if it is not there.
    pub fn between(&self, start: usize, end: usize) -> &str {
        self.input.get(start..end).unwrap_or_default()
    }

    /// Another one that reads on from here up to about `end`, and then waits
    /// for more.
    pub fn branch(&self, end: usize) -> Self {
        let end = self.input.floor_char_boundary(end);
        Self {
            content_model: self.content_model.clone(),
            in_foreign_content: self.in_foreign_content,
            open: true,
            ..Self::new(self.between(self.position, end))
        }
    }

    /// How many lines, and characters in the last of them, were read.
    pub fn place(&mut self) -> (u32, u32) {
        let (from, mut lines, mut line_start) = self.counted;
        for (at, _) in self.input[from..self.position].match_indices('\n') {
            lines += 1;
            line_start = from + at + 1;
        }
        self.counted = (self.position, lines, line_start);
        (lines, self.input[line_start..self.position].encode_utf16().count() as u32)
    }

    pub fn script_start(&self) -> (u32, u32) {
        self.script_start
    }

    /// Adds text at a position that has not been read yet, and reads no
    /// further than its end until told otherwise.
    pub fn insert(&mut self, at: usize, text: &str) -> usize {
        let rest = if self.after_return { text.strip_prefix('\n').unwrap_or(text) } else { text };
        self.after_return = text.ends_with('\r');
        let text = normalize_newlines(rest);
        let at = at.clamp(self.position, self.input.len());
        self.input.insert_str(at, &text);
        self.limit = at + text.len();
        self.limit
    }

    /// Adds text at the end of all input.
    pub fn append(&mut self, text: &str) {
        let other = std::mem::replace(&mut self.after_return, self.ends_in_return);
        self.insert(usize::MAX, text);
        self.ends_in_return = std::mem::replace(&mut self.after_return, other);
    }

    pub fn set_limit(&mut self, limit: Option<usize>) {
        self.at_insertion_point = limit.is_some();
        self.limit = limit.map_or(self.input.len(), |limit| limit.clamp(self.position, self.input.len()));
    }

    fn can_continue(&self) -> bool {
        self.open || self.at_insertion_point || self.limit < self.input.len()
    }

    // Reading.

    fn rest(&self) -> &str {
        &self.input[self.position..self.limit]
    }

    fn peek(&mut self) -> Option<u8> {
        let byte = self.input.as_bytes().get(self.position).copied().filter(|_| self.position < self.limit);
        self.starved |= byte.is_none();
        byte
    }

    /// Consumes up to the first byte matching `stop`, or to the end.
    fn take_until(&mut self, stop: impl Fn(u8) -> bool) -> &str {
        let rest = &self.input[self.position..self.limit];
        let found = rest.bytes().position(stop);
        self.starved |= found.is_none();
        let start = self.position;
        self.position += found.unwrap_or(rest.len());
        &self.input[start..self.position]
    }

    fn skip_whitespace(&mut self) {
        self.take_until(|b| !is_space(b));
    }

    /// The next token, or `None` if that depends on input still to come.
    pub fn next_token(&mut self) -> Option<Token> {
        loop {
            let is_end = !self.can_continue();
            if self.position >= self.limit {
                return is_end.then_some(Token::Eof);
            }
            let start = self.position;
            self.starved = false;
            let model = self.content_model.clone();
            let token = match model {
                ContentModel::Data => self.data(),
                ContentModel::PlainText => {
                    let text = replace_nul(self.rest()).into_owned();
                    self.position = self.limit;
                    self.starved = false;
                    Some(Token::Text(text))
                }
                ContentModel::RcData(name) => self.raw(true, |text| find_end_tag(text, name.as_deref()?)),
                ContentModel::RawText(name) => self.raw(false, |text| find_end_tag(text, &name)),
                ContentModel::Script => self.raw(false, find_script_end),
            };
            if self.starved && !is_end {
                self.position = start;
                return None;
            }
            if token.is_some() {
                return token;
            }
        }
    }

    /// Text up to an end tag, or nothing if the tag is next.
    fn raw(&mut self, references: bool, find: impl Fn(&str) -> Option<usize>) -> Option<Token> {
        let rest = self.rest();
        let found = find(rest);
        let more = found.is_none() && self.can_continue();
        let end = if more {
            // Expose the completed text at a write boundary. A possible end
            // tag or character reference needs the next chunk. Script data
            // has its own escaped states and is scanned as a whole.
            let name = match &self.content_model {
                ContentModel::RawText(name) | ContentModel::RcData(Some(name)) => name,
                _ => {
                    self.starved = true;
                    return None;
                }
            };
            let mut end = rest.len();
            if let Some(at) = rest.rfind('<') {
                let tail = &rest[at + 1..];
                if tail.is_empty()
                    || tail.strip_prefix('/').is_some_and(|part| {
                        name.get(..part.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(part))
                    })
                {
                    end = at;
                }
            }
            if references && end == rest.len() {
                end = complete_text(rest);
            }
            if end == 0 {
                self.starved = true;
                return None;
            }
            end
        } else {
            found.unwrap_or(rest.len())
        };
        let text = &rest[..end];
        let token = (end > 0).then(|| {
            Token::Text(if references {
                decode(&replace_nul(text), false)
            } else {
                replace_nul(text).into_owned()
            })
        });
        self.position += end;
        if !more {
            self.content_model = ContentModel::Data;
        }
        token
    }

    /// One token of ordinary markup, or `None` if the input produced nothing.
    fn data(&mut self) -> Option<Token> {
        let rest = self.rest();
        let bytes = rest.as_bytes();
        if bytes[0] != b'<' {
            return Some(self.text());
        }
        match bytes.get(1).copied() {
            Some(b) if b.is_ascii_alphabetic() => {
                self.position += 1;
                let (name, attributes, self_closing) = self.tag()?;
                Some(Token::StartTag { name, attributes, self_closing })
            }
            Some(b'/') => match bytes.get(2).copied() {
                Some(b'>') => {
                    self.position += 3;
                    None
                }
                Some(b) if b.is_ascii_alphabetic() => {
                    self.position += 2;
                    self.tag().map(|(name, ..)| Token::EndTag(name))
                }
                Some(_) => {
                    self.position += 2;
                    Some(self.bogus_comment())
                }
                None => {
                    self.starved = true;
                    self.position += 2;
                    Some(Token::Text("</".into()))
                }
            },
            Some(b'!') => {
                self.position += 2;
                Some(self.markup_declaration())
            }
            Some(b'?') => {
                self.position += 1;
                self.processing_instruction()
            }
            next => {
                self.starved |= next.is_none();
                self.position += 1;
                Some(Token::Text("<".into()))
            }
        }
    }

    fn text(&mut self) -> Token {
        let rest = &self.input[self.position..self.limit];
        let end = rest.find('<').unwrap_or(rest.len());
        let mut text = &rest[..end];
        if end == rest.len() && self.can_continue() {
            text = &text[..complete_text(text)];
            self.starved = text.is_empty();
        }
        let length = text.len();
        let token = Token::Text(decode(text, false));
        self.position += length;
        token
    }

    /// Reads a tag from its name through `>`. A tag cut off by the end of the
    /// input is dropped, as the spec requires.
    fn tag(&mut self) -> Option<(String, Vec<Attribute>, bool)> {
        let name = lower_name(self.take_until(|b| is_space(b) || b == b'/' || b == b'>'));
        let mut attributes: Vec<Attribute> = Vec::new();
        self.had_duplicates = false;
        loop {
            self.skip_whitespace();
            match self.peek()? {
                b'>' => {
                    self.position += 1;
                    return Some((name, attributes, false));
                }
                b'/' => {
                    self.position += 1;
                    if self.peek()? == b'>' {
                        self.position += 1;
                        return Some((name, attributes, true));
                    }
                }
                _ => {
                    let attribute = self.attribute()?;
                    // The first of a set of duplicates wins.
                    if attributes.iter().all(|a| a.name != attribute.name) {
                        attributes.push(attribute);
                    } else {
                        self.had_duplicates = true;
                    }
                }
            }
        }
    }

    fn attribute(&mut self) -> Option<Attribute> {
        let start = self.position;
        // A leading '=' is part of the name.
        if self.peek() == Some(b'=') {
            self.position += 1;
        }
        self.take_until(|b| is_space(b) || matches!(b, b'/' | b'>' | b'='));
        let name = lower_name(&self.input[start..self.position]);
        self.skip_whitespace();
        if self.peek()? != b'=' {
            return Some(Attribute::new(name, ""));
        }
        self.position += 1;
        self.skip_whitespace();
        let value = match self.peek()? {
            quote @ (b'"' | b'\'') => {
                self.position += 1;
                let value = attribute_value(self.take_until(|b| b == quote));
                self.peek()?;
                self.position += 1;
                value
            }
            _ => attribute_value(self.take_until(|b| is_space(b) || b == b'>')),
        };
        Some(Attribute::new(name, value))
    }

    fn markup_declaration(&mut self) -> Token {
        let rest = self.rest();
        // Any of these could still become something else.
        if ["--", "[CDATA["].iter().any(|start| start.starts_with(rest))
            || rest.len() < 7 && !rest.contains('>')
        {
            self.starved = true;
        }
        let rest = &self.input[self.position..self.limit];
        if let Some(body) = rest.strip_prefix("--") {
            // `<!-->` and `<!--->` are complete, empty comments.
            for empty in [">", "->"] {
                if body.starts_with(empty) {
                    self.position += 2 + empty.len();
                    return Token::Comment(String::new());
                }
            }
            let close = [("-->", 3), ("--!>", 4)]
                .iter()
                .filter_map(|(mark, len)| body.find(mark).map(|at| (at, *len)))
                .min();
            let (text, length) = match close {
                Some((end, close)) => (&body[..end], end + close),
                None => {
                    self.starved = true;
                    let unfinished = ["--!", "--", "-"].iter().find_map(|end| body.strip_suffix(end));
                    (unfinished.unwrap_or(body), body.len())
                }
            };
            let text = replace_nul(text).into_owned();
            self.position += 2 + length;
            return Token::Comment(text);
        }
        if self.in_foreign_content
            && let Some(body) = rest.strip_prefix("[CDATA[")
        {
            let found = body.find("]]>");
            self.starved |= found.is_none();
            let end = found.unwrap_or(body.len());
            let text = body[..end].to_owned();
            self.position += (7 + end + 3).min(rest.len());
            return Token::Text(text);
        }
        if rest.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("doctype")) {
            self.position += 7;
            return Token::Doctype(self.doctype());
        }
        self.bogus_comment()
    }

    fn doctype(&mut self) -> Doctype {
        self.skip_whitespace();
        let name = self.take_until(|b| is_space(b) || b == b'>').to_owned();
        let mut doctype = Doctype { name: lower_name(&name), ..Doctype::default() };
        doctype.force_quirks = name.is_empty();
        self.skip_whitespace();
        let keyword = self.rest().get(..6).unwrap_or("").to_ascii_uppercase();
        let is_public = keyword == "PUBLIC";
        if is_public || keyword == "SYSTEM" {
            self.position += 6;
            let mut ids = [None, None];
            let wanted = if is_public { 0..2 } else { 1..2 };
            for index in wanted.clone() {
                self.skip_whitespace();
                match self.peek() {
                    Some(quote @ (b'"' | b'\'')) => {
                        self.position += 1;
                        let id = replace_nul(self.take_until(|b| b == quote || b == b'>')).into_owned();
                        ids[index] = Some(id);
                        if self.peek() == Some(quote) {
                            self.position += 1;
                        } else {
                            doctype.force_quirks = true;
                            break;
                        }
                    }
                    // The second one may be left out.
                    Some(b'>') if index != wanted.start => break,
                    _ => {
                        doctype.force_quirks = true;
                        break;
                    }
                }
            }
            [doctype.public_id, doctype.system_id] = ids;
        } else if self.peek().is_none_or(|b| b != b'>') {
            doctype.force_quirks = true;
        }
        self.take_until(|b| b == b'>');
        if self.peek().is_none() {
            doctype.force_quirks = true;
        }
        self.position = (self.position + 1).min(self.limit);
        doctype
    }

    /// Reads on from the question mark. Those that look like XML
    /// declarations, or have an odd name, become comments.
    fn processing_instruction(&mut self) -> Option<Token> {
        let body = &self.rest()[1..];
        let is_name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        let length = body.bytes().position(|b| !is_name(b)).unwrap_or(body.len());
        let (target, data) = body.split_at(length);
        let Some(next) = data.bytes().next() else {
            self.starved = true;
            self.position = self.limit;
            return None;
        };
        let is_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
        if !target.bytes().next().is_some_and(is_start)
            || !(is_space(next) || matches!(next, b'?' | b'>'))
            || ["xml", "xml-stylesheet"].iter().any(|name| target.eq_ignore_ascii_case(name))
        {
            return Some(self.bogus_comment());
        }
        let Some(end) = data.find('>') else {
            self.starved = true;
            self.position = self.limit;
            return None;
        };
        let text = data[..end].trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8));
        let text = text.strip_suffix('?').unwrap_or(text);
        let token = Token::ProcessingInstruction(target.to_owned(), replace_nul(text).into_owned());
        self.position += 1 + length + end + 1;
        Some(token)
    }

    fn bogus_comment(&mut self) -> Token {
        let text = replace_nul(self.take_until(|b| b == b'>')).into_owned();
        self.position = (self.position + 1).min(self.limit);
        Token::Comment(text)
    }
}

/// The text before a possible partial character reference.
fn complete_text(text: &str) -> usize {
    if let Some(at) = text.rfind('&')
        && text[at + 1..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#')
    {
        return at;
    }
    text.len()
}

/// ASCII whitespace as the spec has it. Newlines are normalized already.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

fn lower_name(name: &str) -> String {
    let mut name = replace_nul(name).into_owned();
    name.make_ascii_lowercase();
    name
}

/// The value of an attribute, given how it is written.
fn attribute_value(text: &str) -> String {
    let text = replace_nul(text);
    if text.contains('&') { decode(&text, true) } else { text.into_owned() }
}

fn replace_nul(text: &str) -> Cow<'_, str> {
    if text.contains('\0') { text.replace('\0', "\u{fffd}").into() } else { text.into() }
}

/// Whether `</name` or `<name`, followed by whitespace, `/` or `>`, is at a position.
fn has_tag(bytes: &[u8], start: usize, name: &str) -> bool {
    let end = start + name.len();
    bytes.get(start..end).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()))
        && bytes.get(end).is_some_and(|b| is_space(*b) || matches!(b, b'/' | b'>'))
}

fn find_end_tag(text: &str, name: &str) -> Option<usize> {
    text.match_indices("</").map(|(at, _)| at).find(|at| has_tag(text.as_bytes(), at + 2, name))
}

/// The end tag of a script, unless it is inside `<!-- <script> -->`:
/// <https://html.spec.whatwg.org/multipage/parsing.html#script-data-state>
fn find_script_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut escaped, mut double) = (false, false);
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        if !escaped && rest.starts_with(b"<!--") {
            escaped = true;
            // The dashes may be those of the end, too.
            at += 2;
            continue;
        }
        if escaped && rest.starts_with(b"-->") {
            (escaped, double) = (false, false);
            at += 3;
            continue;
        }
        if rest.starts_with(b"</") && has_tag(bytes, at + 2, "script") {
            if !double {
                return Some(at);
            }
            double = false;
            at += 8;
            continue;
        }
        if escaped && !double && rest[0] == b'<' && has_tag(bytes, at + 1, "script") {
            double = true;
            at += 7;
            continue;
        }
        at += 1;
        at += bytes[at..].iter().position(|b| matches!(b, b'<' | b'-')).unwrap_or(bytes.len() - at);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_tag_and_attributes_across_chunks() {
        let mut tokenizer = Tokenizer::new("<X-É\0Z D-Ü=東京 d-Ü=lost d-ü=\"👻\" T='a\0&amp");
        tokenizer.keep_open();
        assert_eq!(tokenizer.next_token(), None);
        tokenizer.append(";β'></X-É\0Z>");
        tokenizer.close();
        assert_eq!(
            tokenizer.next_token(),
            Some(Token::StartTag {
                name: "x-É\u{fffd}z".into(),
                attributes: vec![
                    Attribute::new("d-Ü", "東京"),
                    Attribute::new("d-ü", "👻"),
                    Attribute::new("t", "a\u{fffd}&β"),
                ],
                self_closing: false,
            })
        );
        assert!(tokenizer.had_duplicates);
        assert_eq!(tokenizer.next_token(), Some(Token::EndTag("x-É\u{fffd}z".into())));
    }
}
