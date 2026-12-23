//! <https://drafts.csswg.org/css-syntax/#tokenization>

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(String),
    /// A name directly followed by `(`.
    Function(String),
    AtKeyword(String),
    Hash(String),
    String(String),
    BadString,
    Url(String),
    BadUrl,
    Number(f32),
    Percentage(f32),
    Dimension(f32, String),
    Whitespace,
    Colon,
    Semicolon,
    Comma,
    OpenParen,
    CloseParen,
    OpenSquare,
    CloseSquare,
    OpenCurly,
    CloseCurly,
    Delim(char),
    /// `<!--` or `-->`, which once hid style sheets from old browsers.
    HtmlComment,
}

pub fn tokenize(css: &str) -> Vec<Token> {
    let mut tokenizer = Tokenizer { chars: css.chars().collect(), position: 0 };
    let mut tokens = Vec::new();
    while let Some(token) = tokenizer.next_token() {
        tokens.push(token);
    }
    tokens
}

struct Tokenizer {
    chars: Vec<char>,
    position: usize,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-'
}

impl Tokenizer {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn at(&self, offset: usize, test: impl Fn(char) -> bool) -> bool {
        self.peek(offset).is_some_and(test)
    }

    fn valid_escape(&self, offset: usize) -> bool {
        self.peek(offset) == Some('\\') && self.at(offset + 1, |c| c != '\n')
    }

    fn starts_ident(&self, offset: usize) -> bool {
        match self.peek(offset) {
            Some('-') => {
                self.at(offset + 1, |c| is_name_start(c) || c == '-') || self.valid_escape(offset + 1)
            }
            Some(c) => is_name_start(c) || self.valid_escape(offset),
            None => false,
        }
    }

    fn starts_number(&self) -> bool {
        let sign = usize::from(self.at(0, |c| matches!(c, '+' | '-')));
        self.at(sign, |c| c.is_ascii_digit())
            || (self.peek(sign) == Some('.') && self.at(sign + 1, |c| c.is_ascii_digit()))
    }

    fn next_token(&mut self) -> Option<Token> {
        while self.peek(0) == Some('/') && self.peek(1) == Some('*') {
            self.position += 2;
            while self.peek(0).is_some() && !(self.peek(0) == Some('*') && self.peek(1) == Some('/')) {
                self.position += 1;
            }
            self.position = (self.position + 2).min(self.chars.len());
        }
        let c = self.peek(0)?;
        if c.is_ascii_whitespace() {
            while self.at(0, |c| c.is_ascii_whitespace()) {
                self.position += 1;
            }
            return Some(Token::Whitespace);
        }
        for mark in ["<!--", "-->"] {
            if mark.chars().enumerate().all(|(i, c)| self.peek(i) == Some(c)) {
                self.position += mark.len();
                return Some(Token::HtmlComment);
            }
        }
        if self.starts_number() {
            return Some(self.number());
        }
        if self.starts_ident(0) {
            return Some(self.ident_like());
        }
        self.position += 1;
        Some(match c {
            '"' | '\'' => self.string(c),
            '#' if self.at(0, is_name) || self.valid_escape(0) => Token::Hash(self.name()),
            '@' if self.starts_ident(0) => Token::AtKeyword(self.name().to_ascii_lowercase()),
            ':' => Token::Colon,
            ';' => Token::Semicolon,
            ',' => Token::Comma,
            '(' => Token::OpenParen,
            ')' => Token::CloseParen,
            '[' => Token::OpenSquare,
            ']' => Token::CloseSquare,
            '{' => Token::OpenCurly,
            '}' => Token::CloseCurly,
            _ => Token::Delim(c),
        })
    }

    fn name(&mut self) -> String {
        let mut name = String::new();
        loop {
            if self.valid_escape(0) {
                self.position += 1;
                name.push(self.escape());
            } else if let Some(c) = self.peek(0).filter(|c| is_name(*c)) {
                self.position += 1;
                name.push(c);
            } else {
                return name;
            }
        }
    }

    /// Reads an escaped code point, just past the backslash.
    fn escape(&mut self) -> char {
        let mut code = 0;
        let mut digits = 0;
        while digits < 6
            && let Some(digit) = self.peek(0).and_then(|c| c.to_digit(16))
        {
            code = code * 16 + digit;
            digits += 1;
            self.position += 1;
        }
        if digits > 0 {
            if self.at(0, |c| c.is_ascii_whitespace()) {
                self.position += 1;
            }
            return char::from_u32(code).filter(|c| *c != '\0').unwrap_or('\u{FFFD}');
        }
        let c = self.peek(0).unwrap_or('\u{FFFD}');
        self.position = (self.position + 1).min(self.chars.len());
        c
    }

