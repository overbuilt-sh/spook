use super::*;

/// What is known about a function before its parameters.
pub(super) struct Header {
    pub name: Option<Name>,
    pub name_at: u32,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub binds_own_name: bool,
    pub start: u32,
}

impl Header {
    pub fn new(kind: FunctionKind, start: u32) -> Self {
        Self {
            name: None,
            name_at: start,
            kind,
            is_async: false,
            is_generator: false,
            binds_own_name: false,
            start,
        }
    }
}

/// The parts of the parser state that a function replaces.
pub(super) struct Saved {
    state: FunctionState,
    no_in: bool,
    cover_error: Option<(u32, &'static str)>,
    last_suspension: Option<u32>,
    await_name: Option<u32>,
}

impl Parser<'_> {
    pub(super) fn enter_function(&mut self, header: &Header) -> Saved {
        let mut function = empty_function(header.kind, header.start);
        function.name = header.name;
        function.is_async = header.is_async;
        function.is_generator = header.is_generator;
        function.binds_own_name = header.binds_own_name;
        let id = self.ast.add_function(function);
        let outer = &self.state;
        let arrow = header.kind == FunctionKind::Arrow;
        let class_init = header.kind == FunctionKind::ClassInit;
        let is_method = !matches!(header.kind, FunctionKind::Normal | FunctionKind::Arrow);
        let state = FunctionState {
            id,
            strict: outer.strict,
            is_async: header.is_async,
            is_generator: header.is_generator,
            super_property: if arrow { outer.super_property } else { is_method },
            super_call: if arrow {
                outer.super_call
            } else {
                header.kind == FunctionKind::DerivedConstructor
            },
            new_target: if arrow { outer.new_target } else { true },
            forbid_arguments: if arrow { outer.forbid_arguments } else { class_init },
            static_block: false,
            can_return: !class_init,
            labels: Vec::new(),
            loops: 0,
            switches: 0,
            block_functions: Vec::new(),
            special_functions: Vec::new(),
        };
        let scope = self.new_scope(ScopeKind::Function);
        self.ast[scope].function = id;
        self.ast[id].scope = scope;
        self.ast[id].body_scope = scope;
        self.scopes.push(scope);
        Saved {
            state: std::mem::replace(&mut self.state, state),
            no_in: std::mem::replace(&mut self.no_in, false),
            cover_error: self.cover_error.take(),
            last_suspension: self.last_suspension.take(),
            await_name: self.await_name.take(),
        }
    }

    pub(super) fn leave_function(&mut self, saved: Saved) -> FunctionId {
        let id = self.state.id;
        self.ast[id].strict = self.state.strict;
        self.ast[id].end = self.previous_end;
        let (after, end) = (self.counts(), self.previous_end);
        if let Some(again) = &mut self.ast[id].again {
            (again.after, again.end) = (after, end);
        }
        let scope = self.ast[id].scope;
        while self.scopes.pop().is_some_and(|s| s != scope) {}
        self.state = saved.state;
        self.no_in = saved.no_in;
        self.cover_error = saved.cover_error;
        self.last_suspension = saved.last_suspension;
        self.await_name.set(saved.await_name);
        id
    }

    pub(super) fn can_parse_again(&mut self, id: FunctionId, from: AgainFrom, before: Counts) {
        // Leaving the function fills in the rest.
        self.ast[id].again = Some(Again { from, before, after: before, end: 0 });
    }

    /// Parses from the parameter list to the end of the body.
    pub(super) fn function_rest(&mut self, header: &Header) -> Result<FunctionId> {
        self.check_depth()?;
        if let Some(id) = self.skip_function(false)? {
            return Ok(id);
        }
        let before = self.counts();
        let saved = self.enter_function(header);
        let params_at = self.token.start;
        self.can_parse_again(self.state.id, AgainFrom::Params(params_at), before);
        self.expect(T::LParen)?;
        let mut params = Vec::new();
        let mut rest = None;
        while !self.at(T::RParen) {
            if self.eat(T::Ellipsis)? {
                rest = Some(self.binding_pattern()?);
                break;
            }
            params.push(self.binding_element()?);
            if !self.at(T::RParen) {
                self.expect(T::Comma)?;
            }
        }
        self.expect(T::RParen)?;
        let count_ok = match header.kind {
            FunctionKind::Getter => params.is_empty() && rest.is_none(),
            FunctionKind::Setter => params.len() == 1 && rest.is_none(),
            _ => true,
        };
        if !count_ok {
            return self.error(params_at, "Wrong number of accessor parameters");
        }
        if self.last_suspension.is_some() {
            return self.error(params_at, "Yield or await expression not allowed in formal parameters");
        }
        self.function_body(header, params, rest)?;
        Ok(self.leave_function(saved))
    }

