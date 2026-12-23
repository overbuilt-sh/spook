use super::*;

impl Parser<'_> {
    pub(super) fn module_items(&mut self) -> Result<Vec<StmtId>> {
        let mut body = Vec::new();
        while !self.at(T::End) {
            let start = self.token.start;
            if self.at_word(Name::IMPORT) && !matches!(self.peek()?.kind, T::LParen | T::Dot) {
                self.import_declaration()?;
            } else if self.at_word(Name::EXPORT) {
                self.advance()?;
                body.extend(self.export_declaration(start)?);
            } else if self.at(T::At) {
                let decorators = self.decorators()?;
                if self.eat_word(Name::EXPORT)? {
                    let is_default = self.eat_word(Name::DEFAULT)?;
                    if !self.at_word(Name::CLASS) {
                        return self.unexpected();
                    }
                    self.early_decorators = Some((None, decorators));
                    body.extend(if is_default {
                        Some(self.export_default(start)?)
                    } else {
                        self.export_declaration(start)?
                    });
                } else {
                    // They belong to the class itself.
                    self.early_decorators = Some((Some(start), decorators));
                    if !self.at_word(Name::CLASS) {
                        return self.unexpected();
                    }
                    body.push(self.statement_list_item()?);
                }
            } else {
                body.push(self.statement_list_item()?);
            }
        }
        self.check_exports()?;
        Ok(body)
    }

    fn check_exports(&mut self) -> Result<()> {
        let scope = self.scope();
        let info = &self.ast.module;
        let mut seen = Vec::new();
        let exported = info
            .local_exports
            .iter()
            .map(|(name, _)| *name)
            .chain(info.indirect_exports.iter().map(|(name, ..)| *name));
        for name in exported {
            seen.push(name);
        }
        seen.sort_unstable();
        if let Some(pair) = seen.windows(2).find(|w| w[0] == w[1]) {
            let name = self.lexer.names.get(pair[0]);
            return self.error(0, format!("Duplicate export of '{name}'"));
        }
        for (_, local) in &info.local_exports {
            if self.ast[scope].get(*local).is_none() {
                let name = self.lexer.names.get(*local);
                return self.error(0, format!("Export '{name}' is not defined in module"));
            }
        }
        // Exporting an imported binding re-exports it.
        let mut indirect = Vec::new();
        let info = &mut self.ast.module;
        info.local_exports.retain(|(name, local)| {
            let import = info.imports.iter().find(|i| i.local == *local);
            match import {
                Some(import) => {
                    indirect.push((*name, import.request, import.name));
                    false
                }
                None => true,
            }
        });
        info.indirect_exports.extend(indirect);
        Ok(())
    }

    /// The module specifier and its attributes.
    fn from_clause(&mut self, phase: Phase) -> Result<u32> {
        let T::String(specifier) = self.token.kind else { return self.unexpected() };
        self.advance()?;
        let mut kind = None;
        if self.eat_word(Name::WITH)? {
            self.expect(T::LBrace)?;
            let mut keys = Vec::new();
            while !self.at(T::RBrace) {
                let token = self.advance()?;
                let (T::Word(key) | T::String(key)) = token.kind else {
                    return self.unexpected_token(token);
                };
                if keys.contains(&key) {
                    return self.error(token.start, "Duplicate import attribute");
                }
                keys.push(key);
                self.expect(T::Colon)?;
                let T::String(value) = self.token.kind else { return self.unexpected() };
                self.advance()?;
                if self.lexer.names.get(key).is("type") {
                    kind = Some(value);
                } else {
                    return self.error(token.start, "Unsupported import attribute");
                }
                if !self.at(T::RBrace) {
                    self.expect(T::Comma)?;
                }
            }
            self.advance()?;
        }
        let requests = &mut self.ast.module.requests;
        let index = requests.iter().position(|r| *r == (specifier, kind, phase));
        Ok(index.unwrap_or_else(|| {
            requests.push((specifier, kind, phase));
            requests.len() - 1
        }) as u32)
    }

    /// An identifier or, for names of other modules' exports, a string.
    fn module_export_name(&mut self) -> Result<(Name, Token)> {
        let token = self.advance()?;
        match token.kind {
            T::Word(name) => Ok((name, token)),
            T::String(name) if self.lexer.names.get(name).is_well_formed() => Ok((name, token)),
            _ => self.unexpected_token(token),
        }
    }

    fn import_declaration(&mut self) -> Result<()> {
        self.advance()?;
        let mut entries = Vec::new();
        let mut phase = Phase::Evaluation;
        let first = self.token;
        if self.at_word(Name::DEFER) && self.peek()?.kind == T::Star {
            self.advance()?;
            phase = Phase::Defer;
        } else if self.at_word(Name::SOURCE) && matches!(self.peek()?.kind, T::Word(_)) {
            self.advance()?;
            // `import source from "…"` is not for the source.
            if !self.at_word(Name::FROM) || self.peek()?.kind == T::Word(Name::FROM) {
                phase = Phase::Source;
            }
            let (name, at) = match phase {
                Phase::Source => (ImportName::Source, self.token.start),
                _ => (ImportName::Name(Name::DEFAULT), first.start),
            };
            let local = if phase == Phase::Source { self.binding_identifier()? } else { Name::SOURCE };
            entries.push((name, local, at));
        }
        if !entries.is_empty() {
            self.expect_word(Name::FROM)?;
        } else if !matches!(self.token.kind, T::String(_)) {
            let mut more = true;
            if matches!(self.token.kind, T::Word(_)) {
                let at = self.token.start;
                entries.push((ImportName::Name(Name::DEFAULT), self.binding_identifier()?, at));
                more = self.eat(T::Comma)?;
            }
            if more && self.eat(T::Star)? {
                self.expect_word(Name::AS)?;
                let at = self.token.start;
                entries.push((ImportName::Namespace, self.binding_identifier()?, at));
            } else if more {
                self.expect(T::LBrace)?;
                while !self.at(T::RBrace) {
                    let (name, token) = self.module_export_name()?;
                    let mut at = token.start;
                    let local = if self.eat_word(Name::AS)? {
                        at = self.token.start;
                        self.binding_identifier()?
                    } else if matches!(token.kind, T::Word(_)) {
                        self.check_binding_name(name, at)?;
                        name
                    } else {
                        return self.unexpected();
                    };
                    entries.push((ImportName::Name(name), local, at));
                    if !self.at(T::RBrace) {
                        self.expect(T::Comma)?;
                    }
                }
                self.advance()?;
            }
            self.expect_word(Name::FROM)?;
        }
        let request = self.from_clause(phase)?;
        self.semicolon()?;
        for (name, local, at) in entries {
            self.declare_lexical(local, BindingKind::Import, at, 0)?;
            self.ast.module.imports.push(ImportEntry { request, name, local });
        }
        Ok(())
    }

    fn export_declaration(&mut self, start: u32) -> Result<Option<StmtId>> {
        if self.eat(T::Star)? {
            let mut name = None;
            if self.eat_word(Name::AS)? {
                name = Some(self.module_export_name()?.0);
            }
            self.expect_word(Name::FROM)?;
            let request = self.from_clause(Phase::Evaluation)?;
            self.semicolon()?;
            match name {
                Some(name) => {
                    self.ast.module.indirect_exports.push((name, request, ImportName::Namespace));
                }
                None => self.ast.module.star_exports.push(request),
            }
            return Ok(None);
        }
        if self.eat(T::LBrace)? {
            self.export_list()?;
            return Ok(None);
        }
        if self.eat_word(Name::DEFAULT)? {
            return self.export_default(start).map(Some);
        }
        let first_new = self.ast[self.scope()].bindings.len();
        let is_declaration = self.at_word(Name::VAR)
            || self.at_word(Name::LET)
            || self.at_word(Name::CONST)
            || self.at_word(Name::FUNCTION)
            || self.at_word(Name::CLASS)
            || self.at(T::At)
            || self.at_word(Name::ASYNC);
        if !is_declaration {
            return self.unexpected();
        }
        let stmt = self.statement_list_item()?;
        let names = match &self.ast[stmt] {
            Stmt::Declare { declarations, .. } => {
                let mut names = Vec::new();
                declarations.iter().for_each(|(p, _)| self.bound_names(*p, &mut names));
                names.into_iter().map(|(name, _)| name).collect()
            }
            Stmt::Function { function, .. } => self.ast[*function].name.into_iter().collect(),
            Stmt::Class(class) => self.ast[*class].name.into_iter().collect(),
            _ => Vec::new(),
        };
        debug_assert!(first_new <= self.ast[self.scope()].bindings.len());
        if names.is_empty() && !matches!(self.ast[stmt], Stmt::Declare { .. }) {
            return self.error(start, "Unexpected token after export");
        }
        self.ast.module.local_exports.extend(names.into_iter().map(|n| (n, n)));
        Ok(Some(stmt))
    }

    fn export_list(&mut self) -> Result<()> {
        let mut list = Vec::new();
        while !self.at(T::RBrace) {
            let (local, token) = self.module_export_name()?;
            let exported = if self.eat_word(Name::AS)? { self.module_export_name()?.0 } else { local };
            list.push((local, exported, token));
            if !self.at(T::RBrace) {
                self.expect(T::Comma)?;
            }
        }
        self.advance()?;
        if self.eat_word(Name::FROM)? {
            let request = self.from_clause(Phase::Evaluation)?;
            for (name, exported, _) in list {
                self.ast.module.indirect_exports.push((exported, request, ImportName::Name(name)));
            }
        } else {
            for (local, exported, token) in list {
                if !matches!(token.kind, T::Word(_)) {
                    return self.error(token.start, "Unexpected string");
                }
                self.check_identifier(local, token.start)?;
                self.ast.module.local_exports.push((exported, local));
            }
        }
        self.semicolon()
    }

    fn export_default(&mut self, start: u32) -> Result<StmtId> {
        let at = self.token.start;
        let is_async_function = self.at_word(Name::ASYNC) && {
            let next = self.peek()?;
            next.kind == T::Word(Name::FUNCTION) && !next.newline_before
        };
        let mut local = Name::DEFAULT_EXPORT;
        let stmt = if self.at_word(Name::FUNCTION) || is_async_function {
            if is_async_function {
                self.advance()?;
            }
            self.advance()?;
            let is_generator = self.eat(T::Star)?;
            let name_at = self.token.start;
            if matches!(self.token.kind, T::Word(_)) {
                local = self.binding_identifier()?;
            }
            let stmt = self.function_declaration_rest(at, is_async_function, is_generator, local, name_at)?;
            if local == Name::DEFAULT_EXPORT
                && let Stmt::Function { function, .. } = self.ast[stmt]
            {
                self.ast[function].name = Some(Name::DEFAULT_EXPORT);
            }
            stmt
        } else if self.at_word(Name::CLASS) || self.at(T::At) {
            self.anonymous_class_allowed = true;
            let class = self.class(true);
            self.anonymous_class_allowed = false;
            let class = class?;
            let end = self.previous_end;
            match self.ast[class].name {
                Some(name) => {
                    local = name;
                    self.declare_lexical(name, BindingKind::Class, at, end)?;
                    self.ast.add_stmt(Stmt::Class(class), at)
                }
                None => {
                    self.declare_lexical(local, BindingKind::Let, at, end)?;
                    let expr = self.expr(Expr::Class(class), at);
                    self.ast.add_stmt(Stmt::ExportDefault(expr), at)
                }
            }
        } else {
            let value = self.assignment()?;
            self.semicolon()?;
            self.declare_lexical(local, BindingKind::Let, start, self.previous_end)?;
            self.ast.add_stmt(Stmt::ExportDefault(value), start)
        };
        self.ast.module.local_exports.push((Name::DEFAULT, local));
        Ok(stmt)
    }
}
