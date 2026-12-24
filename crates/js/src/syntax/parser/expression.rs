use super::function::Header;
use super::*;

/// Binding strength of binary operators; higher binds tighter.
fn precedence(kind: T) -> Option<(u8, Operator)> {
    use BinaryOp::*;
    let binary = |p, op| Some((p, Operator::Binary(op)));
    match kind {
        T::Question2 => Some((1, Operator::Logical(LogicalOp::Coalesce))),
        T::OrOr => Some((2, Operator::Logical(LogicalOp::Or))),
        T::AndAnd => Some((3, Operator::Logical(LogicalOp::And))),
        T::Or => binary(4, BitOr),
        T::Caret => binary(5, BitXor),
        T::And => binary(6, BitAnd),
        T::EqEq => binary(7, Eq),
        T::NotEq => binary(7, Ne),
        T::EqEqEq => binary(7, StrictEq),
        T::NotEqEq => binary(7, StrictNe),
        T::Lt => binary(8, Lt),
        T::Le => binary(8, Le),
        T::Gt => binary(8, Gt),
        T::Ge => binary(8, Ge),
        T::Word(Name::IN) => binary(8, In),
        T::Word(Name::INSTANCEOF) => binary(8, InstanceOf),
        T::Shl => binary(9, Shl),
        T::Shr => binary(9, Shr),
        T::UShr => binary(9, UShr),
        T::Plus => binary(10, Add),
        T::Minus => binary(10, Sub),
        T::Star => binary(11, Mul),
        T::Slash => binary(11, Div),
        T::Percent => binary(11, Rem),
        T::StarStar => binary(12, Exp),
        _ => None,
    }
}

const RELATIONAL: u8 = 8;
const EXPONENT: u8 = 12;

#[derive(Clone, Copy, PartialEq)]
enum Operator {
    Binary(BinaryOp),
    Logical(LogicalOp),
}

fn assign_op(kind: T) -> Option<AssignOp> {
    use BinaryOp::*;
    Some(match kind {
        T::Eq => AssignOp::Assign,
        T::PlusEq => AssignOp::Binary(Add),
        T::MinusEq => AssignOp::Binary(Sub),
        T::StarEq => AssignOp::Binary(Mul),
        T::SlashEq => AssignOp::Binary(Div),
        T::PercentEq => AssignOp::Binary(Rem),
        T::StarStarEq => AssignOp::Binary(Exp),
        T::ShlEq => AssignOp::Binary(Shl),
        T::ShrEq => AssignOp::Binary(Shr),
        T::UShrEq => AssignOp::Binary(UShr),
        T::AndEq => AssignOp::Binary(BitAnd),
        T::OrEq => AssignOp::Binary(BitOr),
        T::CaretEq => AssignOp::Binary(BitXor),
        T::AndAndEq => AssignOp::Logical(LogicalOp::And),
        T::OrOrEq => AssignOp::Logical(LogicalOp::Or),
        T::Question2Eq => AssignOp::Logical(LogicalOp::Coalesce),
        _ => return None,
    })
}

const COVER_INITIALIZER: &str = "Invalid shorthand property initializer";
const COVER_PROTO: &str = "Duplicate __proto__ fields are not allowed in object literals";

