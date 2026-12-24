use super::control::Exit;
use super::pattern::Bind;
use super::switch::Switch;
use super::*;

impl Compiler<'_> {
    pub(super) fn statements(&mut self, body: &[StmtId]) -> Result<()> {
        body.iter().try_for_each(|s| self.statement(*s, &[]))
    }

    /// Statements in a scope that the caller has entered. `using` declarations
    /// among them are disposed of at the end.
    pub(super) fn scope_body(&mut self, body: &[StmtId]) -> Result<()> {
        self.hoist_functions(body)?;
        self.with_disposal(uses_disposal(self.ast, body), |c| c.statements(body))
    }

    /// Runs `body` with a stack for `using` values, if there are any. `kind` is
    /// whether some of them are `await using`.
    pub(super) fn with_disposal(
        &mut self,
        kind: Option<VarKind>,
        body: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        if kind.is_none() {
            return body(self);
        }
        let stack = self.new_local()?;
        self.emit(Op::NewDisposableStack);
        self.emit(Op::StoreLocal(stack));
        let outer = self.unit.disposables.replace(stack);
        self.with_finally(body, |c, slot| {
            // The dispose instructions want the stack right before the completion.
            let first = c.new_locals(3)?;
            for (from, to) in [(stack, first), (slot, first + 1), (slot + 1, first + 2)] {
                c.emit(Op::LoadLocal(from));
                c.emit(Op::StoreLocal(to));
            }
            let start = c.here();
            c.emit(Op::DisposeStep(first));
            let done = c.emit(Op::JumpIfEmptyPop(0));
            let handler = c.emit(Op::PushTry(0));
            c.emit(Op::Await);
            c.emit(Op::Pop);
            c.emit(Op::PopTry);
            c.emit(Op::Loop(start));
            c.patch(handler);
            c.emit(Op::DisposeError(first));
            // What was to be awaited.
            c.emit(Op::Pop);
            c.emit(Op::Loop(start));
            c.patch(done);
            for (from, to) in [(first + 1, slot), (first + 2, slot + 1)] {
                c.emit(Op::LoadLocal(from));
                c.emit(Op::StoreLocal(to));
            }
            Ok(())
        })?;
        self.unit.disposables = outer;
        Ok(())
    }

    /// The completion value of a compound statement starts out as undefined.
    fn reset_completion(&mut self) {
        if let Some(slot) = self.unit.completion {
            self.emit(Op::Undefined);
            self.emit(Op::StoreLocal(slot));
        }
    }

    pub(super) fn statement(&mut self, id: StmtId, labels: &[Name]) -> Result<()> {
        self.check_depth()?;
        let ast = self.ast;
        self.at(ast.stmt_at(id));
        match &ast[id] {
            Stmt::Empty => {}
            Stmt::Expr(e) => match self.unit.completion {
                Some(slot) => {
                    self.expr(*e)?;
                    self.emit(Op::StoreLocal(slot));
                }
                None => self.expr_void(*e)?,
            },
            Stmt::Declare { kind, declarations } => self.declare(*kind, declarations)?,
            Stmt::Function { function, annex_b } => {
                if *annex_b && let Some(name) = ast[*function].name {
                    self.load(name, u32::MAX);
                    let mut variable = self.lookup_function_level(name);
                    self.prepare_assign(&mut variable);
                    if variable.dynamic.is_some() {
                        self.emit(Op::Swap);
                    }
                    self.assign_variable(variable);
                }
            }
            Stmt::Class(class) => {
                self.class(*class, NameHint::None)?;
                match ast[*class].name {
                    Some(name) => self.initialize(name),
                    None => {
                        self.emit(Op::Pop);
                    }
                }
            }
            Stmt::Return(value) => {
                match value {
                    Some(e) => {
                        self.expr(*e)?;
                        let function = &ast[self.unit.id.unwrap_or(FunctionId(0))];
                        if function.is_async && function.is_generator {
                            self.emit(Op::Await);
                        }
                    }
                    None => {
                        self.emit(Op::Undefined);
                    }
                }
                self.return_value()?;
            }
            Stmt::If { test, consequent, alternate } => {
                self.reset_completion();
                let otherwise = self.branch(*test, false)?;
                self.statement(*consequent, &[])?;
                if let Some(alternate) = alternate {
                    let end = self.emit(Op::Jump(0));
                    self.patch_all(otherwise);
                    self.statement(*alternate, &[])?;
                    self.patch(end);
                } else {
                    self.patch_all(otherwise);
                }
            }
            Stmt::For { scope, init, test, update, body } => {
                self.reset_completion();
                self.enter_scope(*scope)?;
                let using = match init {
                    ForInit::Declaration(s) => uses_disposal(ast, &[*s]),
                    _ => None,
                };
                self.with_disposal(using, |c| c.for_loop(*scope, init, *test, *update, *body, labels))?;
                self.leave_scope(*scope);
            }
            Stmt::ForIn { scope, target, object, body } => {
                self.reset_completion();
                self.for_in(*scope, *target, *object, *body, labels)?;
            }
            Stmt::ForOf { scope, target, iterable, body, is_await } => {
                self.reset_completion();
                self.for_of(*scope, *target, *iterable, *body, *is_await, labels)?;
            }
            Stmt::While { test, body } => {
                self.reset_completion();
                let start = self.here();
                let exits = self.branch(*test, false)?;
                let breaks = self.loop_body(*body, labels)?;
                self.emit(Op::Loop(start));
                self.patch_all(exits);
                self.patch_all(breaks);
            }
            Stmt::DoWhile { body, test } => {
                self.reset_completion();
                let start = self.here();
                let breaks = self.loop_body(*body, labels)?;
                let exits = self.branch(*test, false)?;
                self.emit(Op::Loop(start));
                self.patch_all(exits);
                self.patch_all(breaks);
            }
            Stmt::Break(label) => self.exit(Exit::Break(*label))?,
            Stmt::Continue(label) => self.exit(Exit::Continue(*label))?,
            Stmt::Throw(e) => {
                self.expr(*e)?;
                self.at(ast.stmt_at(id));
                self.emit(Op::Throw);
            }
            Stmt::Try { block, catch, finalizer } => {
                self.reset_completion();
                self.try_statement(*block, *catch, *finalizer)?;
            }
            Stmt::Switch { scope, discriminant, cases } => {
                self.reset_completion();
                self.switch(*scope, *discriminant, cases)?;
            }
            Stmt::Labeled(label, body) => {
                let mut all = labels.to_vec();
                all.push(*label);
                let is_loop = matches!(
                    ast[*body],
                    Stmt::For { .. }
                        | Stmt::ForIn { .. }
                        | Stmt::ForOf { .. }
                        | Stmt::While { .. }
                        | Stmt::DoWhile { .. }
                        | Stmt::Labeled(..)
                );
                if is_loop {
                    self.statement(*body, &all)?;
                } else {
                    self.push_break(all, false);
                    self.statement(*body, &[])?;
                    self.pop_break();
                }
            }
            Stmt::Block { scope, body } => {
                self.enter_scope(*scope)?;
                self.scope_body(body)?;
                self.leave_scope(*scope);
            }
            Stmt::With { scope, object, body } => {
                self.reset_completion();
                self.expr(*object)?;
                self.emit(Op::ToObject);
                self.enter_scope(*scope)?;
                self.emit(Op::StoreEnv { depth: 0, slot: 0 });
                self.statement(*body, &[])?;
                self.leave_scope(*scope);
            }
            Stmt::ExportDefault(e) => {
                self.named_expr(*e, NameHint::Static(Name::DEFAULT))?;
                self.initialize(Name::DEFAULT_EXPORT);
            }
        }
        Ok(())
    }

    fn declare(&mut self, kind: VarKind, declarations: &[(PatternId, Option<ExprId>)]) -> Result<()> {
        let ast = self.ast;
        for (pattern, value) in declarations {
            let hint = self.name_of_pattern(*pattern);
            self.at(ast.pattern_at(*pattern));
            match (kind, value, &ast[*pattern]) {
                (VarKind::Var, None, _) => {}
                (VarKind::Var, Some(value), Pattern::Binding(name)) => {
                    let mut variable = self.lookup(*name, u32::MAX);
                    self.prepare_assign(&mut variable);
                    self.named_expr(*value, hint)?;
                    self.assign_variable(variable);
                }
                (VarKind::Var, Some(value), _) => {
                    self.expr(*value)?;
                    self.bind(*pattern, Bind::Assign)?;
                }
                (VarKind::Using | VarKind::AwaitUsing, Some(value), _) => {
                    self.named_expr(*value, hint)?;
                    self.add_disposable(kind);
                    self.bind(*pattern, Bind::Initialize)?;
                }
                (_, Some(value), _) => {
                    self.named_expr(*value, hint)?;
                    self.bind(*pattern, Bind::Initialize)?;
                }
                (_, None, _) => {
                    self.emit(Op::Undefined);
                    self.bind(*pattern, Bind::Initialize)?;
                }
            }
        }
        Ok(())
    }

    /// `value -> value`
    fn add_disposable(&mut self, kind: VarKind) {
        if let Some(slot) = self.unit.disposables {
            self.emit(Op::Dup);
            self.emit(Op::AddDisposable { slot, is_async: kind == VarKind::AwaitUsing });
        }
    }

    pub(super) fn push_break(&mut self, labels: Vec<Name>, unlabeled: bool) {
        self.unit.control.push(Control::Break { labels, unlabeled, jumps: Vec::new() });
    }

    pub(super) fn pop_break(&mut self) {
        let jumps = self.take_jumps();
        self.patch_all(jumps);
    }

    fn take_jumps(&mut self) -> Vec<usize> {
        match self.unit.control.pop() {
            Some(Control::Break { jumps, .. } | Control::Continue { jumps, .. }) => jumps,
            _ => unreachable!("controls are pushed and popped in pairs"),
        }
    }

    /// Compiles a body that `continue` leaves at its end. Returns the `break` jumps.
    fn loop_body(&mut self, body: StmtId, labels: &[Name]) -> Result<Vec<usize>> {
        self.push_break(labels.to_vec(), true);
        self.unit.control.push(Control::Continue { labels: labels.to_vec(), jumps: Vec::new() });
        self.statement(body, &[])?;
        self.pop_break();
        Ok(self.take_jumps())
    }

    fn for_loop(
        &mut self,
        scope: ScopeId,
        init: &ForInit,
        test: Option<ExprId>,
        update: Option<ExprId>,
        body: StmtId,
        labels: &[Name],
    ) -> Result<()> {
        let mut per_iteration = false;
        match init {
            ForInit::None => {}
            ForInit::Expr(e) => self.expr_void(*e)?,
            ForInit::Declaration(s) => {
                self.statement(*s, &[])?;
                // Constants cannot change, so iterations can share them.
                per_iteration = self.ast[scope].has_environment()
                    && matches!(self.ast[*s], Stmt::Declare { kind: VarKind::Let, .. });
            }
        }
        if per_iteration {
            self.emit(Op::CopyEnv);
        }
        let start = self.here();
        let exits = match test {
            Some(test) => self.branch(test, false)?,
            None => Vec::new(),
        };
        let breaks = self.loop_body(body, labels)?;
        if per_iteration {
            self.emit(Op::CopyEnv);
        }
        if let Some(update) = update {
            self.expr_void(update)?;
        }
        self.emit(Op::Loop(start));
        self.patch_all(exits);
        self.patch_all(breaks);
        Ok(())
    }

    /// Evaluates the subject of `for-in` or `for-of`, where the loop's
    /// variables are visible but not usable yet.
    fn for_subject(&mut self, scope: ScopeId, subject: ExprId) -> Result<()> {
        let observable =
            self.ast[scope].has_environment() || self.ast[scope].bindings.iter().any(|b| b.needs_check);
        if !observable {
            return self.expr(subject);
        }
        self.enter_scope(scope)?;
        self.expr(subject)?;
        self.leave_scope(scope);
        Ok(())
    }

    /// Stores the next value of a loop, which is on the stack.
    fn bind_iteration(&mut self, target: ForTarget) -> Result<()> {
        match target {
            ForTarget::Assign(pattern) => self.bind(pattern, Bind::Assign),
            ForTarget::Declare { kind: VarKind::Var, pattern, .. } => self.bind(pattern, Bind::Assign),
            ForTarget::Declare { kind, pattern, .. } => {
                if matches!(kind, VarKind::Using | VarKind::AwaitUsing) {
                    self.add_disposable(kind);
                }
                self.bind(pattern, Bind::Initialize)
            }
        }
    }

    fn for_in(
        &mut self,
        scope: ScopeId,
        target: ForTarget,
        object: ExprId,
        body: StmtId,
        labels: &[Name],
    ) -> Result<()> {
        if let ForTarget::Declare { pattern, initializer: Some(value), .. } = target {
            self.declare(VarKind::Var, &[(pattern, Some(value))])?;
        }
        self.for_subject(scope, object)?;
        let slot = self.new_local()?;
        self.emit(Op::GetForIn(slot));
        self.push_break(labels.to_vec(), true);
        let start = self.here();
        let done = self.emit(Op::ForInStep { slot: slot as u16, target: 0 });
        self.unit.control.push(Control::Continue { labels: labels.to_vec(), jumps: Vec::new() });
        self.enter_scope(scope)?;
        self.bind_iteration(target)?;
        self.statement(body, &[])?;
        self.leave_scope(scope);
        self.pop_break();
        self.emit(Op::Loop(start));
        self.patch(done);
        self.pop_break();
        Ok(())
    }

    fn for_of(
        &mut self,
        scope: ScopeId,
        target: ForTarget,
        iterable: ExprId,
        body: StmtId,
        is_await: bool,
        labels: &[Name],
    ) -> Result<()> {
        self.for_subject(scope, iterable)?;
        let slot = self.new_locals(3)?;
        self.at(self.ast.expr_at(iterable));
        self.emit(if is_await { Op::GetAsyncIterator(slot) } else { Op::GetIterator(slot) });
        self.push_break(labels.to_vec(), true);
        let mut done = 0;
        self.with_iterator(slot, is_await, |c| {
            let start = c.here();
            if is_await {
                c.emit(Op::IteratorNext(slot));
                c.emit(Op::Await);
                done = c.emit(Op::IteratorResult { slot: slot as u16, target: 0 });
            } else {
                done = c.emit(Op::IteratorStep { slot: slot as u16, target: 0 });
            }
            c.unit.control.push(Control::Continue { labels: labels.to_vec(), jumps: Vec::new() });
            c.enter_scope(scope)?;
            let using = match target {
                ForTarget::Declare { kind: kind @ (VarKind::Using | VarKind::AwaitUsing), .. } => Some(kind),
                _ => None,
            };
            c.with_disposal(using, |c| {
                c.bind_iteration(target)?;
                c.statement(body, &[])
            })?;
            c.leave_scope(scope);
            c.pop_break();
            c.emit(Op::Loop(start));
            c.patch(done);
            Ok(())
        })?;
        self.pop_break();
        Ok(())
    }

    fn try_statement(
        &mut self,
        block: StmtId,
        catch: Option<Catch>,
        finalizer: Option<StmtId>,
    ) -> Result<()> {
        let Some(finalizer) = finalizer else { return self.try_catch(block, catch) };
        self.with_finally(
            |c| c.try_catch(block, catch),
            |c, _| {
                // The value of a normally finished `finally` does not count.
                let completion = c.unit.completion;
                let saved = match completion {
                    Some(slot) => {
                        let saved = c.new_local()?;
                        c.emit(Op::LoadLocal(slot));
                        c.emit(Op::StoreLocal(saved));
                        c.reset_completion();
                        Some((slot, saved))
                    }
                    None => None,
                };
                c.statement(finalizer, &[])?;
                if let Some((slot, saved)) = saved {
                    c.emit(Op::LoadLocal(saved));
                    c.emit(Op::StoreLocal(slot));
                }
                Ok(())
            },
        )
    }

    fn try_catch(&mut self, block: StmtId, catch: Option<Catch>) -> Result<()> {
        let Some(catch) = catch else { return self.statement(block, &[]) };
        let handler = self.emit(Op::PushTry(0));
        self.unit.control.push(Control::Handler);
        self.statement(block, &[])?;
        self.unit.control.pop();
        self.emit(Op::PopTry);
        let end = self.emit(Op::Jump(0));
        self.patch(handler);
        self.reset_completion();
        self.enter_scope(catch.scope)?;
        match catch.parameter {
            Some(pattern) => self.bind(pattern, Bind::Initialize)?,
            None => {
                self.emit(Op::Pop);
            }
        }
        self.statement(catch.body, &[])?;
        self.leave_scope(catch.scope);
        self.patch(end);
        Ok(())
    }

    fn switch(&mut self, scope: ScopeId, discriminant: ExprId, cases: &[Case]) -> Result<()> {
        let value = self.new_local()?;
        self.expr(discriminant)?;
        self.emit(Op::StoreLocal(value));
        self.push_break(Vec::new(), true);
        self.enter_scope(scope)?;
        let all: Vec<StmtId> = cases.iter().flat_map(|c| c.body.iter().copied()).collect();
        self.hoist_functions(&all)?;
        let mut entries = vec![0; cases.len()];
        // The table finds constants, and whatever comes after them is compared.
        let table = self.unit.switches.len();
        let mut in_table = 0;
        if let Some((switch, count)) = Switch::new(self.ast, cases) {
            self.unit.switches.push(switch);
            self.emit(Op::Switch { value: value as u16, table: table as u32 });
            in_table = count;
        }
        for (index, case) in cases.iter().enumerate().skip(in_table) {
            let Some(test) = case.test else { continue };
            self.emit(Op::LoadLocal(value));
            self.expr(test)?;
            self.emit(Op::StrictEq);
            entries[index] = self.emit(Op::JumpIfTrue(0));
        }
        let default = cases.iter().position(|c| c.test.is_none());
        let no_match = self.emit(Op::Jump(0));
        for (index, case) in cases.iter().enumerate() {
            if index < in_table {
                let here = self.here();
                self.unit.switches[table].targets[index] = here;
            }
            if Some(index) == default {
                self.patch(no_match);
            } else if index >= in_table {
                self.patch(entries[index]);
            }
            self.statements(&case.body)?;
        }
        if default.is_none() {
            self.patch(no_match);
        }
        self.leave_scope(scope);
        self.pop_break();
        Ok(())
    }
}

/// Whether a statement list declares `using` variables, and if any are `await using`.
pub(super) fn uses_disposal(ast: &Ast, body: &[StmtId]) -> Option<VarKind> {
    let mut found = None;
    for stmt in body {
        match &ast[*stmt] {
            Stmt::Declare { kind: VarKind::AwaitUsing, .. } => return Some(VarKind::AwaitUsing),
            Stmt::Declare { kind: VarKind::Using, .. } => found = Some(VarKind::Using),
            _ => {}
        }
    }
    found
}
