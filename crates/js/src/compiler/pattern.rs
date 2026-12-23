use super::variable::Variable;
use super::*;
use crate::syntax::scope::BindingKind;

/// Whether a pattern declares its names or assigns to existing ones.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Bind {
    Initialize,
    Assign,
}

/// A place to store to, whose object and key are on the stack.
pub(super) enum Target {
    Variable(Variable),
    Declared(Name),
    Member(Name),
    Index,
    Super,
    Private,
}

impl Compiler<'_> {
    /// Pops a value and stores it as the pattern says.
    pub(super) fn bind(&mut self, pattern: PatternId, bind: Bind) -> Result<()> {
        self.check_depth()?;
        let ast = self.ast;
        match &ast[pattern] {
            Pattern::Binding(name) if bind == Bind::Initialize => self.initialize(*name),
            Pattern::Binding(name) => {
                let mut variable = self.lookup(*name, u32::MAX);
                self.prepare_assign(&mut variable);
                if variable.dynamic.is_some() {
                    self.emit(Op::Swap);
                }
                self.assign_variable(variable);
            }
            Pattern::Target(_) => {
                // The object and key come after the value here, as in `for (a.b of c)`.
                let slot = self.new_local()?;
                self.emit(Op::StoreLocal(slot));
                let target = self.prepare_target(pattern, bind)?;
                self.emit(Op::LoadLocal(slot));
                self.store_target(target);
            }
            Pattern::Array { items, rest } => {
                let slot = self.new_locals(3)?;
                self.emit(Op::GetIterator(slot));
                self.with_iterator(slot, false, |c| {
                    for item in items {
                        match item {
                            None => {
                                c.emit(Op::IteratorValue(slot));
                                c.emit(Op::Pop);
                            }
                            Some(item) => c.bind_element(*item, bind, |c| {
                                c.emit(Op::IteratorValue(slot));
                            })?,
                        }
                    }
                    if let Some(rest) = rest {
                        let element = PatternElement { target: *rest, default: None };
                        c.bind_element(element, bind, |c| {
                            c.emit(Op::IteratorRest(slot));
                        })?;
                    }
                    Ok(())
                })?;
                self.emit(Op::IteratorClose(slot));
            }
            Pattern::Object { properties, rest } => {
                let source = self.new_local()?;
                self.emit(Op::CheckCoercible);
                self.emit(Op::StoreLocal(source));
                let mut computed = Vec::new();
                for (name, item) in properties {
                    let mut key_slot = None;
                    if let PropertyName::Computed(key) = name {
                        let slot = self.new_local()?;
                        self.expr(*key)?;
                        self.emit(Op::ToPropertyKey);
                        self.emit(Op::StoreLocal(slot));
                        computed.push(slot);
                        key_slot = Some(slot);
                    }
                    self.bind_element(*item, bind, |c| {
                        c.emit(Op::LoadLocal(source));
                        match (key_slot, name) {
                            (Some(slot), _) => {
                                c.emit(Op::LoadLocal(slot));
                                c.emit(Op::GetIndex);
                            }
                            (None, PropertyName::Static(name)) => c.get_named(*name),
                            _ => {}
                        }
                    })?;
                }
                if let Some(rest) = rest {
                    let element = PatternElement { target: *rest, default: None };
                    self.bind_element(element, bind, |c| {
                        c.emit(Op::LoadLocal(source));
                        let mut slots = computed.iter();
                        for (name, _) in properties {
                            match name {
                                PropertyName::Static(name) => c.push_key(*name),
                                _ => {
                                    let slot = slots.next().copied().unwrap_or(0);
                                    c.emit(Op::LoadLocal(slot));
                                }
                            }
                        }
                        c.emit(Op::ObjectRest(properties.len() as u32));
                    })?;
                }
            }
        }
        Ok(())
    }

    /// `object -> value`
    pub(super) fn get_named(&mut self, name: Name) {
        if self.text(name).as_index().is_some() {
            self.push_key(name);
            self.emit(Op::GetIndex);
        } else {
            let site = self.site(name);
            self.emit(Op::GetProperty(site));
        }
    }

    /// Stores what `value` pushes, or the default if that is undefined.
    fn bind_element(
        &mut self,
        element: PatternElement,
        bind: Bind,
        value: impl FnOnce(&mut Self),
    ) -> Result<()> {
        let ast = self.ast;
        let nested = matches!(ast[element.target], Pattern::Array { .. } | Pattern::Object { .. });
        let target = if nested { None } else { Some(self.prepare_target(element.target, bind)?) };
        value(self);
        self.default_value(element)?;
        match target {
            Some(target) => self.store_target(target),
            None => self.bind(element.target, bind)?,
        }
        Ok(())
    }

    /// Replaces undefined on the stack by the element's default.
    pub(super) fn default_value(&mut self, element: PatternElement) -> Result<()> {
        let Some(default) = element.default else { return Ok(()) };
        let present = self.emit(Op::JumpUnlessUndefinedKeep(0));
        self.named_expr(default, self.name_of_pattern(element.target))?;
        self.patch(present);
        Ok(())
    }

    pub(super) fn name_of_pattern(&self, pattern: PatternId) -> NameHint {
        match self.ast[pattern] {
            Pattern::Binding(name) => NameHint::Static(name),
            Pattern::Target(e) => match self.ast[e] {
                Expr::Ident(name) => NameHint::Static(name),
                _ => NameHint::None,
            },
            _ => NameHint::None,
        }
    }

    /// Evaluates what comes before the value to assign.
    pub(super) fn prepare_target(&mut self, pattern: PatternId, bind: Bind) -> Result<Target> {
        let ast = self.ast;
        let e = match &ast[pattern] {
            Pattern::Binding(name) if bind == Bind::Initialize => return Ok(Target::Declared(*name)),
            Pattern::Binding(name) => {
                let mut variable = self.lookup(*name, u32::MAX);
                self.prepare_assign(&mut variable);
                return Ok(Target::Variable(variable));
            }
            Pattern::Target(e) => *e,
            _ => unreachable!("nested patterns are bound separately"),
        };
        self.prepare_reference(e)
    }

    pub(super) fn prepare_reference(&mut self, e: ExprId) -> Result<Target> {
        let ast = self.ast;
        let at = ast.expr_at(e);
        Ok(match &ast[e] {
            Expr::Ident(name) => {
                self.at(at);
                let mut variable = self.lookup(*name, at);
                self.prepare_assign(&mut variable);
                Target::Variable(variable)
            }
            Expr::Member { object, name, .. } => {
                self.expr(*object)?;
                self.at(at);
                if self.text(*name).as_index().is_some() {
                    self.push_key(*name);
                    return Ok(Target::Index);
                }
                Target::Member(*name)
            }
            Expr::Index { object, index, .. } => {
                self.expr(*object)?;
                self.expr(*index)?;
                self.at(at);
                Target::Index
            }
            Expr::PrivateMember { object, name, .. } => {
                self.expr(*object)?;
                self.at(at);
                self.load(*name, u32::MAX);
                Target::Private
            }
            Expr::SuperMember(name) => {
                self.load_this();
                self.push_key(*name);
                self.load_from_function(Name::CALLEE, Op::LoadCallee);
                self.emit(Op::SuperBase);
                Target::Super
            }
            Expr::SuperIndex(index) => {
                self.load_this();
                self.expr(*index)?;
                self.load_from_function(Name::CALLEE, Op::LoadCallee);
                self.emit(Op::SuperBase);
                Target::Super
            }
            Expr::Call { .. } => {
                self.expr(e)?;
                self.at(at);
                self.emit(Op::ThrowError(ErrorCode::AssignToCall));
                Target::Index
            }
            other => unreachable!("not an assignment target: {other:?}"),
        })
    }

    /// Pops the value and what `prepare_target` left below it.
    pub(super) fn store_target(&mut self, target: Target) {
        match target {
            Target::Declared(name) => self.initialize(name),
            Target::Variable(variable) => self.assign_variable(variable),
            _ => {
                self.set_target(&target);
                self.emit(Op::Pop);
            }
        }
    }

    /// Like `store_target`, but keeps the value.
    pub(super) fn set_target(&mut self, target: &Target) {
        match target {
            Target::Declared(_) => unreachable!("declarations have no value"),
            Target::Variable(variable) => {
                self.emit(Op::Dup);
                if variable.dynamic.is_some() {
                    // base value value -> value base value
                    self.emit(Op::Rot3);
                }
                self.assign_variable(*variable);
            }
            Target::Member(name) => {
                let site = self.site(*name);
                self.emit(Op::SetProperty(site));
            }
            Target::Index => {
                self.emit(Op::SetIndex);
            }
            Target::Super => {
                self.emit(Op::SetSuper);
            }
            Target::Private => {
                self.emit(Op::SetPrivate);
            }
        }
    }

    /// Pushes the current value of a target, keeping what is below it.
    pub(super) fn get_target(&mut self, target: &Target) -> Result<()> {
        match target {
            Target::Declared(_) => {}
            Target::Variable(variable) => match variable.dynamic {
                None => self.load_static(*variable, false),
                Some(dynamic) => {
                    self.emit(Op::Dup);
                    let fallback = self.emit(Op::JumpIfEmptyPop(0));
                    self.emit(Op::LoadDynamic(dynamic));
                    let end = self.emit(Op::Jump(0));
                    self.patch(fallback);
                    self.load_static(*variable, false);
                    self.patch(end);
                }
            },
            Target::Member(name) => {
                self.emit(Op::Dup);
                let site = self.site(*name);
                self.emit(Op::GetProperty(site));
            }
            Target::Index => {
                self.emit(Op::PrepareIndex);
                self.emit(Op::Dup2);
                self.emit(Op::GetIndex);
            }
            Target::Private => {
                self.emit(Op::Dup2);
                self.emit(Op::GetPrivate);
            }
            Target::Super => {
                // this key base -> this key base (this key base)
                let slot = self.new_locals(3)?;
                for i in (0..3).rev() {
                    self.emit(Op::StoreLocal(slot + i));
                }
                self.emit(Op::LoadLocal(slot + 1));
                self.emit(Op::ToPropertyKey);
                self.emit(Op::StoreLocal(slot + 1));
                for _ in 0..2 {
                    for i in 0..3 {
                        self.emit(Op::LoadLocal(slot + i));
                    }
                }
                self.emit(Op::GetSuper);
            }
        }
        Ok(())
    }

    /// Drops what `prepare_target` pushed, keeping the value above it.
    pub(super) fn drop_target(&mut self, target: &Target) {
        let count = match target {
            Target::Declared(_) => 0,
            Target::Variable(variable) => usize::from(variable.dynamic.is_some()),
            Target::Member(_) => 1,
            Target::Index | Target::Private => 2,
            Target::Super => 3,
        };
        for _ in 0..count {
            self.emit(Op::Nip);
        }
    }

    pub(super) fn is_plain_local(&self, variable: &Variable) -> bool {
        variable.dynamic.is_none()
            && !variable.needs_check
            && matches!(
                variable.kind,
                Some(
                    BindingKind::Var
                        | BindingKind::Let
                        | BindingKind::Param
                        | BindingKind::Function
                        | BindingKind::CatchParam
                )
            )
            && matches!(variable.place, super::variable::Place::Local(_))
    }
}
