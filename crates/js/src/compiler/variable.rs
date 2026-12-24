//! Loading and storing variables, wherever they live.

use super::code::Dynamic;
use super::*;
use crate::syntax::scope::{Binding, BindingKind, ScopeKind};

pub(super) const OUTSIDE: FunctionId = crate::syntax::OUTSIDE;

#[derive(Clone, Copy, Debug)]
pub(super) enum Place {
    Local(u32),
    Environment { depth: u16, slot: u32 },
    Global,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Variable {
    pub name: Name,
    pub place: Place,
    pub kind: Option<BindingKind>,
    /// This use could come before the declaration.
    pub needs_check: bool,
    /// `with` and `eval` scopes to search first, as an index into `Unit::dynamic`.
    pub dynamic: Option<u32>,
}

impl Compiler<'_> {
    pub(super) fn is_strict(&self) -> bool {
        self.unit.class_head || self.unit.id.is_some_and(|f| self.ast[f].strict)
    }

    /// Finds `name` as seen from source offset `at`.
    pub(super) fn lookup(&mut self, name: Name, at: u32) -> Variable {
        self.lookup_where(name, at, |_| true)
    }

    /// The variable outside of the current block that Annex B gives a block function.
    pub(super) fn lookup_function_level(&mut self, name: Name) -> Variable {
        self.lookup_where(name, u32::MAX, |kind| {
            !matches!(kind, ScopeKind::Block | ScopeKind::Catch | ScopeKind::SimpleCatch | ScopeKind::With)
        })
    }

    fn lookup_where(&mut self, name: Name, at: u32, visible: impl Fn(ScopeKind) -> bool) -> Variable {
        let ast = self.ast;
        let mut next = Some(self.scope);
        let mut depth = 0;
        let mut hoisted = false;
        let mut scopes = Vec::new();
        let mut found = None;
        while let Some(id) = next {
            let scope = &ast[id];
            if !visible(scope.kind) {
                // Skipped.
            } else if scope.is_dynamic() {
                scopes.push((depth, scope.kind == ScopeKind::With));
            } else if let Some(index) = scope.find(name)
                && !crate::syntax::lives_elsewhere(ast, scope, scope.bindings[index].kind)
            {
                let binding = &scope.bindings[index];
                let place = if binding.captured {
                    Place::Environment { depth, slot: binding.slot }
                } else {
                    Place::Local(self.unit.locals.get(&(id, index as u32)).copied().unwrap_or(0))
                };
                found = Some((place, binding.kind, self.needs_check(binding, scope.function, hoisted, at)));
                break;
            }
            depth += u16::from(scope.has_environment());
            if scope.kind == ScopeKind::Function && scope.function != OUTSIDE {
                hoisted |= ast[scope.function].is_hoisted.get();
            }
            next = scope.parent;
        }
        let dynamic = (!scopes.is_empty()).then(|| {
            let name = self.atom(name);
            self.unit.dynamic.push(Dynamic { name, scopes, assigns_global: false });
            self.unit.dynamic.len() as u32 - 1
        });
        match found {
            Some((place, kind, needs_check)) => {
                Variable { name, place, kind: Some(kind), needs_check, dynamic }
            }
            None => Variable { name, place: Place::Global, kind: None, needs_check: false, dynamic },
        }
    }

    fn needs_check(&self, binding: &Binding, function: FunctionId, hoisted: bool, at: u32) -> bool {
        let early = at < binding.declared_at;
        match binding.kind {
            BindingKind::Param => {
                early && function != OUTSIDE && self.ast[function].body_scope != self.ast[function].scope
            }
            kind if kind.has_dead_zone() => function == OUTSIDE || hoisted || early,
            _ => false,
        }
    }

    pub(super) fn load(&mut self, name: Name, at: u32) {
        let variable = self.lookup(name, at);
        self.load_variable(variable, false);
    }

    /// Pushes the value. With `quiet`, an undeclared global is undefined.
    pub(super) fn load_variable(&mut self, variable: Variable, quiet: bool) {
        let Some(dynamic) = variable.dynamic else { return self.load_static(variable, quiet) };
        self.emit(Op::ResolveDynamic(dynamic));
        let fallback = self.emit(Op::JumpIfEmptyPop(0));
        self.emit(Op::LoadDynamic(dynamic));
        let end = self.emit(Op::Jump(0));
        self.patch(fallback);
        self.load_static(variable, quiet);
        self.patch(end);
    }

