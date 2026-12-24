use super::function::Header;
use super::*;

impl Parser<'_> {
    /// A statement or declaration.
    pub(super) fn statement_list_item(&mut self) -> Result<StmtId> {
        let start = self.token.start;
        if self.at(T::At) {
            return self.class_declaration();
        }
        if let T::Word(name) = self.token.kind
            && !self.token.escaped
        {
            match name {
                Name::FUNCTION => return self.function_declaration(start, false),
                Name::CLASS => return self.class_declaration(),
                Name::CONST => return self.lexical_declaration(VarKind::Const),
                Name::LET if self.at_let_declaration()? => return self.lexical_declaration(VarKind::Let),
                Name::ASYNC => {
                    let next = self.peek()?;
                    if next.kind == T::Word(Name::FUNCTION) && !next.newline_before && !next.escaped {
                        self.advance()?;
                        return self.function_declaration(start, true);
                    }
                }
                _ => {
                    if let Some(kind) = self.at_using_declaration(false)? {
                        let allowed = self.scopes.len() > 1 || self.is_module;
                        if !allowed || self.switch_case_level == self.scopes.len() {
                            return self.error(start, "Using declaration not allowed here");
                        }
                        return self.lexical_declaration(kind);
                    }
                }
            }
        }
        self.statement()
    }

    fn class_declaration(&mut self) -> Result<StmtId> {
        let start = self.token.start;
        let class = self.class(true)?;
        let Some(name) = self.ast[class].name else { return self.unexpected() };
        self.declare_lexical(name, BindingKind::Class, start, self.previous_end)?;
        Ok(self.ast.add_stmt(Stmt::Class(class), start))
    }

    /// Whether `let` starts a declaration instead of being an identifier.
    pub(super) fn at_let_declaration(&mut self) -> Result<bool> {
        let next = self.peek()?;
        Ok(match next.kind {
            T::Word(name) => {
                next.escaped || !matches!(name, Name::IN | Name::INSTANCEOF) || self.state.strict
            }
            T::LBracket | T::LBrace => true,
            _ => false,
        })
    }

    /// `using x` or `await using x`, with no line break inside.
    pub(super) fn at_using_declaration(&mut self, for_head: bool) -> Result<Option<VarKind>> {
        let is_using = |token: &Token, p: &Self| matches!(token.kind, T::Word(n) if !token.escaped && p.lexer.names.get(n).is("using"));
        let resume = self.token;
        let mut kind = VarKind::Using;
        if self.at_word(Name::AWAIT) && self.state.is_async {
            let next = self.peek()?;
            if !is_using(&next, self) || next.newline_before {
                return Ok(None);
            }
            self.lexer.seek(next.end);
            kind = VarKind::AwaitUsing;
        } else if !is_using(&self.token, self) {
            return Ok(None);
        }
        let name = self.lexer.next();
        // `for (using of of)` loops over `of`, but `for (using of = a;;)` declares it.
        let names_of = for_head
            && matches!(&name, Ok(n) if n.kind == T::Word(Name::OF))
            && self.lexer.next()?.kind == T::Eq;
        self.lexer.seek(resume.end);
        let name = name?;
        let declares = matches!(name.kind, T::Word(n)
            if !name.newline_before && !matches!(n, Name::IN | Name::INSTANCEOF)
                && (n != Name::OF || names_of || !for_head || kind == VarKind::AwaitUsing));
        Ok(declares.then_some(kind))
    }

    fn lexical_declaration(&mut self, kind: VarKind) -> Result<StmtId> {
        let start = self.advance()?.start;
        if kind == VarKind::AwaitUsing {
            self.advance()?;
            if self.state.id == FunctionId(0) {
                self.ast.module.has_top_level_await = true;
            }
        }
        let declarations = self.declarators(kind, false)?;
        self.semicolon()?;
        Ok(self.ast.add_stmt(Stmt::Declare { kind, declarations }, start))
    }

    /// Declarators after the keyword. In a `for` head, a missing initializer is
    /// allowed if `of` or `in` follows.
    fn declarators(&mut self, kind: VarKind, for_head: bool) -> Result<Vec<(PatternId, Option<ExprId>)>> {
        let mut declarations = Vec::new();
        loop {
            let at = self.token.start;
            let pattern = self.binding_pattern()?;
            let is_name = matches!(self.ast[pattern], Pattern::Binding(_));
            if !is_name && matches!(kind, VarKind::Using | VarKind::AwaitUsing) {
                return self.error(at, "Using declaration cannot have destructuring patterns");
            }
            let value = self.initializer()?;
            let iterates =
                for_head && declarations.is_empty() && (self.at_word(Name::OF) || self.at_word(Name::IN));
            if value.is_none() && !iterates && (!is_name || !matches!(kind, VarKind::Var | VarKind::Let)) {
                return self.error(self.token.start, "Missing initializer in declaration");
            }
            self.declare_pattern(kind, pattern, self.previous_end)?;
            declarations.push((pattern, value));
            if iterates || !self.eat(T::Comma)? {
                return Ok(declarations);
            }
        }
    }

    fn declare_pattern(&mut self, kind: VarKind, pattern: PatternId, declared_at: u32) -> Result<()> {
        let mut names = Vec::new();
        self.bound_names(pattern, &mut names);
        for (name, at) in names {
            let kind = match kind {
                VarKind::Var => {
                    self.declare_var(name, BindingKind::Var, at)?;
                    continue;
                }
                VarKind::Let => BindingKind::Let,
                VarKind::Const | VarKind::Using | VarKind::AwaitUsing => BindingKind::Const,
            };
            if name == Name::LET {
                return self.error(at, "let is disallowed as a lexically bound name");
            }
            // A later `case` can run without the declaration having run.
            let in_switch = self.switch_case_level == self.scopes.len();
            self.declare_lexical(name, kind, at, if in_switch { u32::MAX } else { declared_at })?;
        }
        Ok(())
    }

    /// `async` has been consumed if `is_async`.
    fn function_declaration(&mut self, start: u32, is_async: bool) -> Result<StmtId> {
        self.expect_word(Name::FUNCTION)?;
        let is_generator = self.eat(T::Star)?;
        let name_at = self.token.start;
        let name = self.binding_identifier()?;
        self.function_declaration_rest(start, is_async, is_generator, name, name_at)
    }

    pub(super) fn function_declaration_rest(
        &mut self,
        start: u32,
        is_async: bool,
        is_generator: bool,
        name: Name,
        name_at: u32,
    ) -> Result<StmtId> {
        let scope = self.scope();
        let top_level = matches!(
            self.ast[scope].kind,
            ScopeKind::Function | ScopeKind::Body | ScopeKind::Global | ScopeKind::Eval
        );
        if top_level {
            self.declare_var(name, BindingKind::Function, name_at)?;
        } else if (is_async || is_generator || self.state.strict)
            && self.ast[scope].get(name).is_some_and(|b| b.kind == BindingKind::BlockFunction)
        {
            return self.already_declared(name, name_at);
        } else {
            self.declare_lexical(name, BindingKind::BlockFunction, name_at, 0)?;
            if is_async || is_generator {
                self.state.special_functions.push((scope, name));
            }
        }
        let function = self.function_rest(&Header {
            name: Some(name),
            name_at,
            is_async,
            is_generator,
            ..Header::new(FunctionKind::Normal, start)
        })?;
        let stmt = self.ast.add_stmt(Stmt::Function { function, annex_b: false }, start);
        if !top_level && !self.state.strict && !is_async && !is_generator {
            let first = self.scopes.iter().rposition(|s| {
                matches!(
                    self.ast[*s].kind,
                    ScopeKind::Function | ScopeKind::Body | ScopeKind::Global | ScopeKind::Eval
                )
            });
            let scopes = self.scopes[first.unwrap_or(0)..].to_vec();
            self.state.block_functions.push((stmt, name, scopes));
        }
        Ok(stmt)
    }

    /// `Statement`, which excludes declarations.
    pub(super) fn statement(&mut self) -> Result<StmtId> {
        self.check_depth()?;
        let start = self.token.start;
        let stmt = match self.token.kind {
            T::LBrace => return self.block(ScopeKind::Block),
            T::At => return self.unexpected(),
            T::Semicolon => {
                self.advance()?;
                Stmt::Empty
            }
            T::Word(name) if !self.token.escaped => match name {
                Name::VAR => {
                    self.advance()?;
                    let declarations = self.declarators(VarKind::Var, false)?;
                    self.semicolon()?;
                    Stmt::Declare { kind: VarKind::Var, declarations }
                }
                Name::IF => self.if_statement()?,
                Name::FOR => self.for_statement()?,
                Name::WHILE => {
                    self.advance()?;
                    let test = self.condition()?;
                    Stmt::While { test, body: self.loop_body()? }
                }
                Name::DO => {
                    self.advance()?;
                    let body = self.loop_body()?;
                    self.expect_word(Name::WHILE)?;
                    let test = self.condition()?;
                    self.eat(T::Semicolon)?;
                    Stmt::DoWhile { body, test }
                }
                Name::BREAK | Name::CONTINUE => self.jump(name == Name::BREAK)?,
                Name::RETURN => {
                    if !self.state.can_return {
                        return self.error(start, "Illegal return statement");
                    }
                    self.advance()?;
                    let ends = self.token.newline_before
                        || matches!(self.token.kind, T::Semicolon | T::RBrace | T::End);
                    let value = if ends { None } else { Some(self.expression()?) };
                    self.semicolon()?;
                    Stmt::Return(value)
                }
                Name::THROW => {
                    self.advance()?;
                    if self.token.newline_before {
                        return self.error(self.token.start, "Illegal newline after throw");
                    }
                    let value = self.expression()?;
                    self.semicolon()?;
                    Stmt::Throw(value)
                }
                Name::TRY => self.try_statement()?,
                Name::SWITCH => self.switch_statement()?,
                Name::WITH => self.with_statement()?,
                Name::DEBUGGER => {
                    self.advance()?;
                    self.semicolon()?;
                    Stmt::Empty
                }
                Name::FUNCTION | Name::CLASS => return self.unexpected(),
                Name::ASYNC => {
                    let next = self.peek()?;
                    if next.kind == T::Word(Name::FUNCTION) && !next.newline_before && !next.escaped {
                        return self.error(
                            start,
                            "Async functions can only be declared at the top level or inside a block",
                        );
                    }
                    self.expression_statement()?
                }
                Name::LET if self.peek()?.kind == T::LBracket => {
                    return self
                        .error(start, "Lexical declaration cannot appear in a single-statement context");
                }
                _ => self.expression_statement()?,
            },
            _ => self.expression_statement()?,
        };
        Ok(self.ast.add_stmt(stmt, start))
    }

    fn expression_statement(&mut self) -> Result<Stmt> {
        let token = self.token;
        if self.at_word(Name::ARGUMENTS) && self.peek()?.kind == T::Colon {
            // Always allowed as a label.
            self.advance()?;
            return self.labeled(Name::ARGUMENTS, token.start);
        }
        let expr = self.expression()?;
        if self.at(T::Colon)
            && let (T::Word(name), Expr::Ident(_)) = (token.kind, &self.ast[expr])
        {
            return self.labeled(name, token.start);
        }
        self.semicolon()?;
        Ok(Stmt::Expr(expr))
    }

    fn labeled(&mut self, name: Name, at: u32) -> Result<Stmt> {
        self.advance()?;
        if self.state.labels.iter().any(|(label, _)| *label == name) {
            let name = self.lexer.names.get(name);
            return self.error(at, format!("Label '{name}' has already been declared"));
        }
        // `continue` may name a label if a loop directly follows its labels.
        let mut ahead = self.token;
        let resume = self.token;
        while let T::Word(word) = ahead.kind {
            if matches!(word, Name::FOR | Name::WHILE | Name::DO) {
                break;
            }
            if self.lexer.next()?.kind != T::Colon {
                break;
            }
            ahead = self.lexer.next()?;
        }
        self.lexer.seek(resume.end);
        let is_loop = matches!(ahead.kind, T::Word(Name::FOR | Name::WHILE | Name::DO)) && !ahead.escaped;
        self.state.labels.push((name, is_loop));
        let body = if self.at_word(Name::FUNCTION) && !self.state.strict {
            if self.peek()?.kind == T::Star {
                return self.error(at, "Generators cannot be labelled");
            }
            let start = self.token.start;
            self.function_declaration(start, false)?
        } else {
            self.statement()?
        };
        self.state.labels.pop();
        Ok(Stmt::Labeled(name, body))
    }

    /// Whether a labelled statement ends in a function, which `if` and loops do not allow.
    fn is_labelled_function(&self, mut stmt: StmtId) -> bool {
        while let Stmt::Labeled(_, body) = self.ast[stmt] {
            stmt = body;
        }
        matches!(self.ast[stmt], Stmt::Function { .. })
    }

    /// A statement in a position where a labelled function is an error.
    fn sub_statement(&mut self) -> Result<StmtId> {
        let start = self.token.start;
        let stmt = self.statement()?;
        if self.is_labelled_function(stmt) {
            return self.error(start, "Labelled function declaration cannot appear here");
        }
        Ok(stmt)
    }

    fn loop_body(&mut self) -> Result<StmtId> {
        self.state.loops += 1;
        // After an error, the state can be that of a function inside.
        let body = self.sub_statement()?;
        self.state.loops -= 1;
        Ok(body)
    }

    fn condition(&mut self) -> Result<ExprId> {
        self.expect(T::LParen)?;
        let test = self.expression()?;
        self.expect(T::RParen)?;
        Ok(test)
    }

    pub(super) fn block(&mut self, kind: ScopeKind) -> Result<StmtId> {
        let start = self.expect(T::LBrace)?.start;
        let scope = self.push_scope(kind);
        let mut body = Vec::new();
        while !self.at(T::RBrace) {
            body.push(self.statement_list_item()?);
        }
        self.advance()?;
        self.scopes.pop();
        Ok(self.ast.add_stmt(Stmt::Block { scope, body }, start))
    }

    fn if_statement(&mut self) -> Result<Stmt> {
        self.advance()?;
        let test = self.condition()?;
        let consequent = self.if_branch()?;
        let alternate = if self.eat_word(Name::ELSE)? { Some(self.if_branch()?) } else { None };
        Ok(Stmt::If { test, consequent, alternate })
    }

    /// Annex B.3.4: sloppy code may use a function declaration as a branch.
    fn if_branch(&mut self) -> Result<StmtId> {
        if self.at_word(Name::FUNCTION) && !self.state.strict {
            let start = self.token.start;
            if self.peek()?.kind == T::Star {
                return self.unexpected();
            }
            let scope = self.push_scope(ScopeKind::Block);
            let function = self.function_declaration(start, false)?;
            self.scopes.pop();
            return Ok(self.ast.add_stmt(Stmt::Block { scope, body: vec![function] }, start));
        }
        self.sub_statement()
    }

    fn jump(&mut self, is_break: bool) -> Result<Stmt> {
        let start = self.advance()?.start;
        let mut label = None;
        if let T::Word(name) = self.token.kind
            && !self.token.newline_before
        {
            self.check_identifier(name, self.token.start)?;
            let known = self.state.labels.iter().any(|(l, is_loop)| *l == name && (is_break || *is_loop));
            if !known {
                let name = self.lexer.names.get(name);
                return self.error(start, format!("Undefined label '{name}'"));
            }
            label = Some(name);
            self.advance()?;
        }
        let inside = self.state.loops > 0 || (is_break && self.state.switches > 0);
        if label.is_none() && !inside {
            return self.error(start, "Illegal break or continue statement");
        }
        self.semicolon()?;
        Ok(if is_break { Stmt::Break(label) } else { Stmt::Continue(label) })
    }

    fn try_statement(&mut self) -> Result<Stmt> {
        self.advance()?;
        let block = self.block(ScopeKind::Block)?;
        let mut catch = None;
        if self.eat_word(Name::CATCH)? {
            let mut parameter = None;
            let mut kind = ScopeKind::SimpleCatch;
            if self.eat(T::LParen)? {
                let pattern = self.binding_pattern()?;
                if !matches!(self.ast[pattern], Pattern::Binding(_)) {
                    kind = ScopeKind::Catch;
                }
                parameter = Some(pattern);
                self.expect(T::RParen)?;
            }
            let scope = self.push_scope(kind);
            if let Some(pattern) = parameter {
                let mut names = Vec::new();
                self.bound_names(pattern, &mut names);
                for (name, at) in names {
                    if self.ast[scope].get(name).is_some() {
                        return self.already_declared(name, at);
                    }
                    self.ast[scope].declare(name, BindingKind::CatchParam, 0);
                }
            }
            let body = self.block(ScopeKind::Block)?;
            self.scopes.pop();
            catch = Some(Catch { scope, parameter, body });
        }
        let finalizer =
            if self.eat_word(Name::FINALLY)? { Some(self.block(ScopeKind::Block)?) } else { None };
        if catch.is_none() && finalizer.is_none() {
            return self.error(self.token.start, "Missing catch or finally after try");
        }
        Ok(Stmt::Try { block, catch, finalizer })
    }

    fn switch_statement(&mut self) -> Result<Stmt> {
        self.advance()?;
        let discriminant = self.condition()?;
        self.expect(T::LBrace)?;
        let scope = self.push_scope(ScopeKind::Block);
        let outer_level = std::mem::replace(&mut self.switch_case_level, self.scopes.len());
        self.state.switches += 1;
        let mut cases = Vec::new();
        let mut has_default = false;
        while !self.at(T::RBrace) {
            let test = if self.eat_word(Name::CASE)? {
                Some(self.expression()?)
            } else {
                let at = self.expect_word(Name::DEFAULT)?.start;
                if std::mem::replace(&mut has_default, true) {
                    return self.error(at, "More than one default clause in switch statement");
                }
                None
            };
            self.expect(T::Colon)?;
            let mut body = Vec::new();
            while !self.at(T::RBrace) && !self.at_word(Name::CASE) && !self.at_word(Name::DEFAULT) {
                body.push(self.statement_list_item()?);
            }
            cases.push(Case { test, body });
        }
        self.advance()?;
        self.state.switches -= 1;
        self.switch_case_level = outer_level;
        self.scopes.pop();
        Ok(Stmt::Switch { scope, discriminant, cases })
    }

    fn with_statement(&mut self) -> Result<Stmt> {
        let start = self.advance()?.start;
        if self.state.strict {
            return self.error(start, "Strict mode code may not include a with statement");
        }
        let object = self.condition()?;
        let scope = self.push_scope(ScopeKind::With);
        let body = self.sub_statement()?;
        self.scopes.pop();
        Ok(Stmt::With { scope, object, body })
    }

    fn for_statement(&mut self) -> Result<Stmt> {
        self.advance()?;
        let is_await = self.at_word(Name::AWAIT);
        if is_await {
            if !self.state.is_async {
                return self.unexpected();
            }
            if self.state.id == FunctionId(0) {
                self.ast.module.has_top_level_await = true;
            }
            self.advance()?;
        }
        self.expect(T::LParen)?;
        let scope = self.push_scope(ScopeKind::Block);
        let start = self.token.start;
        let kind = match self.token.kind {
            T::Word(_) if self.token.escaped => None,
            T::Word(Name::VAR) => Some(VarKind::Var),
            T::Word(Name::CONST) => Some(VarKind::Const),
            T::Word(Name::LET) => self.at_let_declaration()?.then_some(VarKind::Let),
            T::Word(_) => self.at_using_declaration(true)?,
            _ => None,
        };
        let mut init = ForInit::None;
        if let Some(kind) = kind {
            self.advance()?;
            if kind == VarKind::AwaitUsing {
                self.advance()?;
            }
            self.no_in = true;
            let declarations = self.declarators(kind, true);
            self.no_in = false;
            let declarations = declarations?;
            if self.at_word(Name::OF) || self.at_word(Name::IN) {
                let of = self.at_word(Name::OF);
                let (pattern, initializer) = declarations[0];
                // Annex B.3.5 keeps `for (var a = 1 in b)` alive in sloppy code.
                let allowed = initializer.is_none()
                    || (!of
                        && kind == VarKind::Var
                        && !self.state.strict
                        && matches!(self.ast[pattern], Pattern::Binding(_)));
                if !allowed
                    || declarations.len() > 1
                    || (!of && matches!(kind, VarKind::Using | VarKind::AwaitUsing))
                {
                    return self.error(start, "Invalid declaration in for loop head");
                }
                // The loop's own expression sees the names, but not yet usable.
                let result =
                    self.for_iteration(scope, ForTarget::Declare { kind, pattern, initializer }, is_await)?;
                return Ok(result);
            }
            init = ForInit::Declaration(self.ast.add_stmt(Stmt::Declare { kind, declarations }, start));
        } else if !self.at(T::Semicolon) {
            let let_word = self.at_word(Name::LET);
            let async_of = self.at_word(Name::ASYNC) && !is_await && self.peek()?.kind == T::Word(Name::OF);
            self.no_in = true;
            let saved = self.cover_error.take();
            let expr = self.assignment_or_cover();
            self.no_in = false;
            let mut expr = expr?;
            let of = self.at_word(Name::OF);
            if of || self.at_word(Name::IN) {
                if of && (let_word || (async_of && matches!(self.ast[expr], Expr::Ident(_)))) {
                    return self.error(start, "Invalid left-hand side in for-of loop");
                }
                self.cover_error = saved;
                let pattern = if self.is_call_target(expr) {
                    self.ast.add_pattern(Pattern::Target(expr), start)
                } else {
                    self.to_pattern(expr, false)?
                };
                return self.for_iteration(scope, ForTarget::Assign(pattern), is_await);
            }
            if let Some((at, message)) = self.cover_error {
                return self.error(at, message);
            }
            self.cover_error = saved;
            if self.at(T::Comma) {
                let mut list = vec![expr];
                self.no_in = true;
                while self.eat(T::Comma)? {
                    list.push(self.assignment()?);
                }
                self.no_in = false;
                expr = self.expr(Expr::Sequence(list), start);
            }
            init = ForInit::Expr(expr);
        }
        if is_await {
            return self.unexpected();
        }
        self.expect(T::Semicolon)?;
        let test = if self.at(T::Semicolon) { None } else { Some(self.expression()?) };
        self.expect(T::Semicolon)?;
        let update = if self.at(T::RParen) { None } else { Some(self.expression()?) };
        self.expect(T::RParen)?;
        let body = self.loop_body()?;
        self.scopes.pop();
        Ok(Stmt::For { scope, init, test, update, body })
    }

    fn for_iteration(&mut self, scope: ScopeId, target: ForTarget, is_await: bool) -> Result<Stmt> {
        let of = self.advance()?.kind == T::Word(Name::OF);
        if is_await && !of {
            return self.unexpected();
        }
        let subject = if of { self.assignment()? } else { self.expression()? };
        self.expect(T::RParen)?;
        let declared_at = self.previous_end;
        for binding in &mut self.ast[scope].bindings {
            binding.declared_at = declared_at;
        }
        let body = self.loop_body()?;
        self.scopes.pop();
        Ok(if of {
            Stmt::ForOf { scope, target, iterable: subject, body, is_await }
        } else {
            Stmt::ForIn { scope, target, object: subject, body }
        })
    }
}
