use super::SyntaxError;
use super::names::{Name, Names};
use crate::string::StringBuilder;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum T {
    End,
    /// Any identifier or keyword.
    Word(Name),
    PrivateName(Name),
    Number(f64),
    BigInt(Name),
    String(Name),
    /// One piece of a template, up to `${` or the closing backtick (`tail`).
    Template {
        cooked: Option<Name>,
        raw: Name,
        tail: bool,
    },
    Regex {
        pattern: Name,
        flags: Name,
    },
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Ellipsis,
    Semicolon,
    Comma,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    NotEq,
    EqEqEq,
    NotEqEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    Shl,
    Shr,
    UShr,
    And,
    Or,
    Caret,
    Bang,
    Tilde,
    AndAnd,
    OrOr,
    Question2,
    Question,
    QuestionDot,
    Colon,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    StarStarEq,
    ShlEq,
    ShrEq,
    UShrEq,
    AndEq,
    OrEq,
    CaretEq,
    AndAndEq,
    OrOrEq,
    Question2Eq,
    Arrow,
    At,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: T,
    pub start: u32,
    pub end: u32,
    pub newline_before: bool,
    /// The word was written with escapes, so it cannot act as a keyword.
    pub escaped: bool,
    /// A legacy octal literal or escape, which strict code rejects.
    pub octal: bool,
}

pub struct Lexer<'s> {
    source: &'s str,
    bytes: &'s [u8],
    pos: usize,
    pub names: Names,
    /// Scripts, but not modules, may contain `<!--` and `-->` comments.
    pub html_comments: bool,
}

type Result<T> = std::result::Result<T, SyntaxError>;

pub fn is_id_start(c: char) -> bool {
    // Letters added by Other_ID_Start are part of XID_Start except these.
    c == '$' || c == '_' || unicode_ident::is_xid_start(c) || is_id_not_xid(c)
}

pub fn is_id_continue(c: char) -> bool {
    matches!(c, '$' | '_' | '\u{200C}' | '\u{200D}' | '\u{30FB}' | '\u{FF65}')
        || unicode_ident::is_xid_continue(c)
        || is_id_not_xid(c)
}

/// ID_Start characters that are left out of XID_Start for normalization's sake.
fn is_id_not_xid(c: char) -> bool {
    matches!(
        c,
        '\u{37A}' | '\u{E33}' | '\u{EB3}' | '\u{309B}' | '\u{309C}' | '\u{FC5E}'
            ..='\u{FC63}'
                | '\u{FDFA}'
                | '\u{FDFB}'
                | '\u{FE70}'
                | '\u{FE72}'
                | '\u{FE74}'
                | '\u{FE76}'
                | '\u{FE78}'
                | '\u{FE7A}'
                | '\u{FE7C}'
                | '\u{FE7E}'
                | '\u{FF9E}'
                | '\u{FF9F}'
    )
}

pub fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

pub fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\u{B}' | '\u{C}' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// Whether each byte can be a part of a word by itself.
const WORD_BYTES: [bool; 256] = {
    let mut table = [false; 256];
    let mut byte = 0;
    while byte < 128 {
        let b = byte as u8;
        table[byte] = b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
        byte += 1;
    }
    table
};