    pub(super) fn load_static(&mut self, variable: Variable, quiet: bool) {
        match variable.place {
            Place::Local(slot) => {
                self.emit(Op::LoadLocal(slot));
            }
            Place::Environment { depth, slot } if variable.kind == Some(BindingKind::Import) => {
                self.emit(Op::LoadReference { depth, slot });
                let name = self.name_index(variable.name);
                self.emit(Op::CheckInitialized(name));
            }
            Place::Environment { depth, slot } => {
                self.emit(Op::LoadEnv { depth, slot });
            }
            Place::Global => {
                let site = self.site(variable.name);
                self.emit(if quiet { Op::LoadGlobalOrUndefined(site) } else { Op::LoadGlobal(site) });
            }
        }
        if variable.needs_check {
            let name = self.name_index(variable.name);
            self.emit(Op::CheckInitialized(name));
        }
    }

    /// Pops a value into a variable that is being declared.
    pub(super) fn initialize(&mut self, name: Name) {
        let variable = self.lookup(name, u32::MAX);
        self.store_place(variable);
    }

    pub(super) fn store_place(&mut self, variable: Variable) {
        match variable.place {
            Place::Local(slot) => {
                self.emit(Op::StoreLocal(slot));
            }
            Place::Environment { depth, slot } => {
                self.emit(Op::StoreEnv { depth, slot });
            }
            Place::Global => {
                let ast = self.ast;
                let is_lexical = ast[FunctionId(0)].kind == FunctionKind::Script
                    && self.unit.id == Some(FunctionId(0))
                    && ast[ast[FunctionId(0)].scope]
                        .get(variable.name)
                        .is_some_and(|b| b.kind.has_dead_zone());
                if is_lexical {
                    let name = self.name_index(variable.name);
                    self.emit(Op::InitGlobalLexical(name));
                } else {
                    let site = self.site(variable.name);
                    self.emit(Op::StoreGlobal(site));
                }
            }
        }
    }

    /// Pops a value and assigns it, ignoring `with` scopes.
    pub(super) fn assign_static(&mut self, variable: Variable) {
        if variable.needs_check {
            self.load_static(variable, false);
            self.emit(Op::Pop);
        }
        let strict = self.is_strict();
        match variable.kind {
            Some(kind) if kind.is_immutable() => {
                let name = self.name_index(variable.name);
                self.emit(Op::ThrowConstant(name));
            }
            Some(BindingKind::FunctionName) if strict => {
                let name = self.name_index(variable.name);
                self.emit(Op::ThrowConstant(name));
            }
            Some(BindingKind::FunctionName) => {
                self.emit(Op::Pop);
            }
            None => {
                let site = self.site(variable.name);
                self.emit(Op::StoreGlobal(site));
            }
            _ => self.store_place(variable),
        }
    }

    /// Before evaluating what is assigned: finds the `with` object, if any.
    pub(super) fn prepare_assign(&mut self, variable: &mut Variable) {
        let strict = self.is_strict();
        let is_declared = self.ast[self.ast[FunctionId(0)].scope].get(variable.name).is_some();
        if variable.kind.is_none() && strict && !is_declared {
            let index = variable.dynamic.unwrap_or_else(|| {
                let name = self.atom(variable.name);
                self.unit.dynamic.push(Dynamic { name, scopes: Vec::new(), assigns_global: true });
                self.unit.dynamic.len() as u32 - 1
            });
            self.unit.dynamic[index as usize].assigns_global = true;
            variable.dynamic = Some(index);
        }
        if let Some(dynamic) = variable.dynamic {
            self.emit(Op::ResolveDynamic(dynamic));
        }
    }

    /// Pops a value and assigns it. `prepare_assign` came before the value.
    pub(super) fn assign_variable(&mut self, variable: Variable) {
        let Some(dynamic) = variable.dynamic else { return self.assign_static(variable) };
        let fallback = self.emit(Op::JumpIfBaseEmpty(0));
        self.emit(Op::StoreDynamic(dynamic));
        let end = self.emit(Op::Jump(0));
        self.patch(fallback);
        self.assign_static(variable);
        self.patch(end);
    }

    /// Pushes `this`, wherever the enclosing function keeps it.
    pub(super) fn load_this(&mut self) {
        let Some((id, function)) = self.this_scope() else {
            // The top level, or an arrow function there.
            if self.unit.id == Some(FunctionId(0)) {
                self.emit(Op::LoadThis);
            } else if self.ast[FunctionId(0)].kind == FunctionKind::Module {
                self.emit(Op::Undefined);
            } else {
                self.emit(Op::LoadGlobalThis);
            }
            return;
        };
        let derived = function == OUTSIDE || self.ast[function].kind == FunctionKind::DerivedConstructor;
        if self.ast[id].get(Name::THIS_BINDING).is_some() && (derived || Some(function) != self.unit.id) {
            self.load_internal(Name::THIS_BINDING);
            if derived {
                self.emit(Op::CheckThis);
            }
        } else {
            self.emit(Op::LoadThis);
        }
    }

