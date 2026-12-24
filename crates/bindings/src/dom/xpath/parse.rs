//! Reads expressions: <https://www.w3.org/TR/1999/REC-xpath-19991116/>

/// Why an expression cannot be read.
#[derive(Debug)]
pub struct Invalid;

/// How deep parentheses and predicates can be in each other.
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub enum Expr {
    Number(f64),
    Text(String),
    /// Operators of the same precedence, from left to right.
    Chain(Box<Expr>, Vec<(Operator, Expr)>),
    Negative(Box<Expr>),
    Call(Function, Vec<Expr>),
    /// From the root of the tree or the context node.
    Path {
        absolute: bool,
        steps: Vec<Step>,
    },
    /// From what another expression finds.
    From {
        start: Box<Expr>,
        predicates: Vec<Expr>,
        steps: Vec<Step>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Union,
}

#[derive(Debug)]
pub struct Step {
    pub axis: Axis,
    pub test: Test,
    pub predicates: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Itself,
}

#[derive(Debug)]
pub enum Test {
    /// `*`
    Any,
    /// `prefix:*`, with the index of the prefix.
    Space(usize),
    /// A name, with the index of its prefix.
    Name(Option<usize>, String),
    Node,
    Text,
    Comment,
    Instruction(Option<String>),
}

macro_rules! functions {
    ($($name:ident $text:literal $least:literal $most:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Function { $($name),* }

        /// A function by name, with how many arguments it takes.
        fn function(name: &str) -> Option<(Function, usize, usize)> {
            match name {
                $($text => Some((Function::$name, $least, $most)),)*
                _ => None,
            }
        }
    };
}

functions! {
    Last "last" 0 0,
    Position "position" 0 0,
    Count "count" 1 1,
    Id "id" 1 1,
    LocalName "local-name" 0 1,
    NamespaceUri "namespace-uri" 0 1,
    Name "name" 0 1,
    String "string" 0 1,
    Concat "concat" 2 9999,
    StartsWith "starts-with" 2 2,
    Contains "contains" 2 2,
    SubstringBefore "substring-before" 2 2,
    SubstringAfter "substring-after" 2 2,
    Substring "substring" 2 3,
    StringLength "string-length" 0 1,
    NormalizeSpace "normalize-space" 0 1,
    Translate "translate" 3 3,
    Boolean "boolean" 1 1,
    Not "not" 1 1,
    True "true" 0 0,
    False "false" 0 0,
    Lang "lang" 1 1,
    Number "number" 0 1,
    Sum "sum" 1 1,
    Floor "floor" 1 1,
    Ceiling "ceiling" 1 1,
    Round "round" 1 1,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Literal(String),
    /// A name with its prefix, where the name can be `*`.
    Name(Option<String>, String),
    Operator(Operator),
    /// `*` that is not an operator.
    Star,
    Slash,
    DoubleSlash,
    Dot,
    DoubleDot,
    At,
    DoubleColon,
    Comma,
    Open,
    Close,
    OpenSquare,
    CloseSquare,
}

/// <https://www.w3.org/TR/xml/#NT-NameStartChar>, without the colon.
fn starts_name(c: char) -> bool {
    matches!(c, 'A'..='Z' | 'a'..='z' | '_' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}'
        | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}'
        | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
        | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}

fn is_in_name(c: char) -> bool {
    starts_name(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

/// Takes the characters at the start for which `is_part` holds.
fn take<'a>(rest: &mut &'a str, is_part: impl Fn(char) -> bool) -> &'a str {
    let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
    let (taken, left) = rest.split_at(end);
    *rest = left;
    taken
}

/// Splits an expression: <https://www.w3.org/TR/1999/REC-xpath-19991116/#exprlex>
fn tokens(source: &str) -> Result<Vec<Token>, Invalid> {
    let mut out: Vec<Token> = Vec::new();
    let mut rest = source;
    loop {
        take(&mut rest, |c| matches!(c, ' ' | '\t' | '\r' | '\n'));
        let Some(first) = rest.chars().next() else { return Ok(out) };
        // After something complete, a name or `*` is an operator.
        let is_complete = out.last().is_some_and(|last| {
            !matches!(
                last,
                Token::At
                    | Token::DoubleColon
                    | Token::Open
                    | Token::OpenSquare
                    | Token::Comma
                    | Token::Slash
                    | Token::DoubleSlash
                    | Token::Operator(_)
            )
        });
        const SIGNS: &[(&str, Token)] = &[
            ("//", Token::DoubleSlash),
            ("/", Token::Slash),
            ("::", Token::DoubleColon),
            ("..", Token::DoubleDot),
            ("@", Token::At),
            (",", Token::Comma),
            ("(", Token::Open),
            (")", Token::Close),
            ("[", Token::OpenSquare),
            ("]", Token::CloseSquare),
            ("|", Token::Operator(Operator::Union)),
            ("+", Token::Operator(Operator::Add)),
            ("-", Token::Operator(Operator::Subtract)),
            ("!=", Token::Operator(Operator::NotEqual)),
            ("=", Token::Operator(Operator::Equal)),
            ("<=", Token::Operator(Operator::LessOrEqual)),
            ("<", Token::Operator(Operator::Less)),
            (">=", Token::Operator(Operator::GreaterOrEqual)),
            (">", Token::Operator(Operator::Greater)),
        ];
        if let Some((sign, token)) = SIGNS.iter().find(|(sign, _)| rest.starts_with(sign)) {
            rest = &rest[sign.len()..];
            out.push(token.clone());
        } else if first == '*' {
            rest = &rest[1..];
            out.push(if is_complete { Token::Operator(Operator::Multiply) } else { Token::Star });
        } else if first == '"' || first == '\'' {
            let (text, left) = rest[1..].split_once(first).ok_or(Invalid)?;
            rest = left;
            out.push(Token::Literal(text.to_owned()));
        } else if first.is_ascii_digit() || first == '.' {
            let start = rest;
            take(&mut rest, |c| c.is_ascii_digit());
            if let Some(left) = rest.strip_prefix('.') {
                rest = left;
                take(&mut rest, |c| c.is_ascii_digit());
            }
            let text = &start[..start.len() - rest.len()];
            out.push(if text == "." { Token::Dot } else { Token::Number(number(text)) });
        } else if starts_name(first) {
            let name = take(&mut rest, is_in_name);
            if is_complete {
                out.push(Token::Operator(match name {
                    "or" => Operator::Or,
                    "and" => Operator::And,
                    "mod" => Operator::Remainder,
                    "div" => Operator::Divide,
                    _ => return Err(Invalid),
                }));
                continue;
            }
            let after = rest.strip_prefix(':').filter(|after| !after.starts_with(':'));
            out.push(match after {
                Some(after) => {
                    rest = after;
                    let local = match rest.strip_prefix('*') {
                        Some(after) => {
                            rest = after;
                            "*"
                        }
                        None if rest.starts_with(starts_name) => take(&mut rest, is_in_name),
                        None => return Err(Invalid),
                    };
                    Token::Name(Some(name.to_owned()), local.to_owned())
                }
                None => Token::Name(None, name.to_owned()),
            });
        } else {
            return Err(Invalid);
        }
    }
}

/// The number that digits with at most one point say.
fn number(text: &str) -> f64 {
    text.parse().unwrap_or(f64::NAN)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    prefixes: Vec<String>,
}

/// The operators from weakest to strongest.
const LEVELS: [&[Operator]; 6] = [
    &[Operator::Or],
    &[Operator::And],
    &[Operator::Equal, Operator::NotEqual],
    &[Operator::Less, Operator::LessOrEqual, Operator::Greater, Operator::GreaterOrEqual],
    &[Operator::Add, Operator::Subtract],
    &[Operator::Multiply, Operator::Divide, Operator::Remainder],
];

/// Reads an expression. The prefixes in it are still to be looked up.
pub fn parse(source: &str) -> Result<(Expr, Vec<String>), Invalid> {
    let mut parser = Parser { tokens: tokens(source)?, at: 0, depth: 0, prefixes: Vec::new() };
    let expr = parser.expr()?;
    if parser.at < parser.tokens.len() { Err(Invalid) } else { Ok((expr, parser.prefixes)) }
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.peek().cloned();
        self.at += 1;
        token
    }

    fn eat(&mut self, token: &Token) -> bool {
        let is_next = self.peek() == Some(token);
        self.at += usize::from(is_next);
        is_next
    }

    fn expect(&mut self, token: &Token) -> Result<(), Invalid> {
        if self.eat(token) { Ok(()) } else { Err(Invalid) }
    }

    fn expr(&mut self) -> Result<Expr, Invalid> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Invalid);
        }
        let expr = self.level(0);
        self.depth -= 1;
        expr
    }

    fn level(&mut self, level: usize) -> Result<Expr, Invalid> {
        let Some(operators) = LEVELS.get(level) else { return self.unary() };
        let first = self.level(level + 1)?;
        let mut rest = Vec::new();
        while let Some(Token::Operator(operator)) = self.peek()
            && operators.contains(operator)
        {
            let operator = *operator;
            self.at += 1;
            rest.push((operator, self.level(level + 1)?));
        }
        Ok(if rest.is_empty() { first } else { Expr::Chain(first.into(), rest) })
    }

    fn unary(&mut self) -> Result<Expr, Invalid> {
        let mut signs = 0;
        while self.eat(&Token::Operator(Operator::Subtract)) {
            signs += 1;
        }
        let first = self.path()?;
        let mut rest = Vec::new();
        while self.eat(&Token::Operator(Operator::Union)) {
            rest.push((Operator::Union, self.path()?));
        }
        let mut expr = if rest.is_empty() { first } else { Expr::Chain(first.into(), rest) };
        // Two make a number of it too.
        for _ in 0..if signs > 0 { 2 - signs % 2 } else { 0 } {
            expr = Expr::Negative(expr.into());
        }
        Ok(expr)
    }

    fn path(&mut self) -> Result<Expr, Invalid> {
        if self.eat(&Token::Slash) {
            let steps = if self.starts_step() { self.steps(Vec::new())? } else { Vec::new() };
            return Ok(Expr::Path { absolute: true, steps });
        }
        if self.eat(&Token::DoubleSlash) {
            return Ok(Expr::Path { absolute: true, steps: self.steps(vec![anywhere()])? });
        }
        if self.starts_step() {
            return Ok(Expr::Path { absolute: false, steps: self.steps(Vec::new())? });
        }
        let start = self.primary()?;
        let predicates = self.predicates()?;
        let steps = if self.eat(&Token::Slash) {
            self.steps(Vec::new())?
        } else if self.eat(&Token::DoubleSlash) {
            self.steps(vec![anywhere()])?
        } else if predicates.is_empty() {
            return Ok(start);
        } else {
            Vec::new()
        };
        Ok(Expr::From { start: start.into(), predicates, steps })
    }

    fn primary(&mut self) -> Result<Expr, Invalid> {
        match self.next().ok_or(Invalid)? {
            Token::Number(number) => Ok(Expr::Number(number)),
            Token::Literal(text) => Ok(Expr::Text(text)),
            Token::Open => {
                let expr = self.expr()?;
                self.expect(&Token::Close)?;
                Ok(expr)
            }
            Token::Name(None, name) => {
                self.expect(&Token::Open)?;
                let mut arguments = Vec::new();
                if !self.eat(&Token::Close) {
                    arguments.push(self.expr()?);
                    while self.eat(&Token::Comma) {
                        arguments.push(self.expr()?);
                    }
                    self.expect(&Token::Close)?;
                }
                let (function, least, most) = function(&name).ok_or(Invalid)?;
                if !(least..=most).contains(&arguments.len()) {
                    return Err(Invalid);
                }
                Ok(Expr::Call(function, arguments))
            }
            _ => Err(Invalid),
        }
    }

    /// Whether a step comes next, rather than a function or a value.
    fn starts_step(&self) -> bool {
        match self.peek() {
            Some(Token::Name(None, name)) => {
                self.tokens.get(self.at + 1) != Some(&Token::Open)
                    || matches!(&**name, "node" | "text" | "comment" | "processing-instruction")
            }
            Some(Token::Name(..) | Token::Star | Token::At | Token::Dot | Token::DoubleDot) => true,
            _ => false,
        }
    }

    fn steps(&mut self, mut steps: Vec<Step>) -> Result<Vec<Step>, Invalid> {
        loop {
            steps.push(self.step()?);
            if self.eat(&Token::DoubleSlash) {
                steps.push(anywhere());
            } else if !self.eat(&Token::Slash) {
                return Ok(shortened(steps));
            }
        }
    }

    fn step(&mut self) -> Result<Step, Invalid> {
        for (token, axis) in [(Token::Dot, Axis::Itself), (Token::DoubleDot, Axis::Parent)] {
            if self.eat(&token) {
                return Ok(Step { axis, test: Test::Node, predicates: Vec::new() });
            }
        }
        let mut axis = Axis::Child;
        if self.eat(&Token::At) {
            axis = Axis::Attribute;
        } else if self.tokens.get(self.at + 1) == Some(&Token::DoubleColon) {
            let Some(Token::Name(None, name)) = self.next() else { return Err(Invalid) };
            self.at += 1;
            axis = match &*name {
                "ancestor" => Axis::Ancestor,
                "ancestor-or-self" => Axis::AncestorOrSelf,
                "attribute" => Axis::Attribute,
                "child" => Axis::Child,
                "descendant" => Axis::Descendant,
                "descendant-or-self" => Axis::DescendantOrSelf,
                "following" => Axis::Following,
                "following-sibling" => Axis::FollowingSibling,
                "namespace" => Axis::Namespace,
                "parent" => Axis::Parent,
                "preceding" => Axis::Preceding,
                "preceding-sibling" => Axis::PrecedingSibling,
                "self" => Axis::Itself,
                _ => return Err(Invalid),
            };
        }
        let test = self.test()?;
        Ok(Step { axis, test, predicates: self.predicates()? })
    }

    fn test(&mut self) -> Result<Test, Invalid> {
        let (prefix, name) = match self.next().ok_or(Invalid)? {
            Token::Star => return Ok(Test::Any),
            Token::Name(prefix, name) => (prefix, name),
            _ => return Err(Invalid),
        };
        if prefix.is_none() && self.eat(&Token::Open) {
            let test = match &*name {
                "node" => Test::Node,
                "text" => Test::Text,
                "comment" => Test::Comment,
                "processing-instruction" => {
                    let target = match self.peek() {
                        Some(Token::Literal(target)) => Some(target.clone()),
                        _ => None,
                    };
                    self.at += usize::from(target.is_some());
                    Test::Instruction(target)
                }
                _ => return Err(Invalid),
            };
            self.expect(&Token::Close)?;
            return Ok(test);
        }
        let prefix = prefix.map(|prefix| {
            self.prefixes.push(prefix);
            self.prefixes.len() - 1
        });
        Ok(match prefix {
            Some(prefix) if name == "*" => Test::Space(prefix),
            prefix => Test::Name(prefix, name),
        })
    }

    fn predicates(&mut self) -> Result<Vec<Expr>, Invalid> {
        let mut predicates = Vec::new();
        while self.eat(&Token::OpenSquare) {
            predicates.push(self.expr()?);
            self.expect(&Token::CloseSquare)?;
        }
        Ok(predicates)
    }
}

