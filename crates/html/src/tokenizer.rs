//! <https://html.spec.whatwg.org/multipage/parsing.html#tokenization>
//!
//! The spec's character-by-character states are folded into functions that scan
//! to the next delimiter. Every delimiter is ASCII, so byte offsets found this
//! way are always valid `str` boundaries.

use crate::character_references::decode;
use spook_dom::Attribute;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(String),
    StartTag { name: String, attributes: Vec<Attribute>, self_closing: bool },
    EndTag(String),
    Comment(String),
    Text(String),
    Eof,
}

/// How character data is read, chosen by the tree builder after a start tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentModel {
    Data,
    /// Text with character references, until the named end tag.
    RcData(String),
    /// Raw text, until the named end tag.
    RawText(String),
    PlainText,
}

pub struct Tokenizer<'a> {
    input: &'a str,
    position: usize,
    content_model: ContentModel,
    xml: bool,
}

impl<'a> Tokenizer<'a> {
    /// `input` should already have its newlines normalized to `\n`.
    pub fn new(input: &'a str) -> Self {
        Self { input, position: 0, content_model: ContentModel::Data, xml: false }
    }

    /// Reads CDATA sections and DTDs too.
    pub fn xml(input: &'a str) -> Self {
        Self { xml: true, ..Self::new(input) }
    }

    pub fn set_content_model(&mut self, model: ContentModel) {
        self.content_model = model;
    }

    fn rest(&self) -> &'a str {
        &self.input[self.position..]
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    /// Consumes up to the first byte matching `stop`, or to the end.
    fn take_until(&mut self, stop: impl Fn(u8) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.bytes().position(stop).unwrap_or(rest.len());
        self.position += end;
        &rest[..end]
    }

    fn skip_whitespace(&mut self) {
        self.take_until(|b| !b.is_ascii_whitespace());
    }

    pub fn next_token(&mut self) -> Token {
        loop {
            if self.position >= self.input.len() {
                return Token::Eof;
            }
            let (end_tag, references) = match &self.content_model {
                ContentModel::Data => match self.data() {
                    Some(token) => return token,
                    None => continue,
                },
                ContentModel::PlainText => {
                    let text = self.rest().to_owned();
                    self.position = self.input.len();
                    return Token::Text(text);
                }
                ContentModel::RcData(name) => (name.clone(), true),
                ContentModel::RawText(name) => (name.clone(), false),
            };
            let rest = self.rest();
            let end = find_end_tag(rest, &end_tag).unwrap_or(rest.len());
            self.position += end;
            self.content_model = ContentModel::Data;
            if end > 0 {
                let text = &rest[..end];
                return Token::Text(if references { decode(text, false) } else { text.to_owned() });
            }
        }
    }

    /// One token of ordinary markup, or `None` if the input produced nothing.
    fn data(&mut self) -> Option<Token> {
        let rest = self.rest();
        if !rest.starts_with('<') {
            return Some(Token::Text(decode(self.take_until(|b| b == b'<'), false)));
        }
        match rest.as_bytes().get(1) {
            Some(b) if b.is_ascii_alphabetic() => {
                self.position += 1;
                self.tag().map(|(name, attributes, self_closing)| Token::StartTag {
                    name,
                    attributes,
                    self_closing,
                })
            }
            Some(b'/') => match rest.as_bytes().get(2) {
                Some(b) if b.is_ascii_alphabetic() => {
                    self.position += 2;
                    self.tag().map(|(name, ..)| Token::EndTag(name))
                }
                Some(b'>') => {
                    self.position += 3;
                    None
                }
                Some(_) => {
                    self.position += 2;
                    Some(self.bogus_comment())
                }
                None => {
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
                Some(self.bogus_comment())
            }
            _ => {
                self.position += 1;
                Some(Token::Text("<".into()))
            }
        }
    }

    /// Reads a tag from its name through `>`. A tag cut off by the end of the
    /// input is dropped, as the spec requires.
    fn tag(&mut self) -> Option<(String, Vec<Attribute>, bool)> {
        let name =
            self.take_until(|b| b.is_ascii_whitespace() || b == b'/' || b == b'>').to_ascii_lowercase();
        let mut attributes: Vec<Attribute> = Vec::new();
        loop {
            self.skip_whitespace();
            match self.peek()? {
                b'>' => {
                    self.position += 1;
                    return Some((name, attributes, false));
                }
                b'/' => {
                    self.position += 1;
                    if self.peek() == Some(b'>') {
                        self.position += 1;
                        return Some((name, attributes, true));
                    }
                }
                _ => {
                    let attribute = self.attribute()?;
                    // The first of a set of duplicates wins.
                    if attributes.iter().all(|a| a.name != attribute.name) {
                        attributes.push(attribute);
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
        self.take_until(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'='));
        let name = self.input[start..self.position].to_ascii_lowercase();
        self.skip_whitespace();
        if self.peek()? != b'=' {
            return Some(Attribute { name, value: String::new() });
        }
        self.position += 1;
        self.skip_whitespace();
        let value = match self.peek()? {
            quote @ (b'"' | b'\'') => {
                self.position += 1;
                let value = self.take_until(|b| b == quote);
                self.peek()?;
                self.position += 1;
                value
            }
            _ => self.take_until(|b| b.is_ascii_whitespace() || b == b'>'),
        };
        Some(Attribute { name, value: decode(value, true) })
    }

    fn markup_declaration(&mut self) -> Token {
        let rest = self.rest();
        if let Some(body) = rest.strip_prefix("--") {
            // `<!-->` and `<!--->` are complete, empty comments.
            for empty in [">", "->"] {
                if body.starts_with(empty) {
                    self.position += 2 + empty.len();
                    return Token::Comment(String::new());
                }
            }
            let close = [("-->", 3), ("--!>", 4)]
                .into_iter()
                .filter_map(|(mark, len)| body.find(mark).map(|at| (at, len)))
                .min();
            let (end, close) = close.unwrap_or((body.len(), 0));
            self.position += 2 + end + close;
            return Token::Comment(body[..end].to_owned());
        }
        if self.xml
            && let Some(body) = rest.strip_prefix("[CDATA[")
        {
            let end = body.find("]]>").unwrap_or(body.len());
            self.position += (7 + end + 3).min(rest.len());
            return Token::Text(body[..end].to_owned());
        }
        if rest.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("doctype")) {
            self.position += 7;
            self.skip_whitespace();
            let name = self.take_until(|b| b.is_ascii_whitespace() || b == b'>').to_ascii_lowercase();
            if self.xml && self.take_until(|b| matches!(b, b'>' | b'[')).len() < self.rest().len() {
                // Declarations in the document itself are skipped.
                if self.peek() == Some(b'[') {
                    self.take_until(|b| b == b']');
                }
            }
            self.take_until(|b| b == b'>');
            self.position = (self.position + 1).min(self.input.len());
            return Token::Doctype(name);
        }
        self.bogus_comment()
    }

    fn bogus_comment(&mut self) -> Token {
        let text = self.take_until(|b| b == b'>').to_owned();
        self.position = (self.position + 1).min(self.input.len());
        Token::Comment(text)
    }
}

/// Finds `</name` followed by whitespace, `/` or `>`.
fn find_end_tag(text: &str, name: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    text.match_indices("</").map(|(at, _)| at).find(|at| {
        let start = at + 2;
        let end = start + name.len();
        bytes.get(start..end).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()))
            && bytes.get(end).is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
    })
}