impl Parser<'_> {
    /// Runs `parse` with `in` allowed as an operator.
    pub(super) fn with_in<R>(&mut self, parse: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        let saved = std::mem::replace(&mut self.no_in, false);
        let result = parse(self);
        self.no_in = saved;
        result
    }

    /// `Expression`, including the comma operator.
    pub(super) fn expression(&mut self) -> Result<ExprId> {
        let at = self.token.start;
        let first = self.assignment()?;
        if !self.at(T::Comma) {
            return Ok(first);
        }
        let mut list = vec![first];
        while self.eat(T::Comma)? {
            list.push(self.assignment()?);
        }
        Ok(self.expr(Expr::Sequence(list), at))
    }

    /// `AssignmentExpression`
    pub(super) fn assignment(&mut self) -> Result<ExprId> {
        let saved = self.cover_error.take();
        let expr = self.assignment_or_cover()?;
        if let Some((at, message)) = self.cover_error {
            return self.error(at, message);
        }
        self.cover_error = saved;
        Ok(expr)
    }

    /// Like `assignment`, but leaves `cover_error` for the caller to resolve.
    pub(super) fn assignment_or_cover(&mut self) -> Result<ExprId> {
        self.check_depth()?;
        if self.pending.is_none()
            && let start = self.token.start
            && let Some(id) = self.skip_function(true)?
        {
            return Ok(self.expr(Expr::Function(id), start));
        }
        let outer = self.cover_error.take();
        let start = self.token.start;
        let before = self.counts();
        if let T::Word(name) = self.token.kind {
            let escaped = self.token.escaped;
            if name == Name::YIELD && self.state.is_generator {
                let expr = self.yield_expression()?;
                self.cover_error = self.cover_error.or(outer);
                return Ok(expr);
            }
            let mut arrow_word = None;
            if name == Name::ASYNC && !escaped {
                let next = self.peek()?;
                if let T::Word(param) = next.kind
                    && !next.newline_before
                    && param != Name::FUNCTION
                    && !matches!(param, Name::IN | Name::INSTANCEOF | Name::OF)
                {
                    self.advance()?;
                    arrow_word = Some(true);
                } else if matches!(next.kind, T::Word(Name::OF)) && !next.newline_before {
                    // `async of => ...`, but not `for (async of ...)`.
                    let resume = self.token;
                    self.advance()?;
                    if self.peek()?.kind == T::Arrow {
                        arrow_word = Some(true);
                    } else {
                        self.lexer.seek(resume.end);
                        self.token = resume;
                    }
                } else if next.kind == T::LParen && !next.newline_before {
                    self.advance()?;
                    let expr = self.async_call_or_arrow(start, before)?;
                    if let Some(expr) = expr {
                        self.cover_error = self.cover_error.or(outer);
                        return Ok(expr);
                    }
                }
            }
            if arrow_word.is_none() && self.pending.is_none() && self.lexer.at_arrow()? {
                arrow_word = Some(false);
            }
            if let Some(is_async) = arrow_word {
                let at = self.token.start;
                if is_async && self.at(T::Word(Name::AWAIT)) {
                    return self.unexpected();
                }
                let name = self.binding_identifier()?;
                if !self.at(T::Arrow) {
                    return self.unexpected();
                }
                let target = self.ast.add_pattern(Pattern::Binding(name), at);
                let params = vec![PatternElement { target, default: None }];
                let expr = self.arrow_rest(start, before, is_async, params, None)?;
                self.cover_error = outer;
                return Ok(expr);
            }
        } else if self.at(T::LParen) && self.pending.is_none() {
            let (expr, is_arrow) = self.parenthesized(true)?;
            if is_arrow {
                self.cover_error = self.cover_error.or(outer);
                return Ok(expr);
            }
            self.pending = Some(expr);
        }

        let left = self.conditional()?;
        let Some(op) = assign_op(self.token.kind) else {
            self.cover_error = self.cover_error.or(outer);
            return Ok(left);
        };
        let target = if op == AssignOp::Assign && matches!(self.ast[left], Expr::Array(_) | Expr::Object(_)) {
            self.cover_error = None;
            self.to_pattern(left, false)?
        } else {
            let at = self.ast.expr_at(left);
            let target = match op {
                AssignOp::Logical(_) => self.simple_target(left)?,
                _ => self.simple_target_or_call(left)?,
            };
            self.ast.add_pattern(Pattern::Target(target), at)
        };
        // A parenthesized name does not name the function assigned to it.
        let parenthesized = matches!(self.ast[left], Expr::Paren(_));
        self.advance()?;
        let mut value = self.assignment()?;
        if parenthesized && self.ast.is_anonymous_function(value) {
            value = self.expr(Expr::Sequence(vec![value]), start);
        }
        self.cover_error = self.cover_error.or(outer);
        Ok(self.expr(Expr::Assign { op, target, value }, start))
    }

    /// Whether the current token can directly follow a pattern-like literal.
    fn at_cover_end(&self) -> bool {
        matches!(
            self.token.kind,
            T::Comma
                | T::RParen
                | T::RBracket
                | T::RBrace
                | T::Eq
                | T::End
                | T::Word(Name::OF)
                | T::Word(Name::IN)
        )
    }

    fn yield_expression(&mut self) -> Result<ExprId> {
        let token = self.advance()?;
        if token.escaped {
            return self.error(token.start, "Keyword must not contain escaped characters");
        }
        self.last_suspension = Some(token.start);
        let mut delegate = false;
        let mut argument = None;
        if !self.token.newline_before {
            delegate = self.eat(T::Star)?;
            let ends = matches!(
                self.token.kind,
                T::RParen
                    | T::RBracket
                    | T::RBrace
                    | T::Comma
                    | T::Semicolon
                    | T::Colon
                    | T::End
                    | T::Word(Name::IN)
            );
            if delegate || !ends {
                argument = Some(self.assignment()?);
            }
        }
        self.last_suspension = Some(token.start);
        Ok(self.expr(Expr::Yield { argument, delegate }, token.start))
    }

    /// `( ... )`, either grouping an expression or holding arrow parameters.
    /// Returns whether it was an arrow function.
    fn parenthesized(&mut self, allow_arrow: bool) -> Result<(ExprId, bool)> {
        let start = self.token.start;
        let before = self.counts();
        let suspension = self.last_suspension.take();
        let outer = self.cover_error.take();
        let no_in = std::mem::replace(&mut self.no_in, false);
        self.expect(T::LParen)?;
        let mut list = Vec::new();
        let mut rest = None;
        let mut only_params = self.at(T::RParen);
        while !self.at(T::RParen) {
            if self.eat(T::Ellipsis)? {
                rest = Some(self.binding_pattern()?);
                only_params = true;
                break;
            }
            list.push(self.assignment_or_cover()?);
            if !self.at(T::RParen) {
                self.expect(T::Comma)?;
                only_params = self.at(T::RParen);
            }
        }
        self.expect(T::RParen)?;
        self.no_in = no_in;
        if allow_arrow && self.at(T::Arrow) && !self.token.newline_before {
            if self.last_suspension.is_some() {
                return self.error(start, "Yield or await expression not allowed in formal parameters");
            }
            self.cover_error = outer;
            let mut params = Vec::with_capacity(list.len());
            for expr in list {
                params.push(self.to_param(expr)?);
            }
            let arrow = self.arrow_rest(start, before, false, params, rest)?;
            self.last_suspension = suspension;
            return Ok((arrow, true));
        }
        if only_params {
            return self.unexpected();
        }
        if let Some((at, message)) = self.cover_error {
            return self.error(at, message);
        }
        self.cover_error = outer;
        self.last_suspension = self.last_suspension.or(suspension);
        let inner = if list.len() == 1 { list[0] } else { self.expr(Expr::Sequence(list), start) };
        Ok((self.expr(Expr::Paren(inner), start), false))
    }

    fn to_param(&mut self, expr: ExprId) -> Result<PatternElement> {
        if let Expr::Assign { op: AssignOp::Assign, .. } = self.ast[expr] {
            // Reuse the element conversion through a one-element array.
            let at = self.ast.expr_at(expr);
            let list = self.expr(Expr::Array(vec![Element::Expr(expr)]), at);
            let pattern = self.to_pattern(list, true)?;
            if let Pattern::Array { items, .. } = &self.ast[pattern]
                && let Some(Some(item)) = items.first()
            {
                return Ok(*item);
            }
        }
        Ok(PatternElement { target: self.to_pattern(expr, true)?, default: None })
    }

    /// After `async` with `(` next. `None` leaves the call as the pending operand.
    fn async_call_or_arrow(&mut self, start: u32, before: Counts) -> Result<Option<ExprId>> {
        let suspension = self.last_suspension.take();
        let await_name = self.await_name.take();
        let arguments = self.arguments_or_cover()?;
        if self.at(T::Arrow) && !self.token.newline_before {
            if self.last_suspension.is_some() {
                return self.error(start, "Yield or await expression not allowed in formal parameters");
            }
            if let Some(at) = self.await_name.get() {
                return self.error(at, "Unexpected reserved word 'await'");
            }
            self.cover_error = None;
            let mut params = Vec::with_capacity(arguments.len());
            let mut rest = None;
            let count = arguments.len();
            for (index, argument) in arguments.into_iter().enumerate() {
                match argument {
                    Element::Expr(e) => params.push(self.to_param(e)?),
                    Element::Spread(e) if index + 1 == count && !self.trailing_comma => {
                        rest = Some(self.to_pattern(e, true)?);
                    }
                    _ => return self.error(start, "Rest parameter must be last formal parameter"),
                }
            }
            let mut names = Vec::new();
            params.iter().for_each(|p| self.bound_names(p.target, &mut names));
            if let Some((_, at)) = names.iter().find(|(n, _)| *n == Name::AWAIT) {
                return self.error(*at, "Unexpected reserved word 'await'");
            }
            let arrow = self.arrow_rest(start, before, true, params, rest)?;
            self.last_suspension = suspension;
            return Ok(Some(arrow));
        }
        if let Some((at, message)) = self.cover_error {
            return self.error(at, message);
        }
        self.await_name.set(self.await_name.get().or(await_name));
        self.last_suspension = self.last_suspension.or(suspension);
        let callee = self.expr(Expr::Ident(Name::ASYNC), start);
        self.pending = Some(self.expr(Expr::Call { callee, arguments, optional: false }, start));
        Ok(None)
    }

    fn conditional(&mut self) -> Result<ExprId> {
        let at = self.token.start;
        let test = self.binary(0)?;
        if !self.at(T::Question) {
            return Ok(test);
        }
        self.advance()?;
        let yes = self.with_in(Self::assignment)?;
        self.expect(T::Colon)?;
        let no = self.assignment()?;
        Ok(self.expr(Expr::Conditional(test, yes, no), at))
    }

    fn binary(&mut self, minimum: u8) -> Result<ExprId> {
        self.check_depth()?;
        let at = self.token.start;
        let mut left = if let (T::PrivateName(name), None) = (self.token.kind, self.pending) {
            self.advance()?;
            if !self.at_word(Name::IN) || self.no_in || minimum > RELATIONAL {
                return self.unexpected();
            }
            self.advance()?;
            self.use_private_name(name, at)?;
            let right = self.binary(RELATIONAL + 1)?;
            self.expr(Expr::PrivateIn(name, right), at)
        } else {
            self.unary()?
        };
        while let Some((power, operator)) = precedence(self.token.kind) {
            let excluded = self.token.escaped || (self.no_in && self.at(T::Word(Name::IN)));
            if power < minimum || excluded {
                break;
            }
            let operator_at = self.token.start;
            if power == EXPONENT && matches!(self.ast[left], Expr::Unary(..) | Expr::Await(_)) {
                return self.error(operator_at, "Unary operator used immediately before exponentiation");
            }
            self.advance()?;
            // `**` associates to the right.
            let right = self.binary(if power == EXPONENT { power } else { power + 1 })?;
            left = match operator {
                Operator::Binary(op) => self.expr(Expr::Binary(op, left, right), operator_at),
                Operator::Logical(op) => {
                    // `??` cannot be mixed with `||` or `&&` without parentheses.
                    let mixes = |other: ExprId| match self.ast[other] {
                        Expr::Logical(inner, ..) => {
                            (inner == LogicalOp::Coalesce) != (op == LogicalOp::Coalesce)
                        }
                        _ => false,
                    };
                    if mixes(left) || mixes(right) {
                        return self
                            .error(operator_at, "Cannot mix '??' with '||' or '&&' without parentheses");
                    }
                    self.expr(Expr::Logical(op, left, right), operator_at)
                }
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<ExprId> {
        if self.pending.is_some() {
            return self.postfix();
        }
        let token = self.token;
        let op = match token.kind {
            T::Bang => UnaryOp::Not,
            T::Tilde => UnaryOp::BitNot,
            T::Plus => UnaryOp::Plus,
            T::Minus => UnaryOp::Minus,
            T::Word(Name::TYPEOF) if !token.escaped => UnaryOp::Typeof,
            T::Word(Name::VOID) if !token.escaped => UnaryOp::Void,
            T::Word(Name::DELETE) if !token.escaped => UnaryOp::Delete,
            T::PlusPlus | T::MinusMinus => {
                self.advance()?;
                self.check_depth()?;
                let operand = self.unary()?;
                let target = self.simple_target_or_call(operand)?;
                let increment = token.kind == T::PlusPlus;
                return Ok(self.expr(Expr::Update { target, increment, prefix: true }, token.start));
            }
            T::Word(Name::AWAIT) if self.state.is_async => return self.await_expression(),
            _ => return self.postfix(),
        };
        self.advance()?;
        self.check_depth()?;
        let operand = self.unary()?;
        if op == UnaryOp::Delete {
            let inner = self.ast.unparenthesized(operand);
            if self.state.strict && matches!(self.ast[inner], Expr::Ident(_)) {
                return self.error(token.start, "Delete of an unqualified identifier in strict mode");
            }
            let last = match self.ast[inner] {
                Expr::OptionalChain(e) => e,
                _ => inner,
            };
            if matches!(self.ast[last], Expr::PrivateMember { .. }) {
                return self.error(token.start, "Private fields can not be deleted");
            }
        }
        Ok(self.expr(Expr::Unary(op, operand), token.start))
    }

    fn await_expression(&mut self) -> Result<ExprId> {
        let token = self.advance()?;
        if token.escaped {
            return self.error(token.start, "Keyword must not contain escaped characters");
        }
        self.check_depth()?;
        self.last_suspension = Some(token.start);
        if self.state.id == FunctionId(0) {
            self.ast.module.has_top_level_await = true;
        }
        let operand = self.unary()?;
        self.last_suspension = Some(token.start);
        Ok(self.expr(Expr::Await(operand), token.start))
    }

    fn postfix(&mut self) -> Result<ExprId> {
        let start = self.token.start;
        let operand = self.left_hand_side()?;
        let increment = match self.token.kind {
            T::PlusPlus => true,
            T::MinusMinus => false,
            _ => return Ok(operand),
        };
        if self.token.newline_before {
            return Ok(operand);
        }
        let target = self.simple_target_or_call(operand)?;
        self.advance()?;
        Ok(self.expr(Expr::Update { target, increment, prefix: false }, start))
    }

    pub(super) fn left_hand_side(&mut self) -> Result<ExprId> {
        let had_cover_error = self.cover_error.is_some();
        let base = self.primary()?;
        // `{ a = 1 }.b` can no longer become a pattern.
        if let Some((at, message)) = self.cover_error
            && !had_cover_error
            && !self.at_cover_end()
        {
            return self.error(at, message);
        }
        self.member_tail(base, true)
    }

    /// Property accesses, calls and tagged templates after `base`.
    pub(super) fn member_tail(&mut self, mut base: ExprId, calls: bool) -> Result<ExprId> {
        let mut in_chain = false;
        loop {
            let at = self.token.start;
            let mut optional = false;
            if self.at(T::QuestionDot) {
                if !calls {
                    return self.error(at, "Invalid optional chain from new expression");
                }
                self.advance()?;
                optional = true;
                in_chain = true;
            }
            base = match self.token.kind {
                T::Dot => {
                    self.advance()?;
                    self.member_name(base, false)?
                }
                T::Word(_) | T::PrivateName(_) if optional => self.member_name(base, true)?,
                T::LBracket => {
                    self.advance()?;
                    let index = self.with_in(Self::expression)?;
                    self.expect(T::RBracket)?;
                    self.expr(Expr::Index { object: base, index, optional }, at)
                }
                T::LParen if calls => {
                    let arguments = self.arguments()?;
                    let at = self.ast.expr_at(base);
                    self.expr(Expr::Call { callee: base, arguments, optional }, at)
                }
                T::Template { .. } => {
                    if in_chain {
                        return self.error(at, "Invalid tagged template on optional chain");
                    }
                    let parts = self.template_parts(true)?;
                    self.expr(Expr::TaggedTemplate(base, parts), at)
                }
                _ if optional => return self.unexpected(),
                _ => break,
            };
        }
        if in_chain {
            let at = self.ast.expr_at(base);
            base = self.expr(Expr::OptionalChain(base), at);
        }
        Ok(base)
    }

    fn member_name(&mut self, object: ExprId, optional: bool) -> Result<ExprId> {
        let token = self.advance()?;
        match token.kind {
            T::Word(name) => Ok(self.expr(Expr::Member { object, name, optional }, token.start)),
            T::PrivateName(name) => {
                self.use_private_name(name, token.start)?;
                Ok(self.expr(Expr::PrivateMember { object, name, optional }, token.start))
            }
            _ => self.unexpected_token(token),
        }
    }

    pub(super) fn arguments(&mut self) -> Result<Vec<Element>> {
        let saved = self.cover_error.take();
        let arguments = self.arguments_or_cover()?;
        if let Some((at, message)) = self.cover_error {
            return self.error(at, message);
        }
        self.cover_error = saved;
        Ok(arguments)
    }

    fn arguments_or_cover(&mut self) -> Result<Vec<Element>> {
        self.expect(T::LParen)?;
        let mut arguments = Vec::new();
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut trailing_comma = false;
        while !self.at(T::RParen) {
            let spread = self.eat(T::Ellipsis)?;
            let value = self.assignment_or_cover()?;
            arguments.push(if spread { Element::Spread(value) } else { Element::Expr(value) });
            trailing_comma = false;
            if !self.at(T::RParen) {
                self.expect(T::Comma)?;
                trailing_comma = true;
            }
        }
        self.expect(T::RParen)?;
        self.trailing_comma = trailing_comma;
        self.no_in = no_in;
        Ok(arguments)
    }

    fn primary(&mut self) -> Result<ExprId> {
        if let Some(expr) = self.pending.take() {
            return Ok(expr);
        }
        let token = self.token;
        let at = token.start;
        let literal = match token.kind {
            T::Number(value) => {
                self.check_octal(token)?;
                Expr::Number(value)
            }
            T::String(value) => {
                self.check_octal(token)?;
                Expr::String(value)
            }
            T::BigInt(digits) => Expr::BigInt(digits),
            T::Word(name) => return self.word_expression(name),
            T::LParen => return Ok(self.parenthesized(false)?.0),
            T::LBracket => return self.array_literal(),
            T::At => {
                let class = self.class(false)?;
                return Ok(self.expr(Expr::Class(class), at));
            }
            T::LBrace => return self.object_literal(),
            T::Template { .. } => {
                let parts = self.template_parts(false)?;
                return Ok(self.expr(Expr::Template(parts), at));
            }
            T::Slash | T::SlashEq => {
                self.token = self.lexer.regex(at)?;
                let T::Regex { pattern, flags } = self.token.kind else { return self.unexpected() };
                let names = &self.lexer.names;
                if self.again.is_none()
                    && let Err(message) =
                        crate::regexp::validate(names.get(pattern), names.get(flags), self.options.stack)
                {
                    return self.error(at, format!("Invalid regular expression: {message}"));
                }
                Expr::Regex { pattern, flags }
            }
            _ => return self.unexpected(),
        };
        self.advance()?;
        Ok(self.expr(literal, at))
    }

    fn check_octal(&self, token: Token) -> Result<()> {
        if token.octal && self.state.strict {
            return self.error(token.start, "Octal literals are not allowed in strict mode");
        }
        Ok(())
    }

    fn word_expression(&mut self, name: Name) -> Result<ExprId> {
        let token = self.token;
        let at = token.start;
        if !token.escaped {
            let literal = match name {
                Name::THIS => Some(Expr::This),
                Name::NULL => Some(Expr::Null),
                Name::TRUE => Some(Expr::Bool(true)),
                Name::FALSE => Some(Expr::Bool(false)),
                _ => None,
            };
            if let Some(literal) = literal {
                self.advance()?;
                return Ok(self.expr(literal, at));
            }
            match name {
                Name::FUNCTION => return self.function_expression(at, false),
                Name::CLASS => {
                    let class = self.class(false)?;
                    return Ok(self.expr(Expr::Class(class), at));
                }
                Name::NEW => return self.new_expression(),
                Name::SUPER => return self.super_expression(),
                Name::IMPORT => return self.import_expression(),
                Name::ASYNC => {
                    let next = self.peek()?;
                    if next.kind == T::Word(Name::FUNCTION) && !next.newline_before && !next.escaped {
                        self.advance()?;
                        return self.function_expression(at, true);
                    }
                }
                _ => {}
            }
        }
        self.check_reference(name, at)?;
        self.advance()?;
        Ok(self.expr(Expr::Ident(name), at))
    }

    /// The decorators of a class or of a member.
    pub(super) fn decorators(&mut self) -> Result<Vec<ExprId>> {
        let mut decorators = Vec::new();
        while self.eat(T::At)? {
            let at = self.token.start;
            if self.eat(T::LParen)? {
                let saved = self.cover_error.take();
                decorators.push(self.with_in(Self::expression)?);
                if let Some((at, message)) = self.cover_error.take() {
                    return self.error(at, message);
                }
                self.cover_error = saved;
                self.expect(T::RParen)?;
                continue;
            }
            let T::Word(name) = self.token.kind else { return self.unexpected() };
            self.check_reference(name, at)?;
            self.advance()?;
            let mut decorator = self.expr(Expr::Ident(name), at);
            while self.eat(T::Dot)? {
                decorator = self.member_name(decorator, false)?;
            }
            if self.at(T::LParen) {
                let arguments = self.arguments()?;
                decorator = self.expr(Expr::Call { callee: decorator, arguments, optional: false }, at);
            }
            decorators.push(decorator);
        }
        Ok(decorators)
    }

    fn new_expression(&mut self) -> Result<ExprId> {
        self.check_depth()?;
        let start = self.advance()?.start;
        if self.eat(T::Dot)? {
            if !self.at_word(Name::TARGET) {
                return self.unexpected();
            }
            if !self.state.new_target {
                return self.error(start, "new.target expression is not allowed here");
            }
            self.advance()?;
            return Ok(self.expr(Expr::NewTarget, start));
        }
        let callee = if self.at_word(Name::NEW) {
            let inner = self.new_expression()?;
            self.member_tail(inner, false)?
        } else {
            if self.at_word(Name::IMPORT) && self.peek()?.kind != T::Dot {
                return self.error(start, "Cannot use new with import");
            }
            let at = self.token.start;
            let base = self.primary()?;
            if let Some((at, message)) = self.cover_error.take() {
                return self.error(at, message);
            }
            if matches!(self.ast[base], Expr::ImportCall { .. }) {
                return self.error(at, "Cannot use new with import");
            }
            self.member_tail(base, false)?
        };
        let arguments = if self.at(T::LParen) { self.arguments()? } else { Vec::new() };
        Ok(self.expr(Expr::New { callee, arguments }, start))
    }

    fn super_expression(&mut self) -> Result<ExprId> {
        let start = self.advance()?.start;
        match self.token.kind {
            T::LParen if self.state.super_call => {
                let arguments = self.arguments()?;
                Ok(self.expr(Expr::SuperCall(arguments), start))
            }
            T::Dot if self.state.super_property => {
                self.advance()?;
                let token = self.advance()?;
                let T::Word(name) = token.kind else {
                    return self.error(token.start, "Unexpected private field");
                };
                Ok(self.expr(Expr::SuperMember(name), token.start))
            }
            T::LBracket if self.state.super_property => {
                self.advance()?;
                let index = self.with_in(Self::expression)?;
                self.expect(T::RBracket)?;
                Ok(self.expr(Expr::SuperIndex(index), start))
            }
            _ => self.error(start, "'super' keyword unexpected here"),
        }
    }

    fn import_expression(&mut self) -> Result<ExprId> {
        let start = self.advance()?.start;
        let mut phase = Phase::Evaluation;
        if self.eat(T::Dot)? {
            if self.eat_word(Name::DEFER)? {
                phase = Phase::Defer;
            } else if self.eat_word(Name::SOURCE)? {
                phase = Phase::Source;
            } else if !self.at_word(Name::META) || !self.is_module {
                return self.error(start, "Cannot use 'import.meta' outside a module");
            } else {
                self.advance()?;
                return Ok(self.expr(Expr::ImportMeta, start));
            }
        }
        self.expect(T::LParen)?;
        let (specifier, options) = self.with_in(|p| {
            let specifier = p.assignment()?;
            let mut options = None;
            if p.eat(T::Comma)? && !p.at(T::RParen) {
                options = Some(p.assignment()?);
                p.eat(T::Comma)?;
            }
            p.expect(T::RParen)?;
            Ok((specifier, options))
        })?;
        Ok(self.expr(Expr::ImportCall { phase, specifier, options }, start))
    }

    fn array_literal(&mut self) -> Result<ExprId> {
        let start = self.advance()?.start;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut elements = Vec::new();
        while !self.at(T::RBracket) {
            if self.eat(T::Comma)? {
                elements.push(Element::Hole);
                continue;
            }
            let spread = self.eat(T::Ellipsis)?;
            let value = self.assignment_or_cover()?;
            elements.push(if spread { Element::Spread(value) } else { Element::Expr(value) });
            if !self.at(T::RBracket) {
                self.expect(T::Comma)?;
                if spread && self.at(T::RBracket) {
                    self.trailing_spreads.push(start);
                }
            }
        }
        self.expect(T::RBracket)?;
        self.no_in = no_in;
        Ok(self.expr(Expr::Array(elements), start))
    }

    fn object_literal(&mut self) -> Result<ExprId> {
        let start = self.advance()?.start;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut properties = Vec::new();
        let mut has_proto = false;
        while !self.at(T::RBrace) {
            let property = self.property_definition()?;
            if matches!(property, Property::Proto(_)) {
                if has_proto && self.cover_error.is_none() {
                    self.cover_error = Some((start, COVER_PROTO));
                }
                has_proto = true;
            }
            let spread = matches!(property, Property::Spread(_));
            properties.push(property);
            if !self.at(T::RBrace) {
                self.expect(T::Comma)?;
                if spread && self.at(T::RBrace) {
                    self.trailing_spreads.push(start);
                }
            }
        }
        self.expect(T::RBrace)?;
        self.no_in = no_in;
        Ok(self.expr(Expr::Object(properties), start))
    }

    fn property_definition(&mut self) -> Result<Property> {
        if self.eat(T::Ellipsis)? {
            return Ok(Property::Spread(self.assignment_or_cover()?));
        }
        let first = self.token;
        let method = self.method_head()?;
        let name = method.name;
        if let PropertyName::Private(_) = name {
            return self.error(first.start, "Unexpected private name");
        }
        if method.is_special() || self.at(T::LParen) {
            let function = self.method_rest(&method, FunctionKind::Method)?;
            return Ok(Property::Method { name, function, kind: method.kind });
        }
        if self.eat(T::Colon)? {
            let value = self.assignment_or_cover()?;
            return Ok(match name {
                PropertyName::Static(Name::PROTO) => Property::Proto(value),
                _ => Property::Value { name, value },
            });
        }
        let (T::Word(word), PropertyName::Static(_)) = (first.kind, name) else { return self.unexpected() };
        self.check_reference(word, first.start)?;
        let mut value = self.expr(Expr::Ident(word), first.start);
        if self.at(T::Eq) {
            let at = self.advance()?.start;
            self.check_binding_name(word, first.start)?;
            let default = self.assignment()?;
            let target = self.ast.add_pattern(Pattern::Target(value), first.start);
            value = self.expr(Expr::Assign { op: AssignOp::Assign, target, value: default }, first.start);
            if self.cover_error.is_none() {
                self.cover_error = Some((at, COVER_INITIALIZER));
            }
        }
        Ok(Property::Value { name, value })
    }

    /// A property key: name, string, number, private name or `[computed]`.
    pub(super) fn property_name(&mut self) -> Result<PropertyName> {
        let token = self.advance()?;
        Ok(match token.kind {
            T::Word(name) => PropertyName::Static(name),
            T::String(name) => {
                self.check_octal(token)?;
                PropertyName::Static(name)
            }
            T::Number(value) => {
                self.check_octal(token)?;
                let text = crate::numeric::number_to_string(value);
                PropertyName::Static(self.lexer.names.intern_latin1(text.as_bytes()))
            }
            T::BigInt(digits) => {
                let digits = self.lexer.names.get(digits).to_string();
                let text = crate::numeric::parse_bigint_literal(&digits).to_string();
                PropertyName::Static(self.lexer.names.intern_latin1(text.as_bytes()))
            }
            T::PrivateName(name) => PropertyName::Private(name),
            T::LBracket => {
                let key = self.with_in(Self::assignment)?;
                self.expect(T::RBracket)?;
                PropertyName::Computed(key)
            }
            _ => return self.unexpected_token(token),
        })
    }

    /// Everything before the parameters of a method, or before `:` or `=`.
    pub(super) fn method_head(&mut self) -> Result<MethodHead> {
        let start = self.token.start;
        let mut head = MethodHead {
            name: PropertyName::Static(Name::EMPTY),
            kind: MethodKind::Method,
            is_async: false,
            is_generator: false,
            start,
        };
        if let T::Word(word @ (Name::GET | Name::SET | Name::ASYNC)) = self.token.kind
            && !self.token.escaped
        {
            let next = self.peek()?;
            let is_prefix = match next.kind {
                T::Word(_) | T::String(_) | T::Number(_) | T::BigInt(_) | T::PrivateName(_) | T::LBracket => {
                    word != Name::ASYNC || !next.newline_before
                }
                T::Star => word == Name::ASYNC && !next.newline_before,
                _ => false,
            };
            if is_prefix {
                self.advance()?;
                match word {
                    Name::GET => head.kind = MethodKind::Get,
                    Name::SET => head.kind = MethodKind::Set,
                    _ => head.is_async = true,
                }
            }
        }
        if head.kind == MethodKind::Method {
            head.is_generator = self.eat(T::Star)?;
        }
        head.name = self.property_name()?;
        Ok(head)
    }

    pub(super) fn method_rest(&mut self, head: &MethodHead, kind: FunctionKind) -> Result<FunctionId> {
        let kind = match head.kind {
            MethodKind::Method => kind,
            MethodKind::Get => FunctionKind::Getter,
            MethodKind::Set => FunctionKind::Setter,
        };
        self.function_rest(&Header {
            is_async: head.is_async,
            is_generator: head.is_generator,
            ..Header::new(kind, head.start)
        })
    }

    #[allow(clippy::type_complexity)]
    fn template_parts(&mut self, tagged: bool) -> Result<Box<TemplateParts>> {
        let mut quasis = Vec::new();
        let mut exprs = Vec::new();
        loop {
            let T::Template { cooked, raw, tail } = self.token.kind else { return self.unexpected() };
            if cooked.is_none() && !tagged {
                return self.error(self.token.start, "Invalid escape sequence in template");
            }
            quasis.push((cooked, raw));
            self.advance()?;
            if tail {
                return Ok(Box::new(TemplateParts { quasis, exprs }));
            }
            exprs.push(self.with_in(Self::expression)?);
            if !self.at(T::RBrace) {
                return self.unexpected();
            }
            self.token = self.lexer.template_continuation(self.token.start)?;
        }
    }
}

pub(super) struct MethodHead {
    pub name: PropertyName,
    pub kind: MethodKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub start: u32,
}

impl MethodHead {
    /// Has a prefix that only methods can have.
    pub fn is_special(&self) -> bool {
        self.kind != MethodKind::Method || self.is_async || self.is_generator
    }
}