    /// Parses the body once the parameters are known, and checks both together.
    pub(super) fn function_body(
        &mut self,
        header: &Header,
        params: Vec<PatternElement>,
        rest: Option<PatternId>,
    ) -> Result<()> {
        let id = self.state.id;
        let first_optional = params.iter().position(|p| p.default.is_some());
        self.ast[id].param_count = params.len() as u32;
        self.ast[id].length = first_optional.unwrap_or(params.len()) as u32;
        self.ast[id].params = params;
        self.ast[id].rest = rest;
        let mut names = Vec::new();
        let mut ends = Vec::new();
        for param in &self.ast[id].params {
            self.bound_names(param.target, &mut names);
            // Usable once the parameter's own default has run.
            let end = param.default.map_or(0, |e| self.ast.expr_at(e) + 1);
            ends.resize(names.len(), end);
        }
        rest.iter().for_each(|r| self.bound_names(*r, &mut names));
        let simple = self.ast[id].has_simple_params(&self.ast);
        let unique = !simple || !matches!(header.kind, FunctionKind::Normal);
        let scope = self.ast[id].scope;
        let mut duplicate = None;
        ends.resize(names.len(), 0);
        for ((name, at), end) in names.iter().zip(&ends) {
            if self.ast[scope].get(*name).is_some() {
                duplicate = Some(*at);
            } else {
                self.ast[scope].declare(*name, BindingKind::Param, (*end).max(*at));
            }
        }
        let has_expressions = self.ast[id].params.iter().any(|p| self.has_expressions(*p))
            || rest.is_some_and(|target| self.has_expressions(PatternElement { target, default: None }));
        if has_expressions {
            let body_scope = self.push_scope(ScopeKind::Body);
            self.ast[id].body_scope = body_scope;
        }

        let body = if header.kind == FunctionKind::Arrow && !self.at(T::LBrace) {
            Body::Expr(self.assignment()?)
        } else {
            self.expect(T::LBrace)?;
            let body = self.function_statements(T::RBrace, simple)?;
            self.expect(T::RBrace)?;
            Body::Statements(body)
        };
        self.ast[id].body = body;

        if let Some(at) = duplicate
            && (unique || self.state.strict)
        {
            return self.error(at, "Duplicate parameter name not allowed in this context");
        }
        if self.state.strict {
            for (name, at) in &names {
                self.check_binding_name(*name, *at)?;
            }
            if let Some(name) = header.name
                && !matches!(header.kind, FunctionKind::Method | FunctionKind::Getter | FunctionKind::Setter)
            {
                let outside = name == Name::YIELD || name == Name::AWAIT;
                if name.is_strict_reserved() || (!outside && self.check_binding_name(name, 0).is_err()) {
                    return self.error(header.name_at, "Unexpected name for a strict mode function");
                }
            }
        }
        Ok(())
    }

    /// Statements up to `end`, starting with directives.
    pub(super) fn function_statements(&mut self, end: T, simple_params: bool) -> Result<Vec<StmtId>> {
        let mut body = Vec::new();
        let mut octal_directive = None;
        while let T::String(value) = self.token.kind {
            let token = self.token;
            let stmt = self.statement_list_item()?;
            body.push(stmt);
            let Stmt::Expr(e) = self.ast[stmt] else { break };
            if !matches!(self.ast[e], Expr::String(_)) {
                break;
            }
            if token.octal {
                octal_directive = octal_directive.or(Some(token.start));
            }
            // The directive must be spelled without escapes.
            if value == Name::USE_STRICT && token.end - token.start == 12 {
                if !simple_params {
                    return self.error(
                        token.start,
                        "'use strict' not allowed in function with non-simple parameters",
                    );
                }
                self.state.strict = true;
                // The next token was read as sloppy code.
                if self.token.octal {
                    return self.error(self.token.start, "Octal literals are not allowed in strict mode");
                }
            }
        }
        if let Some(at) = octal_directive
            && self.state.strict
        {
            return self.error(at, "Octal escape sequences are not allowed in strict mode");
        }
        while !self.at(end) {
            body.push(self.statement_list_item()?);
        }
        self.hoist_block_functions();
        Ok(body)
    }

    /// `function` in expression position. `async` has been consumed if `is_async`.
    pub(super) fn function_expression(&mut self, start: u32, is_async: bool) -> Result<ExprId> {
        self.expect_word(Name::FUNCTION)?;
        let mut header = Header { is_async, ..Header::new(FunctionKind::Normal, start) };
        header.is_generator = self.eat(T::Star)?;
        if let T::Word(name) = self.token.kind {
            // The name follows the rules of the function's own body.
            let at = self.token.start;
            if (name == Name::YIELD && header.is_generator) || (name == Name::AWAIT && is_async) {
                return self.unexpected();
            }
            let state = &mut self.state;
            let saved = (state.is_generator, state.is_async, state.static_block, state.forbid_arguments);
            (state.is_generator, state.is_async, state.static_block, state.forbid_arguments) =
                (false, false, false, false);
            let await_name = self.await_name.get();
            let checked = self.binding_identifier();
            self.await_name.set(await_name);
            let state = &mut self.state;
            (state.is_generator, state.is_async, state.static_block, state.forbid_arguments) = saved;
            header.name = Some(checked?);
            header.name_at = at;
            header.binds_own_name = true;
        }
        let id = self.function_rest(&header)?;
        Ok(self.expr(Expr::Function(id), start))
    }

    /// Parses `=> body`, with the parameters given.
    pub(super) fn arrow_rest(
        &mut self,
        start: u32,
        before: Counts,
        is_async: bool,
        params: Vec<PatternElement>,
        rest: Option<PatternId>,
    ) -> Result<ExprId> {
        self.check_depth()?;
        if self.token.newline_before {
            return self.unexpected();
        }
        let no_in = self.no_in;
        let header = Header { is_async, ..Header::new(FunctionKind::Arrow, start) };
        let saved = self.enter_function(&header);
        self.can_parse_again(self.state.id, AgainFrom::Arrow { no_in }, before);
        self.expect(T::Arrow)?;
        self.no_in = no_in && !self.at(T::LBrace);
        self.function_body(&header, params, rest)?;
        let id = self.leave_function(saved);
        Ok(self.expr(Expr::Function(id), start))
    }
}
