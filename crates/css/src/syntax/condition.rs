//! The boolean grammar that conditional rules share:
//! <https://drafts.csswg.org/mediaqueries/#typedef-media-condition>

use super::{Cursor, Token};

const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub enum Condition<T> {
    Test(T),
    Not(Box<Condition<T>>),
    All(Vec<Condition<T>>),
    Any(Vec<Condition<T>>),
    /// Something not supported, which is neither true nor false.
    Unknown,
}

impl<T> Condition<T> {
    pub fn evaluate(&self, test: &impl Fn(&T) -> bool) -> Option<bool> {
        self.decide(&|value| Some(test(value)))
    }

    /// The same for tests that may have no answer.
    pub fn decide(&self, test: &dyn Fn(&T) -> Option<bool>) -> Option<bool> {
        // `decisive` settles the result whatever else is unknown.
        let combine = |list: &[Self], decisive: bool| {
            let mut unknown = false;
            for condition in list {
                match condition.decide(test) {
                    Some(value) if value == decisive => return Some(decisive),
                    Some(_) => {}
                    None => unknown = true,
                }
            }
            (!unknown).then_some(!decisive)
        };
        match self {
            Self::Test(value) => test(value),
            Self::Not(inner) => inner.decide(test).map(|value| !value),
            Self::All(list) => combine(list, false),
            Self::Any(list) => combine(list, true),
            Self::Unknown => None,
        }
    }

    /// Whether something here has no meaning.
    pub fn has_unknown(&self, is_unknown: &dyn Fn(&T) -> bool) -> bool {
        match self {
            Self::Test(value) => is_unknown(value),
            Self::Not(inner) => inner.has_unknown(is_unknown),
            Self::All(list) | Self::Any(list) => list.iter().any(|inner| inner.has_unknown(is_unknown)),
            Self::Unknown => true,
        }
    }

    /// Whether something is true for every test.
    pub fn all(&self, is_so: &dyn Fn(&T) -> bool) -> bool {
        match self {
            Self::Test(value) => is_so(value),
            Self::Not(inner) => inner.all(is_so),
            Self::All(list) | Self::Any(list) => list.iter().all(|inner| inner.all(is_so)),
            Self::Unknown => true,
        }
    }

    /// Reads `not a`, `a and b` or `a or b`. `test` gets what is in the
    /// parentheses, or a function with its name. `None` if this is not a
    /// condition at all.
    pub fn parse(cursor: Cursor, test: &dyn Fn(Option<&str>, Cursor) -> Option<T>) -> Option<Self> {
        parse(cursor, test, 0)
    }
}

type Test<'a, T> = &'a dyn Fn(Option<&str>, Cursor) -> Option<T>;

fn parse<T>(mut cursor: Cursor, test: Test<T>, depth: usize) -> Option<Condition<T>> {
    cursor.skip_whitespace();
    if depth > MAX_DEPTH {
        return None;
    }
    if eat_word(&mut cursor, "not") {
        let inner = operand(&mut cursor, test, depth)?;
        return cursor.is_empty().then(|| Condition::Not(Box::new(inner)));
    }
    let mut list = vec![operand(&mut cursor, test, depth)?];
    let any = matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("or"));
    while !cursor.is_empty() {
        if !eat_word(&mut cursor, if any { "or" } else { "and" }) {
            return None;
        }
        list.push(operand(&mut cursor, test, depth)?);
    }
    Some(match list.len() {
        1 => list.pop()?,
        _ if any => Condition::Any(list),
        _ => Condition::All(list),
    })
}

fn operand<T>(cursor: &mut Cursor, test: Test<T>, depth: usize) -> Option<Condition<T>> {
    let name = match cursor.next()? {
        Token::OpenParen => None,
        Token::Function(name) => Some(name.as_str()),
        _ => return None,
    };
    let body = cursor.block(&Token::CloseParen);
    cursor.skip_whitespace();
    if name.is_none() {
        let mut inner = body;
        inner.skip_whitespace();
        let nested = matches!(inner.peek(), Some(Token::OpenParen | Token::Function(_)))
            || matches!(inner.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("not"));
        if nested && let Some(condition) = parse(inner, test, depth + 1) {
            return Some(condition);
        }
    }
    Some(test(name, body).map_or(Condition::Unknown, Condition::Test))
}

pub fn eat_word(cursor: &mut Cursor, word: &str) -> bool {
    let found = matches!(cursor.peek(), Some(Token::Ident(w)) if w.eq_ignore_ascii_case(word));
    if found {
        cursor.next();
        cursor.skip_whitespace();
    }
    found
}
