//! Structured fields, as far as policies need them:
//! <https://www.rfc-editor.org/rfc/rfc9651.html>

/// A value without its parameters.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Token(String),
    String(String),
    Number(f64),
    Boolean(bool),
    Bytes(String),
    List(Vec<Item>),
}

impl Item {
    pub fn token(&self) -> Option<&str> {
        match self {
            Self::Token(token) => Some(token),
            _ => None,
        }
    }

    pub fn string(&self) -> Option<&str> {
        match self {
            Self::String(string) => Some(string),
            _ => None,
        }
    }
}

type Parameters = Vec<(String, Item)>;

/// A value and its parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub item: Item,
    pub parameters: Parameters,
}

impl Field {
    pub fn parameter(&self, name: &str) -> Option<&Item> {
        self.parameters.iter().rev().find(|(known, _)| known == name).map(|(_, item)| item)
    }
}

struct Reader<'a>(&'a str);

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<char> {
        self.0.chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let rest = self.0.strip_prefix(c);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    fn spaces(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t']);
    }

    fn take(&mut self, fits: impl Fn(char) -> bool) -> &'a str {
        let end = self.0.find(|c| !fits(c)).unwrap_or(self.0.len());
        let (taken, rest) = self.0.split_at(end);
        self.0 = rest;
        taken
    }

    fn key(&mut self) -> Option<String> {
        self.peek().filter(|c| c.is_ascii_lowercase() || *c == '*')?;
        let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.*".contains(c);
        Some(self.take(fits).to_owned())
    }

    fn bare(&mut self) -> Option<Item> {
        match self.peek()? {
            '"' => {
                self.eat('"');
                let mut text = String::new();
                loop {
                    let c = self.peek()?;
                    self.eat(c);
                    match c {
                        '"' => return Some(Item::String(text)),
                        '\\' => {
                            let escaped = self.peek().filter(|c| matches!(c, '"' | '\\'))?;
                            self.eat(escaped);
                            text.push(escaped);
                        }
                        ' '..='~' => text.push(c),
                        _ => return None,
                    }
                }
            }
            '?' => {
                self.eat('?');
                let is_true = self.eat('1');
                (is_true || self.eat('0')).then_some(Item::Boolean(is_true))
            }
            ':' => {
                self.eat(':');
                let text = self.take(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)).to_owned();
                self.eat(':').then_some(Item::Bytes(text))
            }
            c if c == '-' || c.is_ascii_digit() => {
                self.take(|c| c.is_ascii_digit() || c == '.' || c == '-').parse().ok().map(Item::Number)
            }
            c if c == '*' || c.is_ascii_alphabetic() => {
                let fits = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:/".contains(c);
                Some(Item::Token(self.take(fits).to_owned()))
            }
            _ => None,
        }
    }

    fn parameters(&mut self) -> Option<Parameters> {
        let mut found = Vec::new();
        while self.eat(';') {
            // Unlike elsewhere, tabs are not allowed here.
            self.0 = self.0.trim_start_matches(' ');
            let name = self.key()?;
            let value = if self.eat('=') { self.bare()? } else { Item::Boolean(true) };
            found.push((name, value));
        }
        Some(found)
    }

    fn field(&mut self) -> Option<Field> {
        let item = if self.eat('(') {
            let mut items = Vec::new();
            loop {
                self.spaces();
                if self.eat(')') {
                    break Item::List(items);
                }
                items.push(self.bare()?);
                self.parameters()?;
                self.peek().filter(|c| matches!(c, ' ' | ')'))?;
            }
        } else {
            self.bare()?
        };
        Some(Field { item, parameters: self.parameters()? })
    }

    /// Goes on to the next member. Returns whether there is one.
    fn next(&mut self) -> Option<bool> {
        self.spaces();
        if self.0.is_empty() {
            return Some(false);
        }
        self.eat(',').then_some(())?;
        self.spaces();
        (!self.0.is_empty()).then_some(true)
    }
}

/// A header with one value.
pub fn item(value: &str) -> Option<Field> {
    let mut reader = Reader(value.trim_matches(' '));
    let field = reader.field()?;
    reader.0.is_empty().then_some(field)
}

/// A header with values in some order. It says nothing if any of it is wrong.
pub fn list(value: &str) -> Option<Vec<Field>> {
    let mut reader = Reader(value.trim_matches(' '));
    let mut members = Vec::new();
    let mut has_more = !reader.0.is_empty();
    while has_more {
        members.push(reader.field()?);
        has_more = reader.next()?;
    }
    Some(members)
}

/// A header with values that have names. It says nothing if any of it is wrong.
pub fn dictionary(value: &str) -> Option<Vec<(String, Field)>> {
    let mut reader = Reader(value.trim_matches(' '));
    let mut members: Vec<(String, Field)> = Vec::new();
    let mut has_more = !reader.0.is_empty();
    while has_more {
        let name = reader.key()?;
        let field = if reader.eat('=') {
            reader.field()?
        } else {
            Field { item: Item::Boolean(true), parameters: reader.parameters()? }
        };
        members.retain(|(known, _)| *known != name);
        members.push((name, field));
        has_more = reader.next()?;
    }
    Some(members)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items() {
        let field = item(" require-corp;report-to=\"a\\\"b\" ").unwrap();
        assert_eq!(field.item.token(), Some("require-corp"));
        assert_eq!(field.parameter("report-to").and_then(Item::string), Some("a\"b"));
        for wrong in ["", "a, b", "a b", "\"a", "(a", "?2", "a;B=1"] {
            assert_eq!(item(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn lists() {
        let found = list("\"a, b\", c;d=1 ,(\"e\" f)").unwrap();
        assert_eq!(
            found.iter().map(|field| field.item.string()).collect::<Vec<_>>(),
            [Some("a, b"), None, None]
        );
        assert_eq!(found[1].item.token(), Some("c"));
        assert_eq!(list(""), Some(Vec::new()));
        for wrong in ["x y", "\"a\",", "\"a\" \"b\"", ","] {
            assert_eq!(list(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn dictionaries() {
        let found = dictionary("a=(self \"https://b.example\"), c=*, d, a=()").unwrap();
        let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["c", "d", "a"]);
        assert_eq!(found[2].1.item, Item::List(Vec::new()));
        assert_eq!(found[0].1.item.token(), Some("*"));
        assert_eq!(dictionary("a=1,"), None);
        assert_eq!(dictionary(""), Some(Vec::new()));
    }
}