impl<'s> Lexer<'s> {
    /// The source text of a token.
    pub fn text(&self, token: Token) -> &'s str {
        self.source.get(token.start as usize..token.end as usize).unwrap_or_default()
    }

    pub fn new(source: &'s str, html_comments: bool) -> Self {
        Self::with_names(source, html_comments, Names::default())
    }

    pub fn with_names(source: &'s str, html_comments: bool, names: Names) -> Self {
        let mut lexer = Self { source, bytes: source.as_bytes(), pos: 0, names, html_comments };
        if source.starts_with("#!") {
            lexer.skip_line();
        }
        lexer
    }

    /// Continues from an earlier token, for example to read ahead and return.
    pub fn seek(&mut self, offset: u32) {
        self.pos = offset as usize;
    }

    /// Whether `=>` comes next.
    pub fn at_arrow(&mut self) -> Result<bool> {
        let start = self.pos;
        if !matches!(self.byte(), b'=' | b' ' | b'\t' | b'\n' | b'\r' | b'/' | 0x80..) {
            return Ok(false);
        }
        self.skip_trivia()?;
        let found = self.byte() == b'=' && self.byte_at(1) == b'>';
        self.pos = start;
        Ok(found)
    }

    #[inline]
    fn byte(&self) -> u8 {
        self.byte_at(0)
    }

    /// The byte `ahead` of the current one, or 0 at the end.
    fn byte_at(&self, ahead: usize) -> u8 {
        self.bytes.get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn char(&self) -> Option<char> {
        self.source.get(self.pos..)?.chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.char()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.byte() == byte && self.pos < self.bytes.len();
        self.pos += usize::from(found);
        found
    }

    fn error<R>(&self, message: &str) -> Result<R> {
        self.error_at(self.pos, message)
    }

    fn error_at<R>(&self, at: usize, message: &str) -> Result<R> {
        Err(SyntaxError::new(message, at as u32))
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.char()
            && !is_line_terminator(c)
        {
            self.pos += c.len_utf8();
        }
    }

    /// Skips whitespace and comments. Returns whether a line ended.
    #[inline]
    fn skip_trivia(&mut self) -> Result<bool> {
        let at_start = self.pos == 0;
        if self.byte() == b' ' {
            self.pos += 1;
        }
        // Between most tokens there is nothing, or one space.
        if matches!(self.byte(), b'!'..=b'.' | b'0'..=b'~') && !matches!(self.byte(), b'<' | b'-') {
            return Ok(at_start);
        }
        self.skip_more_trivia(at_start)
    }

    fn skip_more_trivia(&mut self, mut newline: bool) -> Result<bool> {
        loop {
            match self.byte() {
                b' ' | b'\t' | 0xB | 0xC => self.pos += 1,
                b'\n' | b'\r' => {
                    newline = true;
                    self.pos += 1;
                }
                b'/' if self.byte_at(1) == b'/' => self.skip_line(),
                b'/' if self.byte_at(1) == b'*' => {
                    let start = self.pos;
                    self.pos += 2;
                    loop {
                        match self.bump() {
                            None => return self.error_at(start, "Unterminated comment"),
                            Some('*') if self.byte() == b'/' => break,
                            Some(c) => newline |= is_line_terminator(c),
                        }
                    }
                    self.pos += 1;
                }
                b'<' if self.html_comments && self.bytes[self.pos..].starts_with(b"<!--") => self.skip_line(),
                b'-' if self.html_comments && newline && self.bytes[self.pos..].starts_with(b"-->") => {
                    self.skip_line();
                }
                0x80.. => match self.char() {
                    Some(c) if is_whitespace(c) => self.pos += c.len_utf8(),
                    Some(c) if is_line_terminator(c) => {
                        newline = true;
                        self.pos += c.len_utf8();
                    }
                    _ => return Ok(newline),
                },
                _ => return Ok(newline),
            }
        }
    }

    pub fn next(&mut self) -> Result<Token> {
        let newline_before = self.skip_trivia()?;
        let start = self.pos;
        let mut token =
            Token { kind: T::End, start: start as u32, end: 0, newline_before, escaped: false, octal: false };
        token.kind = match self.byte() {
            0 if self.pos >= self.bytes.len() => T::End,
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | b'\\' | 0x80.. => {
                let (name, escaped) = self.word()?;
                token.escaped = escaped;
                T::Word(name)
            }
            b'#' => {
                self.pos += 1;
                self.word()?;
                T::PrivateName(self.private_name(start)?)
            }
            b'0'..=b'9' => self.number(&mut token.octal)?,
            b'.' if self.byte_at(1).is_ascii_digit() => self.number(&mut token.octal)?,
            b'"' | b'\'' => self.string(&mut token.octal)?,
            b'`' => {
                self.pos += 1;
                self.template()?
            }
            _ => self.punctuator()?,
        };
        token.end = self.pos as u32;
        Ok(token)
    }

    /// Interns `#name` with escapes resolved.
    fn private_name(&mut self, start: usize) -> Result<Name> {
        let end = self.pos;
        self.pos = start + 1;
        let (name, _) = self.word()?;
        debug_assert_eq!(self.pos, end);
        let mut out = StringBuilder::new();
        out.push_str("#");
        out.push(&self.names.get(name).clone());
        Ok(self.names.intern(out.finish()))
    }

    fn word(&mut self) -> Result<(Name, bool)> {
        let start = self.pos;
        let bytes = self.bytes;
        let rest = &bytes[start..];
        self.pos += rest.iter().position(|b| !WORD_BYTES[usize::from(*b)]).unwrap_or(rest.len());
        if self.pos > start && !bytes[start].is_ascii_digit() && self.byte() != b'\\' && self.byte() < 0x80 {
            return Ok((self.names.intern_latin1(&bytes[start..self.pos]), false));
        }
        self.pos = start;
        let mut out = StringBuilder::new();
        let mut escaped = false;
        while let Some(c) = self.char() {
            let at = self.pos;
            let c = if c == '\\' {
                self.pos += 1;
                if !self.eat(b'u') {
                    return self.error("Invalid escape in identifier");
                }
                escaped = true;
                match self.unicode_escape().and_then(char::from_u32) {
                    Some(c) if is_id_continue(c) => c,
                    _ => return self.error_at(at, "Invalid escape in identifier"),
                }
            } else if is_id_continue(c) {
                self.pos += c.len_utf8();
                c
            } else {
                break;
            };
            if out.is_empty() && !is_id_start(c) {
                return self.error_at(at, "Invalid or unexpected token");
            }
            out.push_code_point(u32::from(c));
        }
        if out.is_empty() {
            return self.error("Invalid or unexpected token");
        }
        Ok((self.names.intern(out.finish()), escaped))
    }

    /// The rest of `\u0000` or `\u{0}`, after the `u`.
    fn unicode_escape(&mut self) -> Option<u32> {
        if !self.eat(b'{') {
            return self.hex_digits(4);
        }
        let mut value = 0u32;
        let start = self.pos;
        while let Some(digit) = char::from(self.byte()).to_digit(16) {
            value = value.checked_mul(16)?.checked_add(digit)?;
            self.pos += 1;
        }
        (self.pos > start && self.eat(b'}') && value <= 0x10_FFFF).then_some(value)
    }

    fn hex_digits(&mut self, count: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            value = value * 16 + char::from(self.byte()).to_digit(16)?;
            self.pos += 1;
        }
        Some(value)
    }

    fn number(&mut self, octal: &mut bool) -> Result<T> {
        let start = self.pos;
        // Most numbers are short integers.
        let digits = self.bytes[start..].iter().take(16).take_while(|b| b.is_ascii_digit()).count();
        let next = self.byte_at(digits);
        let is_plain = !matches!(next, b'.' | b'_' | b'$' | b'\\' | 0x80..) && !next.is_ascii_alphabetic();
        if is_plain && (1..16).contains(&digits) && (digits == 1 || self.byte() != b'0') {
            let digits = &self.bytes[start..start + digits];
            self.pos += digits.len();
            let value = digits.iter().fold(0u64, |value, digit| value * 10 + u64::from(digit - b'0'));
            return Ok(T::Number(value as f64));
        }
        let radix = match (self.byte(), self.byte_at(1) | 0x20) {
            (b'0', b'x') => 16,
            (b'0', b'o') => 8,
            (b'0', b'b') => 2,
            _ => 10,
        };
        let kind = if radix != 10 {
            self.pos += 2;
            let digits = self.digits(radix)?;
            if digits.is_empty() {
                return self.error("Invalid number");
            }
            if self.eat(b'n') {
                let text = format!("0{}{digits}", char::from(self.bytes[start + 1] | 0x20));
                T::BigInt(self.names.intern_latin1(text.as_bytes()))
            } else {
                T::Number(crate::numeric::parse_radix(&digits, radix))
            }
        } else if self.byte() == b'0' && self.byte_at(1).is_ascii_digit() {
            // Legacy: octal if every digit allows it, decimal otherwise.
            *octal = true;
            while self.byte().is_ascii_digit() {
                self.pos += 1;
            }
            let digits = &self.source[start..self.pos];
            if digits.bytes().all(|b| b < b'8') {
                T::Number(crate::numeric::parse_radix(digits, 8))
            } else {
                self.decimal(start)?
            }
        } else {
            if self.byte() != b'.' {
                let digits = self.digits(10)?;
                if digits.len() > 1 && digits.starts_with('0') {
                    return self.error("Invalid number");
                }
                if self.eat(b'n') {
                    let name = self.names.intern_latin1(digits.as_bytes());
                    return self.after_number(T::BigInt(name));
                }
            }
            self.decimal(start)?
        };
        self.after_number(kind)
    }

    /// The fraction and exponent of a decimal literal whose integer part has been read.
    fn decimal(&mut self, start: usize) -> Result<T> {
        if self.eat(b'.') && self.byte().is_ascii_digit() {
            self.digits(10)?;
        } else if self.bytes[self.pos - 1] == b'.' && self.byte() == b'_' {
            return self.error("Invalid number");
        }
        if self.byte() | 0x20 == b'e' {
            self.pos += 1;
            if matches!(self.byte(), b'+' | b'-') {
                self.pos += 1;
            }
            if self.digits(10)?.is_empty() {
                return self.error("Invalid number");
            }
        }
        let text = &self.source[start..self.pos];
        let value = if text.contains('_') { text.replace('_', "").parse() } else { text.parse() };
        Ok(T::Number(value.unwrap_or(f64::NAN)))
    }

    fn after_number(&self, kind: T) -> Result<T> {
        match self.char() {
            Some(c) if is_id_start(c) || c == '\\' || c.is_ascii_digit() => {
                self.error("Identifier directly after number")
            }
            _ => Ok(kind),
        }
    }

    /// Digits with separators removed.
    fn digits(&mut self, radix: u32) -> Result<String> {
        let mut out = String::new();
        loop {
            let c = char::from(self.byte());
            if c.is_digit(radix) {
                out.push(c);
            } else if c == '_' {
                let next = char::from(self.byte_at(1));
                if out.is_empty() || !next.is_digit(radix) {
                    return self.error("Misplaced numeric separator");
                }
            } else {
                return Ok(out);
            }
            self.pos += 1;
        }
    }

    fn string(&mut self, octal: &mut bool) -> Result<T> {
        let start = self.pos;
        let quote = self.bytes[start];
        self.pos += 1;
        // Most strings are plain ASCII: take them as they are.
        while !matches!(self.byte(), 0 | b'\\' | b'\n' | b'\r' | 0x80..) && self.byte() != quote {
            self.pos += 1;
        }
        let bytes = self.bytes;
        if self.byte() == quote && self.pos < bytes.len() {
            let name = self.names.intern_latin1(&bytes[start + 1..self.pos]);
            self.pos += 1;
            return Ok(T::String(name));
        }
        let mut out = StringBuilder::Latin1(bytes[start + 1..self.pos].to_vec());
        loop {
            match self.bump() {
                None | Some('\n' | '\r') => return self.error_at(start, "Unterminated string"),
                Some(c) if u32::from(c) == u32::from(quote) => break,
                Some('\\') => {
                    let at = self.pos - 1;
                    if !self.escape(&mut out, Some(octal)) {
                        return self.error_at(at, "Invalid escape sequence");
                    }
                }
                Some(c) => out.push_code_point(u32::from(c)),
            }
        }
        Ok(T::String(self.names.intern(out.finish())))
    }

    /// Reads one escape sequence after its backslash. Templates pass no
    /// `octal`, as they do not allow legacy octal escapes. False if invalid.
    fn escape(&mut self, out: &mut StringBuilder, octal: Option<&mut bool>) -> bool {
        let Some(c) = self.bump() else { return false };
        let value = match c {
            'n' => 0xA,
            't' => 0x9,
            'r' => 0xD,
            'b' => 0x8,
            'v' => 0xB,
            'f' => 0xC,
            '\r' => {
                self.eat(b'\n');
                return true;
            }
            '\n' | '\u{2028}' | '\u{2029}' => return true,
            'x' => match self.hex_digits(2) {
                Some(value) => value,
                None => return false,
            },
            'u' => match self.unicode_escape() {
                Some(value) => value,
                None => return false,
            },
            '0' if !self.byte().is_ascii_digit() => 0,
            '0'..='9' => {
                let Some(octal) = octal else { return false };
                *octal = true;
                let mut value = u32::from(c) - 0x30;
                if value > 7 {
                    out.push_code_point(u32::from(c));
                    return true;
                }
                let limit = if value <= 3 { 2 } else { 1 };
                for _ in 0..limit {
                    if let digit @ b'0'..=b'7' = self.byte() {
                        value = value * 8 + u32::from(digit - b'0');
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                value
            }
            c => u32::from(c),
        };
        out.push_code_point(value);
        true
    }

    fn template(&mut self) -> Result<T> {
        let start = self.pos;
        let mut cooked = StringBuilder::new();
        let mut raw = StringBuilder::new();
        let mut valid = true;
        loop {
            let at = self.pos;
            let tail = match self.bump() {
                None => return self.error_at(start, "Unterminated template"),
                Some('`') => true,
                Some('$') if self.eat(b'{') => false,
                Some('\\') => {
                    valid &= self.escape(&mut cooked, None);
                    let text = self.source[at..self.pos].replace("\r\n", "\n").replace('\r', "\n");
                    raw.push_str(&text);
                    continue;
                }
                Some('\r') => {
                    self.eat(b'\n');
                    cooked.push_unit(0xA);
                    raw.push_unit(0xA);
                    continue;
                }
                Some(c) => {
                    cooked.push_code_point(u32::from(c));
                    raw.push_code_point(u32::from(c));
                    continue;
                }
            };
            let raw = self.names.intern(raw.finish());
            let cooked = valid.then(|| self.names.intern(cooked.finish()));
            return Ok(T::Template { cooked, raw, tail });
        }
    }

    /// Reads the template piece after the `}` at `start`.
    pub fn template_continuation(&mut self, start: u32) -> Result<Token> {
        self.pos = start as usize + 1;
        let kind = self.template()?;
        Ok(Token { kind, start, end: self.pos as u32, newline_before: false, escaped: false, octal: false })
    }

    /// Reads a regular expression whose `/` is at `start`.
    pub fn regex(&mut self, start: u32) -> Result<Token> {
        self.pos = start as usize + 1;
        let mut in_class = false;
        loop {
            match self.bump() {
                Some('/') if !in_class => break,
                Some('[') => in_class = true,
                Some(']') => in_class = false,
                Some('\\') if self.char().is_some_and(|c| !is_line_terminator(c)) => {
                    self.bump();
                }
                Some(c) if c != '\\' && !is_line_terminator(c) => {}
                _ => return self.error_at(start as usize, "Unterminated regular expression"),
            }
        }
        let source = self.source;
        let pattern = self.names.intern(source[start as usize + 1..self.pos - 1].into());
        let flags_start = self.pos;
        while let Some(c) = self.char()
            && is_id_continue(c)
        {
            self.pos += c.len_utf8();
        }
        if self.byte() == b'\\' {
            return self.error("Invalid regular expression flags");
        }
        let flags = self.names.intern(source[flags_start..self.pos].into());
        let kind = T::Regex { pattern, flags };
        Ok(Token { kind, start, end: self.pos as u32, newline_before: false, escaped: false, octal: false })
    }

    fn punctuator(&mut self) -> Result<T> {
        let rest = &self.bytes[self.pos..];
        let (kind, len) = match rest {
            [b'{', ..] => (T::LBrace, 1),
            [b'}', ..] => (T::RBrace, 1),
            [b'(', ..] => (T::LParen, 1),
            [b')', ..] => (T::RParen, 1),
            [b'[', ..] => (T::LBracket, 1),
            [b']', ..] => (T::RBracket, 1),
            [b';', ..] => (T::Semicolon, 1),
            [b',', ..] => (T::Comma, 1),
            [b':', ..] => (T::Colon, 1),
            [b'~', ..] => (T::Tilde, 1),
            [b'@', ..] => (T::At, 1),
            [b'.', b'.', b'.', ..] => (T::Ellipsis, 3),
            [b'.', ..] => (T::Dot, 1),
            [b'<', b'<', b'=', ..] => (T::ShlEq, 3),
            [b'<', b'<', ..] => (T::Shl, 2),
            [b'<', b'=', ..] => (T::Le, 2),
            [b'<', ..] => (T::Lt, 1),
            [b'>', b'>', b'>', b'=', ..] => (T::UShrEq, 4),
            [b'>', b'>', b'>', ..] => (T::UShr, 3),
            [b'>', b'>', b'=', ..] => (T::ShrEq, 3),
            [b'>', b'>', ..] => (T::Shr, 2),
            [b'>', b'=', ..] => (T::Ge, 2),
            [b'>', ..] => (T::Gt, 1),
            [b'=', b'=', b'=', ..] => (T::EqEqEq, 3),
            [b'=', b'=', ..] => (T::EqEq, 2),
            [b'=', b'>', ..] => (T::Arrow, 2),
            [b'=', ..] => (T::Eq, 1),
            [b'!', b'=', b'=', ..] => (T::NotEqEq, 3),
            [b'!', b'=', ..] => (T::NotEq, 2),
            [b'!', ..] => (T::Bang, 1),
            [b'+', b'+', ..] => (T::PlusPlus, 2),
            [b'+', b'=', ..] => (T::PlusEq, 2),
            [b'+', ..] => (T::Plus, 1),
            [b'-', b'-', ..] => (T::MinusMinus, 2),
            [b'-', b'=', ..] => (T::MinusEq, 2),
            [b'-', ..] => (T::Minus, 1),
            [b'*', b'*', b'=', ..] => (T::StarStarEq, 3),
            [b'*', b'*', ..] => (T::StarStar, 2),
            [b'*', b'=', ..] => (T::StarEq, 2),
            [b'*', ..] => (T::Star, 1),
            [b'/', b'=', ..] => (T::SlashEq, 2),
            [b'/', ..] => (T::Slash, 1),
            [b'%', b'=', ..] => (T::PercentEq, 2),
            [b'%', ..] => (T::Percent, 1),
            [b'&', b'&', b'=', ..] => (T::AndAndEq, 3),
            [b'&', b'&', ..] => (T::AndAnd, 2),
            [b'&', b'=', ..] => (T::AndEq, 2),
            [b'&', ..] => (T::And, 1),
            [b'|', b'|', b'=', ..] => (T::OrOrEq, 3),
            [b'|', b'|', ..] => (T::OrOr, 2),
            [b'|', b'=', ..] => (T::OrEq, 2),
            [b'|', ..] => (T::Or, 1),
            [b'^', b'=', ..] => (T::CaretEq, 2),
            [b'^', ..] => (T::Caret, 1),
            [b'?', b'?', b'=', ..] => (T::Question2Eq, 3),
            [b'?', b'?', ..] => (T::Question2, 2),
            // `a?.5:b` is a conditional.
            [b'?', b'.', next, ..] if next.is_ascii_digit() => (T::Question, 1),
            [b'?', b'.', ..] => (T::QuestionDot, 2),
            [b'?', ..] => (T::Question, 1),
            _ => return self.error("Invalid or unexpected token"),
        };
        self.pos += len;
        Ok(kind)
    }
}