    fn number(&mut self) -> Token {
        let start = self.position;
        if self.at(0, |c| matches!(c, '+' | '-')) {
            self.position += 1;
        }
        let digits = |t: &mut Self| {
            while t.at(0, |c| c.is_ascii_digit()) {
                t.position += 1;
            }
        };
        digits(self);
        if self.peek(0) == Some('.') && self.at(1, |c| c.is_ascii_digit()) {
            self.position += 1;
            digits(self);
        }
        if self.at(0, |c| matches!(c, 'e' | 'E')) {
            let sign = usize::from(self.at(1, |c| matches!(c, '+' | '-')));
            if self.at(1 + sign, |c| c.is_ascii_digit()) {
                self.position += 1 + sign;
                digits(self);
            }
        }
        let text: String = self.chars[start..self.position].iter().collect();
        let value: f32 = text.parse().unwrap_or(0.0);
        let value = value.clamp(-1e9, 1e9);
        if self.peek(0) == Some('%') {
            self.position += 1;
            Token::Percentage(value)
        } else if self.starts_ident(0) {
            Token::Dimension(value, self.name().to_ascii_lowercase())
        } else {
            Token::Number(value)
        }
    }

    fn ident_like(&mut self) -> Token {
        let name = self.name();
        if self.peek(0) != Some('(') {
            return Token::Ident(name);
        }
        self.position += 1;
        if name.eq_ignore_ascii_case("url") {
            let mut offset = 0;
            while self.at(offset, |c| c.is_ascii_whitespace()) {
                offset += 1;
            }
            if !self.at(offset, |c| matches!(c, '"' | '\'')) {
                self.position += offset;
                return self.unquoted_url();
            }
        }
        Token::Function(name.to_ascii_lowercase())
    }

    fn unquoted_url(&mut self) -> Token {
        let mut url = String::new();
        let mut valid = true;
        while let Some(c) = self.peek(0) {
            if self.valid_escape(0) {
                self.position += 1;
                url.push(self.escape());
                continue;
            }
            self.position += 1;
            match c {
                ')' => break,
                c if c.is_ascii_whitespace() => {
                    valid &= self.at(0, |c| c.is_ascii_whitespace() || c == ')') || self.peek(0).is_none();
                }
                '"' | '\'' | '(' | '\\' => valid = false,
                c => url.push(c),
            }
        }
        if valid { Token::Url(url) } else { Token::BadUrl }
    }

    fn string(&mut self, quote: char) -> Token {
        let mut text = String::new();
        while let Some(c) = self.peek(0) {
            match c {
                '\n' => return Token::BadString,
                '\\' => {
                    self.position += 1;
                    if self.peek(0) == Some('\n') {
                        self.position += 1;
                    } else if self.peek(0).is_some() {
                        text.push(self.escape());
                    }
                }
                _ => {
                    self.position += 1;
                    if c == quote {
                        break;
                    }
                    text.push(c);
                }
            }
        }
        Token::String(text)
    }
}

/// A read position in a run of tokens.
#[derive(Clone, Copy)]
pub struct Cursor<'a> {
    tokens: &'a [Token],
}

impl<'a> Cursor<'a> {
    pub fn new(tokens: &'a [Token]) -> Self {
        Self { tokens }
    }

    pub fn tokens(&self) -> &'a [Token] {
        self.tokens
    }

    /// Drops white space at both ends.
    pub fn trim(&mut self) {
        self.skip_whitespace();
        while let Some((Token::Whitespace, rest)) = self.tokens.split_last() {
            self.tokens = rest;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn peek(&self) -> Option<&'a Token> {
        self.tokens.first()
    }

    pub fn next(&mut self) -> Option<&'a Token> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(first)
    }

    pub fn skip_whitespace(&mut self) -> bool {
        let before = self.tokens.len();
        while self.peek() == Some(&Token::Whitespace) {
            self.next();
        }
        self.tokens.len() != before
    }

    /// Consumes `token` if it is next.
    pub fn eat(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        if found {
            self.next();
        }
        found
    }

    /// Takes the tokens up to the first top-level match of `stop`, leaving the
    /// matching token unread. Brackets are skipped as units.
    pub fn take_until(&mut self, stop: impl Fn(&Token) -> bool) -> Cursor<'a> {
        let mut closers: Vec<Token> = Vec::new();
        let mut end = self.tokens.len();
        for (index, token) in self.tokens.iter().enumerate() {
            if closers.is_empty() && stop(token) {
                end = index;
                break;
            }
            match token {
                Token::Function(_) | Token::OpenParen => closers.push(Token::CloseParen),
                Token::OpenSquare => closers.push(Token::CloseSquare),
                Token::OpenCurly => closers.push(Token::CloseCurly),
                t if closers.last() == Some(t) => {
                    closers.pop();
                }
                _ => {}
            }
        }
        let (taken, rest) = self.tokens.split_at(end);
        self.tokens = rest;
        Cursor { tokens: taken }
    }

    /// The contents of a bracket whose opening token was just read. Consumes
    /// the closing token too.
    pub fn block(&mut self, close: &Token) -> Cursor<'a> {
        let inner = self.take_until(|t| t == close);
        self.next();
        inner
    }

    /// Splits at top-level commas.
    pub fn split_commas(mut self) -> Vec<Cursor<'a>> {
        let mut parts = vec![self.take_until(|t| *t == Token::Comma)];
        while self.next().is_some() {
            parts.push(self.take_until(|t| *t == Token::Comma));
        }
        parts
    }
}
