use super::*;

impl Parser<'_> {
    /// Reinterprets an expression as a pattern: of declared names if `binding`,
    /// otherwise of assignment targets.
    pub(super) fn to_pattern(&mut self, id: ExprId, binding: bool) -> Result<PatternId> {
        self.check_depth()?;
        let at = self.ast.expr_at(id);
        let pattern = match &self.ast[id] {
            Expr::Ident(name) if binding => {
                self.check_binding_name(*name, at)?;
                Pattern::Binding(*name)
            }
            Expr::Array(elements) => {
                let elements = elements.clone();
                if self.trailing_spreads.contains(&at) {
                    return self.error(at, "Rest element must be last element");
                }
                let mut items = Vec::with_capacity(elements.len());
                let mut rest = None;
                let last = elements.len().saturating_sub(1);
                for (index, element) in elements.into_iter().enumerate() {
                    match element {
                        Element::Hole => items.push(None),
                        Element::Expr(e) => items.push(Some(self.to_pattern_element(e, binding)?)),
                        Element::Spread(e) if index == last => {
                            if let Expr::Assign { op: AssignOp::Assign, .. } = self.ast[e] {
                                return self.error(at, "Rest element cannot have a default");
                            }
                            rest = Some(self.to_pattern(e, binding)?);
                        }
                        Element::Spread(_) => return self.error(at, "Rest element must be last element"),
                    }
                }
                Pattern::Array { items, rest }
            }
            Expr::Object(source) => {
                let source = source.clone();
                if self.trailing_spreads.contains(&at) {
                    return self.error(at, "Rest element must be last element");
                }
                let mut properties = Vec::with_capacity(source.len());
                let mut rest = None;
                let last = source.len().saturating_sub(1);
                for (index, property) in source.into_iter().enumerate() {
                    match property {
                        Property::Value { name, value, .. } => {
                            properties.push((name, self.to_pattern_element(value, binding)?));
                        }
                        Property::Proto(value) => {
                            let name = PropertyName::Static(Name::PROTO);
                            properties.push((name, self.to_pattern_element(value, binding)?));
                        }
                        Property::Spread(e) if index == last => {
                            if !matches!(
                                self.ast[self.ast.unparenthesized(e)],
                                Expr::Ident(_)
                                    | Expr::Member { .. }
                                    | Expr::Index { .. }
                                    | Expr::PrivateMember { .. }
                                    | Expr::SuperMember(_)
                                    | Expr::SuperIndex(_)
                            ) {
                                return self.error(at, "`...` must be followed by an assignable reference");
                            }
                            rest = Some(self.to_pattern(e, binding)?);
                        }
                        _ => return self.error(at, "Invalid destructuring assignment target"),
                    }
                }
                Pattern::Object { properties, rest }
            }
            _ if binding => return self.error(at, "Invalid destructuring target"),
            _ => Pattern::Target(self.simple_target(id)?),
        };
        Ok(self.ast.add_pattern(pattern, at))
    }

    fn to_pattern_element(&mut self, id: ExprId, binding: bool) -> Result<PatternElement> {
        if let Expr::Assign { op: AssignOp::Assign, target, value } = self.ast[id] {
            if let Pattern::Target(e) = self.ast[target]
                && matches!(self.ast[e], Expr::Call { .. })
            {
                return self.error(self.ast.expr_at(id), "Invalid destructuring assignment target");
            }
            let target = if binding { self.to_binding(target)? } else { target };
            return Ok(PatternElement { target, default: Some(value) });
        }
        Ok(PatternElement { target: self.to_pattern(id, binding)?, default: None })
    }

    /// Turns an assignment pattern, read as part of a cover grammar, into a declaring one.
    fn to_binding(&mut self, id: PatternId) -> Result<PatternId> {
        self.check_depth()?;
        let at = self.ast.pattern_at(id);
        let pattern = match self.ast[id].clone() {
            Pattern::Target(e) => return self.to_pattern(e, true),
            pattern @ Pattern::Binding(_) => pattern,
            Pattern::Array { mut items, rest } => {
                for item in items.iter_mut().flatten() {
                    item.target = self.to_binding(item.target)?;
                }
                Pattern::Array { items, rest: rest.map(|r| self.to_binding(r)).transpose()? }
            }
            Pattern::Object { mut properties, rest } => {
                for (_, item) in &mut properties {
                    item.target = self.to_binding(item.target)?;
                }
                Pattern::Object { properties, rest: rest.map(|r| self.to_binding(r)).transpose()? }
            }
        };
        Ok(self.ast.add_pattern(pattern, at))
    }

    /// Like `simple_target`, but allows a call where Annex B does.
    pub(super) fn simple_target_or_call(&self, id: ExprId) -> Result<ExprId> {
        if self.is_call_target(id) { Ok(self.ast.unparenthesized(id)) } else { self.simple_target(id) }
    }

    /// Whether sloppy code may assign to `id` although it is a call, which then
    /// throws once it is evaluated (Annex B).
    pub(super) fn is_call_target(&self, id: ExprId) -> bool {
        let inner = self.ast.unparenthesized(id);
        !self.state.strict && matches!(self.ast[inner], Expr::Call { .. })
    }

    /// Checks that `id` can be assigned to and strips parentheses.
    pub(super) fn simple_target(&self, id: ExprId) -> Result<ExprId> {
        let at = self.ast.expr_at(id);
        let inner = self.ast.unparenthesized(id);
        match &self.ast[inner] {
            Expr::Ident(name) => {
                self.check_binding_name(*name, at)?;
                Ok(inner)
            }
            Expr::Member { .. }
            | Expr::Index { .. }
            | Expr::PrivateMember { .. }
            | Expr::SuperMember(_)
            | Expr::SuperIndex(_) => Ok(inner),
            _ => self.error(at, "Invalid left-hand side in assignment"),
        }
    }

    /// Parses a declaring pattern or name.
    pub(super) fn binding_pattern(&mut self) -> Result<PatternId> {
        self.check_depth()?;
        let at = self.token.start;
        let pattern = match self.token.kind {
            T::LBracket => {
                self.advance()?;
                let mut items = Vec::new();
                let mut rest = None;
                while !self.at(T::RBracket) {
                    if self.eat(T::Comma)? {
                        items.push(None);
                        continue;
                    }
                    if self.eat(T::Ellipsis)? {
                        rest = Some(self.binding_pattern()?);
                        break;
                    }
                    items.push(Some(self.with_in(Self::binding_element)?));
                    if !self.at(T::RBracket) {
                        self.expect(T::Comma)?;
                    }
                }
                self.expect(T::RBracket)?;
                Pattern::Array { items, rest }
            }
            T::LBrace => {
                self.advance()?;
                let mut properties = Vec::new();
                let mut rest = None;
                while !self.at(T::RBrace) {
                    if self.eat(T::Ellipsis)? {
                        let at = self.token.start;
                        let name = self.binding_identifier()?;
                        rest = Some(self.ast.add_pattern(Pattern::Binding(name), at));
                        break;
                    }
                    properties.push(self.binding_property()?);
                    if !self.at(T::RBrace) {
                        self.expect(T::Comma)?;
                    }
                }
                self.expect(T::RBrace)?;
                Pattern::Object { properties, rest }
            }
            _ => Pattern::Binding(self.binding_identifier()?),
        };
        Ok(self.ast.add_pattern(pattern, at))
    }

    pub(super) fn binding_element(&mut self) -> Result<PatternElement> {
        let target = self.binding_pattern()?;
        Ok(PatternElement { target, default: self.initializer()? })
    }

    pub(super) fn initializer(&mut self) -> Result<Option<ExprId>> {
        Ok(if self.eat(T::Eq)? { Some(self.assignment()?) } else { None })
    }

    fn binding_property(&mut self) -> Result<(PropertyName, PatternElement)> {
        let token = self.token;
        let name = self.property_name()?;
        if let PropertyName::Private(_) = name {
            return self.error(token.start, "Unexpected private name");
        }
        if self.eat(T::Colon)? {
            return Ok((name, self.with_in(Self::binding_element)?));
        }
        let (PropertyName::Static(word), T::Word(_)) = (name, token.kind) else { return self.unexpected() };
        self.check_binding_name(word, token.start)?;
        let target = self.ast.add_pattern(Pattern::Binding(word), token.start);
        Ok((name, PatternElement { target, default: self.with_in(Self::initializer)? }))
    }

    /// The names a pattern declares, with their positions.
    pub(super) fn bound_names(&self, id: PatternId, out: &mut Vec<(Name, u32)>) {
        match &self.ast[id] {
            Pattern::Binding(name) => out.push((*name, self.ast.pattern_at(id))),
            Pattern::Target(_) => {}
            Pattern::Array { items, rest } => {
                items.iter().flatten().for_each(|item| self.bound_names(item.target, out));
                rest.iter().for_each(|r| self.bound_names(*r, out));
            }
            Pattern::Object { properties, rest } => {
                properties.iter().for_each(|(_, item)| self.bound_names(item.target, out));
                rest.iter().for_each(|r| self.bound_names(*r, out));
            }
        }
    }

    /// `ContainsExpression`
    pub(super) fn has_expressions(&self, element: PatternElement) -> bool {
        element.default.is_some()
            || match &self.ast[element.target] {
                Pattern::Binding(_) | Pattern::Target(_) => false,
                Pattern::Array { items, rest } => {
                    items.iter().flatten().any(|i| self.has_expressions(*i))
                        || rest.is_some_and(|target| {
                            self.has_expressions(PatternElement { target, default: None })
                        })
                }
                Pattern::Object { properties, .. } => properties
                    .iter()
                    .any(|(name, i)| matches!(name, PropertyName::Computed(_)) || self.has_expressions(*i)),
            }
    }
}