    /// Pushes `new.target` or the function that `super` refers to.
    pub(super) fn load_from_function(&mut self, name: Name, own: Op) {
        match self.this_scope() {
            Some((_, function)) if Some(function) != self.unit.id => self.load_internal(name),
            _ => {
                self.emit(own);
            }
        }
    }

    fn load_internal(&mut self, name: Name) {
        let variable = self.lookup(name, u32::MAX);
        self.load_static(Variable { dynamic: None, ..variable }, false);
    }

    /// The scope of the innermost function that is not an arrow.
    pub(super) fn this_scope(&self) -> Option<(ScopeId, FunctionId)> {
        let mut next = Some(self.scope);
        while let Some(id) = next {
            let scope = &self.ast[id];
            if scope.kind == ScopeKind::Function
                && (scope.function == OUTSIDE || !self.ast[scope.function].is_arrow())
            {
                return Some((id, scope.function));
            }
            next = scope.parent;
        }
        None
    }

    // Scopes.

    /// Starts using a scope: makes room for its bindings and enters its environment.
    pub(super) fn enter_scope(&mut self, id: ScopeId) -> Result<()> {
        let scope = &self.ast[id];
        self.scope = id;
        for (index, binding) in scope.bindings.iter().enumerate() {
            if binding.captured
                || self.unit.locals.contains_key(&(id, index as u32))
                || crate::syntax::lives_elsewhere(self.ast, scope, binding.kind)
            {
                continue;
            }
            let slot = self.new_local()?;
            self.unit.locals.insert((id, index as u32), slot);
        }
        for (index, binding) in scope.bindings.iter().enumerate() {
            let starts_empty = binding.needs_check
                && (binding.kind.has_dead_zone() || binding.kind == BindingKind::Param)
                || binding.name == Name::THIS_BINDING;
            if starts_empty
                && !binding.captured
                && let Some(slot) = self.unit.locals.get(&(id, index as u32)).copied()
            {
                self.emit(Op::Empty);
                self.emit(Op::StoreLocal(slot));
            }
        }
        if scope.has_environment() {
            let mut template = vec![Packed::UNDEFINED; scope.environment_size as usize];
            for binding in scope.bindings.iter().filter(|b| b.captured) {
                let checked = binding.needs_check
                    && (binding.kind.has_dead_zone() || binding.kind == BindingKind::Param);
                // Exported variables can be read by other modules at any time.
                let exported = scope.kind == ScopeKind::Module && binding.kind.has_dead_zone();
                if checked
                    || exported
                    || binding.name == Name::THIS_BINDING
                    || scope.visible_to_eval && binding.kind.has_dead_zone()
                {
                    template[binding.slot as usize] = Packed::EMPTY;
                }
            }
            self.unit.environments.push(template);
            let index = self.unit.environments.len() as u32 - 1;
            self.emit(Op::PushEnv(index));
            self.unit.control.push(Control::Environment);
        }
        Ok(())
    }

    /// Stops using a scope that `enter_scope` started.
    pub(super) fn leave_scope(&mut self, id: ScopeId) {
        if self.ast[id].has_environment() {
            self.emit(Op::PopEnv);
            self.unit.control.pop();
        }
        if let Some(parent) = self.ast[id].parent {
            self.scope = parent;
        }
    }

    /// Creates the functions a statement list declares, before it runs.
    pub(super) fn hoist_functions(&mut self, body: &[StmtId]) -> Result<()> {
        for stmt in body {
            let mut stmt = *stmt;
            while let Stmt::Labeled(_, inner) = self.ast[stmt] {
                stmt = inner;
            }
            if let Stmt::Function { function, .. } = self.ast[stmt] {
                let Some(name) = self.ast[function].name else { continue };
                self.at(self.ast.stmt_at(stmt));
                self.function_expression(function, NameHint::None)?;
                let kind = self.ast[self.scope].kind;
                match kind {
                    ScopeKind::Global => {
                        let name = self.name_index(name);
                        self.emit(Op::DeclareGlobalFunction(name));
                    }
                    ScopeKind::Eval if !self.ast[FunctionId(0)].strict => {
                        let mut variable = self.lookup(name, u32::MAX);
                        if matches!(variable.place, Place::Global) && variable.dynamic.is_none() {
                            let name = self.name_index(name);
                            self.emit(Op::DeclareGlobalFunction(name));
                        } else {
                            self.prepare_assign(&mut variable);
                            if variable.dynamic.is_some() {
                                self.emit(Op::Swap);
                            }
                            self.assign_variable(variable);
                        }
                    }
                    _ => self.initialize(name),
                }
            }
        }
        Ok(())
    }
}