/// The step that `//` stands for.
fn anywhere() -> Step {
    Step { axis: Axis::DescendantOrSelf, test: Test::Node, predicates: Vec::new() }
}

/// Makes one step of `//name`, which is by far the most common start. That finds
/// the same unless a predicate counts among siblings.
fn shortened(steps: Vec<Step>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::with_capacity(steps.len());
    for mut step in steps {
        let is_anywhere = out.last().is_some_and(|last| {
            last.axis == Axis::DescendantOrSelf
                && matches!(last.test, Test::Node)
                && last.predicates.is_empty()
        });
        if is_anywhere && step.axis == Axis::Child && !step.predicates.iter().any(counts) {
            out.pop();
            step.axis = Axis::Descendant;
        }
        out.push(step);
    }
    out
}

/// Whether a predicate can depend on the position of a node.
fn counts(predicate: &Expr) -> bool {
    fn asks(expr: &Expr) -> bool {
        match expr {
            Expr::Number(_) | Expr::Text(_) | Expr::Path { .. } => false,
            Expr::Chain(first, rest) => asks(first) || rest.iter().any(|(_, expr)| asks(expr)),
            Expr::Negative(expr) => asks(expr),
            Expr::Call(Function::Last | Function::Position, _) => true,
            Expr::Call(_, arguments) => arguments.iter().any(asks),
            Expr::From { start, .. } => asks(start),
        }
    }
    let is_number = match predicate {
        Expr::Number(_) | Expr::Negative(_) => true,
        Expr::Chain(_, rest) => matches!(
            rest[0].0,
            Operator::Add | Operator::Subtract | Operator::Multiply | Operator::Divide | Operator::Remainder
        ),
        Expr::Call(function, _) => matches!(
            function,
            Function::Last
                | Function::Position
                | Function::Count
                | Function::StringLength
                | Function::Number
                | Function::Sum
                | Function::Floor
                | Function::Ceiling
                | Function::Round
        ),
        _ => false,
    };
    is_number || asks(predicate)
}
