//! Connects uses of names to their declarations.
//!
//! The parser has already declared every name in its scope. This pass links the
//! scopes, finds out which bindings inner functions use, and numbers those, as
//! they have to live in heap environments instead of stack slots.

use super::SyntaxError;
use super::ast::*;
use super::names::Name;
use super::scope::{BindingKind, Scope, ScopeId, ScopeKind};
use crate::stack::StackLimit;

type Result = std::result::Result<(), SyntaxError>;

/// The function id of scopes that belong to the code around an `eval`.
pub const OUTSIDE: FunctionId = FunctionId(u32::MAX);

/// How the current function uses `arguments`, where that needs no object.
#[derive(Default)]
struct ArgumentsUses {
    places: Vec<(ScopeId, u32)>,
    /// Another variable in the function has the same name.
    is_ambiguous: bool,
    /// They are given to something called `apply`.
    is_applied: bool,
    /// The same, and the function goes on after it.
    is_applied_midway: bool,
    /// How many `try` statements are around the current place.
    tries: usize,
}

/// Resolves `ast`. `outer` is the scope around a direct `eval`, if any.
pub fn resolve(ast: &mut Ast, outer: Option<ScopeId>, stack: StackLimit) -> Result {
    let scopes = ast.take_scopes();
    let function_info = ast.functions().iter().map(|_| (false, None)).collect();
    let mut resolver = Resolver {
        ast,
        scopes,
        current: outer,
        function: FunctionId(0),
        function_info,
        arguments_uses: ArgumentsUses::default(),
        returned: None,
        stack,
    };
    let result = resolver.function(FunctionId(0));
    resolver.number_captured();
    let Resolver { scopes, function_info, .. } = resolver;
    ast.put_scopes(scopes);
    for (function, (is_hoisted, eval_vars)) in ast.functions().iter().zip(function_info) {
        function.is_hoisted.set(is_hoisted);
        function.eval_vars.set(eval_vars);
    }
    ast.finish();
    result
}

/// Whether a binding found in `scope` is really a property of the global
/// object or of the variables around a sloppy `eval`.
pub fn lives_elsewhere(ast: &Ast, scope: &Scope, kind: BindingKind) -> bool {
    match scope.kind {
        ScopeKind::Global => true,
        ScopeKind::Eval => {
            !ast[FunctionId(0)].strict && matches!(kind, BindingKind::Var | BindingKind::Function)
        }
        _ => false,
    }
}

struct Resolver<'a> {
    ast: &'a Ast,
    scopes: Vec<Scope>,
    current: Option<ScopeId>,
    function: FunctionId,
    /// `is_hoisted` and `eval_vars` of each function.
    function_info: Vec<(bool, Option<ScopeId>)>,
    arguments_uses: ArgumentsUses,
    /// What the `return` that is being looked at returns.
    returned: Option<ExprId>,
    stack: StackLimit,
}

impl Resolver<'_> {
    fn scope(&mut self, id: ScopeId) -> &mut Scope {
        &mut self.scopes[id.0 as usize]
    }

    fn enter(&mut self, id: ScopeId) {
        let (parent, function) = (self.current, self.function);
        let scope = self.scope(id);
        scope.parent = parent;
        scope.function = function;
        self.current = Some(id);
    }

    fn leave(&mut self, id: ScopeId) {
        // Not simply the parent, as an `eval` may have inserted a scope above.
        let mut parent = self.scope(id).parent;
        let function = self.scope(id).function;
        while let Some(p) = parent
            && self.scope(p).kind == ScopeKind::EvalVars
            && self.scope(p).function == function
        {
            parent = self.scope(p).parent;
        }
        self.current = parent;
    }

    fn check_depth(&self, at: u32) -> Result {
        if self.stack.is_exceeded() {
            return Err(SyntaxError::new("Program is nested too deeply", at));
        }
        Ok(())
    }

    fn number_captured(&mut self) {
        let strict = self.ast[FunctionId(0)].strict;
        for scope in &mut self.scopes {
            if scope.function == OUTSIDE {
                continue;
            }
            if scope.is_dynamic() {
                scope.environment_size = 1;
                continue;
            }
            for binding in &mut scope.bindings {
                binding.captured |= scope.visible_to_eval || binding.kind == BindingKind::Import;
                let elsewhere = scope.kind == ScopeKind::Global
                    || (scope.kind == ScopeKind::Eval
                        && !strict
                        && matches!(binding.kind, BindingKind::Var | BindingKind::Function));
                if binding.captured && !elsewhere {
                    binding.slot = scope.environment_size;
                    scope.environment_size += 1;
                }
            }
        }
    }

    // Uses of names.

    fn reference(&mut self, name: Name, at: u32) {
        self.use_name(name, at, false);
    }

    /// A use that gives the variable a value.
    fn assigned(&mut self, name: Name, at: u32) {
        self.use_name(name, at, true);
    }

    fn use_name(&mut self, name: Name, at: u32, assigns: bool) {
        let mut next = self.current;
        let mut hoisted = false;
        while let Some(id) = next {
            let ast = self.ast;
            let origin = self.function;
            let scope = &self.scopes[id.0 as usize];
            if scope.find(name).is_none() {
                self.declare_implicit(id, name);
            }
            let scope = &mut self.scopes[id.0 as usize];
            if let Some(index) = scope.find(name)
                && !lives_elsewhere(ast, scope, scope.bindings[index].kind)
            {
                let outside = scope.function == OUTSIDE;
                let same_function = scope.function == origin;
                let binding = &mut scope.bindings[index];
                binding.captured |= !same_function;
                binding.assigned |= assigns;
                binding.needs_check |= outside || hoisted || at < binding.declared_at;
                return;
            }
            next = scope.parent;
            // Leaving a declared function: it may run before what precedes it.
            if scope.kind == ScopeKind::Function && scope.function != OUTSIDE {
                hoisted |= self.function_info[scope.function.0 as usize].0;
            }
        }
    }

    /// Adds `arguments` or a function expression's own name on first use.
    fn declare_implicit(&mut self, id: ScopeId, name: Name) {
        let scope = &self.scopes[id.0 as usize];
        if scope.kind != ScopeKind::Function || scope.function == OUTSIDE {
            return;
        }
        let function_id = scope.function;
        let function = &self.ast[function_id];
        if name == Name::ARGUMENTS && !function.is_arrow() && function.kind != FunctionKind::ClassInit {
            let mapped = !function.strict && function.has_simple_params(self.ast);
            let scope = self.scope(id);
            scope.declare(name, BindingKind::Var, 0);
            if mapped {
                // `arguments[0]` and the parameter are the same variable.
                for binding in &mut scope.bindings {
                    binding.captured |= binding.kind == BindingKind::Param;
                }
            }
        } else if function.binds_own_name && function.name == Some(name) {
            // The body's own declarations of that name hide it.
            self.scope(id).declare(name, BindingKind::FunctionName, 0);
        }
    }

    /// Notes a use of `arguments` that needs no object. Says if it is another
    /// variable, or if there is an object anyway.
    fn use_arguments(&mut self, what: ArgumentsUse, used: ExprId) -> bool {
        let mut next = self.current;
        while let Some(id) = next {
            let scope = &self.scopes[id.0 as usize];
            if scope.function != self.function || scope.function == OUTSIDE || scope.kind == ScopeKind::With {
                return false;
            }
            if scope.find(Name::ARGUMENTS).is_some() {
                self.arguments_uses.is_ambiguous = true;
                return false;
            }
            if scope.kind == ScopeKind::Function {
                if !matches!(
                    self.ast[scope.function].kind,
                    FunctionKind::Normal
                        | FunctionKind::Method
                        | FunctionKind::Getter
                        | FunctionKind::Setter
                        | FunctionKind::Constructor
                        | FunctionKind::DerivedConstructor
                ) {
                    return false;
                }
                let Some(current) = self.current else { return false };
                let is_last =
                    self.arguments_uses.tries == 0 && self.returned.is_some_and(|e| self.ends_with(e, used));
                let uses = &mut self.arguments_uses;
                uses.places.push((current, self.ast.expr_at(used)));
                if let ArgumentsUse::Apply(_) = what {
                    uses.is_applied = true;
                    uses.is_applied_midway |= !is_last;
                }
                return true;
            }
            next = scope.parent;
        }
        false
    }

    /// Whether the value of an expression is that of a part of it, which is then
    /// the last thing that it does.
    fn ends_with(&self, whole: ExprId, part: ExprId) -> bool {
        let mut whole = self.ast.unparenthesized(whole);
        loop {
            if whole == part {
                return true;
            }
            whole = self.ast.unparenthesized(match &self.ast[whole] {
                Expr::Conditional(_, yes, no) => {
                    if self.ast.unparenthesized(*yes) == part {
                        return true;
                    }
                    *no
                }
                Expr::Logical(_, _, right) => *right,
                _ => return false,
            });
        }
    }

    /// Decides at the end of a function whether its `arguments` have to be an object.
    fn settle_arguments(&mut self, id: FunctionId, uses: &ArgumentsUses) {
        if uses.places.is_empty() {
            return;
        }
        let ast = self.ast;
        let function = &ast[id];
        let scope = self.scope(function.scope);
        let shares_params = !function.strict && function.has_simple_params(ast);
        // An `apply` that is not the usual one can change the parameters, which
        // matters if something reads them after that.
        let is_kept = |param: &PatternElement| match ast[param.target] {
            Pattern::Binding(name) => scope.get(name).is_some_and(|binding| {
                binding.kind == BindingKind::Param
                    && !binding.assigned
                    && !uses.is_applied_midway
                    && !(uses.is_applied && binding.captured)
            }),
            _ => false,
        };
        // Any other use has declared the variable by now.
        if !uses.is_ambiguous
            && scope.find(Name::ARGUMENTS).is_none()
            && (!shares_params || function.params.iter().all(is_kept))
        {
            function.reads_arguments_only.set(true);
            return;
        }
        for (scope, at) in &uses.places {
            let current = self.current.replace(*scope);
            self.reference(Name::ARGUMENTS, *at);
            self.current = current;
        }
    }

    /// The scope of the function that `this` belongs to, unless that is the
    /// top level, where it is known.
    fn this_scope(&self) -> Option<ScopeId> {
        let mut next = self.current;
        while let Some(id) = next {
            let scope = &self.scopes[id.0 as usize];
            if scope.kind == ScopeKind::Function
                && (scope.function == OUTSIDE || !self.ast[scope.function].is_arrow())
            {
                return Some(id);
            }
            next = scope.parent;
        }
        None
    }

    /// Notes a use of `this`, `new.target` or the running function, which arrow
    /// functions and `eval` take from the function around them.
    fn internal_reference(&mut self, name: Name) {
        let Some(id) = self.this_scope() else { return };
        let origin = self.function;
        let ast = self.ast;
        let scope = self.scope(id);
        let is_own = scope.function == origin;
        let derived = !(scope.function == OUTSIDE)
            && name == Name::THIS_BINDING
            && ast[scope.function].kind == FunctionKind::DerivedConstructor;
        if is_own && !derived {
            return;
        }
        let index = match scope.find(name) {
            Some(index) => index,
            None if scope.function == OUTSIDE => return,
            None => scope.declare(name, BindingKind::Internal, 0),
        };
        scope.bindings[index].captured |= !is_own;
    }

    fn direct_eval(&mut self) {
        // Everything an arrow function can see, `eval` can see.
        if let Some(id) = self.this_scope()
            && self.scope(id).function != OUTSIDE
        {
            for name in [Name::THIS_BINDING, Name::NEW_TARGET, Name::CALLEE] {
                if self.scope(id).find(name).is_none() {
                    self.scope(id).declare(name, BindingKind::Internal, 0);
                }
            }
            if self.scope(id).find(Name::ARGUMENTS).is_none() {
                self.declare_implicit(id, Name::ARGUMENTS);
            }
        }
        let mut next = self.current;
        while let Some(id) = next {
            let scope = self.scope(id);
            scope.visible_to_eval = true;
            next = scope.parent;
            let (kind, function) = (scope.kind, scope.function);
            if kind == ScopeKind::Function && function != OUTSIDE {
                if let Some(name) = self.ast[function].name
                    && self.scope(id).find(name).is_none()
                {
                    self.declare_implicit(id, name);
                }
                if function == self.function
                    && !self.ast[function].strict
                    && self.function_info[function.0 as usize].1.is_none()
                {
                    self.insert_eval_vars(id, function);
                }
            }
        }
    }

    fn insert_eval_vars(&mut self, inner: ScopeId, function: FunctionId) {
        let mut scope = Scope::new(ScopeKind::EvalVars, function);
        scope.parent = self.scope(inner).parent;
        self.scopes.push(scope);
        let id = ScopeId(self.scopes.len() as u32 - 1);
        self.scope(inner).parent = Some(id);
        self.function_info[function.0 as usize].1 = Some(id);
    }

    // The walk.

    fn function(&mut self, id: FunctionId) -> Result {
        let ast = self.ast;
        let function = &ast[id];
        self.check_depth(function.start)?;
        let outer = std::mem::replace(&mut self.function, id);
        let outer_uses = std::mem::take(&mut self.arguments_uses);
        let outer_returned = self.returned.take();
        self.enter(function.scope);
        for param in &function.params {
            match ast[param.target] {
                Pattern::Binding(name) => {
                    self.reference(name, u32::MAX);
                    param.default.map_or(Ok(()), |e| self.expr(e))?;
                }
                _ => self.pattern_element(*param)?,
            }
        }
        if let Some(rest) = function.rest {
            self.pattern(rest)?;
        }
        if function.body_scope != function.scope {
            self.enter(function.body_scope);
        }
        match &function.body {
            Body::Statements(body) => self.statements(body)?,
            Body::Expr(e) => self.expr(*e)?,
            Body::Fields(fields) => {
                for field in fields {
                    match field {
                        FieldInit::Field { name, value, at, decorated } => {
                            if let Some(decorated) = decorated {
                                self.reference(decorated.record, *at);
                            }
                            if let FieldName::Private(name) | FieldName::Computed(name) = name {
                                self.reference(*name, *at);
                            }
                            if let Some(value) = value {
                                self.expr(*value)?;
                            }
                        }
                        FieldInit::StaticBlock(block) => self.function(*block)?,
                        FieldInit::PrivateMethod { name, binding, .. } => {
                            self.reference(*name, u32::MAX);
                            self.reference(*binding, u32::MAX);
                        }
                        FieldInit::Added { record } => self.reference(*record, u32::MAX),
                    }
                }
            }
            Body::DefaultConstructor => {
                if function.kind == FunctionKind::DerivedConstructor {
                    self.internal_reference(Name::THIS_BINDING);
                }
            }
        }
        if function.kind == FunctionKind::DerivedConstructor {
            self.internal_reference(Name::THIS_BINDING);
        }
        if function.kind == FunctionKind::Module {
            for (_, local) in &ast.module.local_exports {
                let scope = self.scope(function.scope);
                if let Some(index) = scope.find(*local) {
                    scope.bindings[index].captured = true;
                }
            }
        }
        let uses = std::mem::replace(&mut self.arguments_uses, outer_uses);
        self.returned = outer_returned;
        self.settle_arguments(id, &uses);
        if function.body_scope != function.scope {
            self.leave(function.body_scope);
        }
        self.leave(function.scope);
        self.function = outer;
        Ok(())
    }

    fn class(&mut self, id: ClassId) -> Result {
        let ast = self.ast;
        let class = &ast[id];
        for decorator in &class.decorators {
            self.expr(*decorator)?;
        }
        self.enter(class.scope);
        if let Some(heritage) = class.heritage {
            self.expr(heritage)?;
        }
        self.function(class.constructor)?;
        for member in &class.members {
            match member {
                Member::Method { name, function, .. } => {
                    self.property_name(*name, class.start)?;
                    self.function(*function)?;
                }
                Member::PrivateMethod { name, function, binding, .. } => {
                    self.reference(*name, class.end);
                    self.reference(*binding, class.end);
                    self.function(*function)?;
                }
                Member::FieldKey { key, binding } => {
                    self.expr(*key)?;
                    self.reference(*binding, class.end);
                }
                Member::Accessor { name, storage, .. } => {
                    self.property_name(*name, class.start)?;
                    self.reference(*storage, class.end);
                }
                Member::Decorators(decorators) => {
                    for decorator in decorators {
                        self.expr(*decorator)?;
                    }
                }
                Member::DecoratedField { .. } => {}
            }
        }
        for init in [class.instance_init, class.static_init].into_iter().flatten() {
            self.function(init)?;
        }
        self.leave(class.scope);
        Ok(())
    }

    fn property_name(&mut self, name: PropertyName, at: u32) -> Result {
        match name {
            PropertyName::Static(_) => Ok(()),
            PropertyName::Computed(key) => self.expr(key),
            PropertyName::Private(name) => {
                self.reference(name, at);
                Ok(())
            }
        }
    }

    fn pattern_element(&mut self, element: PatternElement) -> Result {
        self.pattern(element.target)?;
        element.default.map_or(Ok(()), |e| self.expr(e))
    }

    fn pattern(&mut self, id: PatternId) -> Result {
        let ast = self.ast;
        self.check_depth(ast.pattern_at(id))?;
        match &ast[id] {
            // Declaring counts as a use at the binding's own position, after which it is valid.
            Pattern::Binding(name) => self.assigned(*name, u32::MAX),
            Pattern::Target(e) => self.place(*e)?,
            Pattern::Array { items, rest } => {
                for item in items.iter().flatten() {
                    self.pattern_element(*item)?;
                }
                if let Some(rest) = rest {
                    self.pattern(*rest)?;
                }
            }
            Pattern::Object { properties, rest } => {
                for (name, item) in properties {
                    self.property_name(*name, 0)?;
                    self.pattern_element(*item)?;
                }
                if let Some(rest) = rest {
                    self.pattern(*rest)?;
                }
            }
        }
        Ok(())
    }

    fn statements(&mut self, body: &[StmtId]) -> Result {
        body.iter().try_for_each(|s| self.stmt(*s))
    }

    fn stmt(&mut self, id: StmtId) -> Result {
        let ast = self.ast;
        self.check_depth(ast.stmt_at(id))?;
        match &ast[id] {
            Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Return(None) => {}
            Stmt::Return(Some(e)) => {
                self.returned = Some(*e);
                self.expr(*e)?;
            }
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::ExportDefault(e) => self.expr(*e)?,
            Stmt::Declare { declarations, .. } => {
                for (pattern, value) in declarations {
                    self.pattern(*pattern)?;
                    if let Some(value) = value {
                        self.expr(*value)?;
                    }
                }
            }
            Stmt::Function { function, .. } => {
                self.function_info[function.0 as usize].0 = true;
                if let Some(name) = ast[*function].name {
                    self.assigned(name, u32::MAX);
                }
                self.function(*function)?;
            }
            Stmt::Class(class) => {
                if let Some(name) = ast[*class].name {
                    self.reference(name, u32::MAX);
                }
                self.class(*class)?;
            }
            Stmt::If { test, consequent, alternate } => {
                self.expr(*test)?;
                self.stmt(*consequent)?;
                if let Some(alternate) = alternate {
                    self.stmt(*alternate)?;
                }
            }
            Stmt::For { scope, init, test, update, body } => {
                self.enter(*scope);
                match init {
                    ForInit::None => {}
                    ForInit::Expr(e) => self.expr(*e)?,
                    ForInit::Declaration(s) => self.stmt(*s)?,
                }
                for e in [test, update].into_iter().flatten() {
                    self.expr(*e)?;
                }
                self.stmt(*body)?;
                self.leave(*scope);
            }
            Stmt::ForIn { scope, target, object: subject, body }
            | Stmt::ForOf { scope, target, iterable: subject, body, .. } => {
                self.enter(*scope);
                match target {
                    ForTarget::Assign(pattern) => self.pattern(*pattern)?,
                    ForTarget::Declare { pattern, initializer, .. } => {
                        if let Some(value) = initializer {
                            self.expr(*value)?;
                        }
                        self.pattern(*pattern)?;
                    }
                }
                self.expr(*subject)?;
                self.stmt(*body)?;
                self.leave(*scope);
            }
            Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
                self.expr(*test)?;
                self.stmt(*body)?;
            }
            Stmt::Try { block, catch, finalizer } => {
                self.arguments_uses.tries += 1;
                self.stmt(*block)?;
                if let Some(catch) = catch {
                    self.enter(catch.scope);
                    if let Some(pattern) = catch.parameter {
                        self.pattern(pattern)?;
                    }
                    self.stmt(catch.body)?;
                    self.leave(catch.scope);
                }
                if let Some(finalizer) = finalizer {
                    self.stmt(*finalizer)?;
                }
                self.arguments_uses.tries -= 1;
            }
            Stmt::Switch { scope, discriminant, cases } => {
                self.expr(*discriminant)?;
                self.enter(*scope);
                for case in cases {
                    if let Some(test) = case.test {
                        self.expr(test)?;
                    }
                    self.statements(&case.body)?;
                }
                self.leave(*scope);
            }
            Stmt::Labeled(_, body) => self.stmt(*body)?,
            Stmt::Block { scope, body } => {
                self.enter(*scope);
                self.statements(body)?;
                self.leave(*scope);
            }
            Stmt::With { scope, object, body } => {
                self.expr(*object)?;
                self.enter(*scope);
                self.stmt(*body)?;
                self.leave(*scope);
            }
        }
        Ok(())
    }

    fn elements(&mut self, elements: &[Element]) -> Result {
        elements.iter().try_for_each(|e| match e {
            Element::Hole => Ok(()),
            Element::Expr(e) | Element::Spread(e) => self.expr(*e),
        })
    }

    fn expr(&mut self, id: ExprId) -> Result {
        self.walk(id, false)
    }

    /// Something to assign to.
    fn place(&mut self, id: ExprId) -> Result {
        if let Expr::Ident(name) = self.ast[self.ast.unparenthesized(id)] {
            self.assigned(name, self.ast.expr_at(id));
        }
        self.walk(id, true)
    }

    /// Whether more is done with the value of the expression than to read it is
    /// what `is_place` says: it is assigned to, deleted or called.
    fn walk(&mut self, mut id: ExprId, mut is_place: bool) -> Result {
        let ast = self.ast;
        self.check_depth(ast.expr_at(id))?;
        // Long operator and call chains lean left; follow them without recursion.
        loop {
            let at = ast.expr_at(id);
            let was_place = std::mem::take(&mut is_place);
            if !was_place
                && let Some(what) = ast.arguments_use(&ast[id])
                && self.use_arguments(what, id)
            {
                match what {
                    ArgumentsUse::Length => {}
                    ArgumentsUse::Element(index) => self.expr(index)?,
                    ArgumentsUse::Apply(this) => {
                        self.expr(this)?;
                        if let Expr::Call { callee, .. } = ast[id] {
                            id = callee;
                            is_place = true;
                            continue;
                        }
                    }
                }
                return Ok(());
            }
            match &ast[id] {
                Expr::Ident(name) => self.reference(*name, at),
                Expr::This => self.internal_reference(Name::THIS_BINDING),
                Expr::NewTarget => self.internal_reference(Name::NEW_TARGET),
                Expr::Null
                | Expr::Bool(_)
                | Expr::Number(_)
                | Expr::String(_)
                | Expr::BigInt(_)
                | Expr::Regex { .. }
                | Expr::ImportMeta
                | Expr::Yield { argument: None, .. } => {}
                Expr::Template(parts) => parts.exprs.iter().try_for_each(|e| self.expr(*e))?,
                Expr::TaggedTemplate(tag, parts) => {
                    parts.exprs.iter().try_for_each(|e| self.expr(*e))?;
                    id = *tag;
                    is_place = true;
                    continue;
                }
                Expr::Array(elements) => self.elements(elements)?,
                Expr::Object(properties) => {
                    for property in properties {
                        match property {
                            Property::Value { name, value, .. } => {
                                self.property_name(*name, at)?;
                                self.expr(*value)?;
                            }
                            Property::Method { name, function, .. } => {
                                self.property_name(*name, at)?;
                                self.function(*function)?;
                            }
                            Property::Spread(e) | Property::Proto(e) => self.expr(*e)?,
                        }
                    }
                }
                Expr::Function(function) => self.function(*function)?,
                Expr::Class(class) => self.class(*class)?,
                Expr::Unary(UnaryOp::Delete, e) => {
                    id = *e;
                    is_place = true;
                    continue;
                }
                Expr::Update { target, .. } => self.place(*target)?,
                Expr::OptionalChain(e) | Expr::Paren(e) => {
                    id = *e;
                    is_place = was_place;
                    continue;
                }
                Expr::Unary(_, e)
                | Expr::Await(e)
                | Expr::Yield { argument: Some(e), .. }
                | Expr::Member { object: e, .. } => {
                    id = *e;
                    continue;
                }
                Expr::PrivateMember { object, name, .. } | Expr::PrivateIn(name, object) => {
                    self.reference(*name, at);
                    id = *object;
                    continue;
                }
                Expr::Binary(_, left, right) | Expr::Logical(_, left, right) => {
                    self.expr(*right)?;
                    id = *left;
                    continue;
                }
                Expr::Assign { target, value, .. } => {
                    self.pattern(*target)?;
                    id = *value;
                    continue;
                }
                Expr::Conditional(test, yes, no) => {
                    self.expr(*test)?;
                    self.expr(*yes)?;
                    id = *no;
                    continue;
                }
                Expr::Call { callee, arguments, .. } => {
                    self.elements(arguments)?;
                    if matches!(ast[ast.unparenthesized(*callee)], Expr::Ident(Name::EVAL)) {
                        self.direct_eval();
                    }
                    id = *callee;
                    is_place = true;
                    continue;
                }
                Expr::New { callee, arguments } => {
                    self.elements(arguments)?;
                    id = *callee;
                    continue;
                }
                Expr::Index { object, index, .. } => {
                    self.expr(*index)?;
                    id = *object;
                    continue;
                }
                Expr::SuperMember(_) => self.super_reference(),
                Expr::SuperIndex(index) => {
                    self.super_reference();
                    id = *index;
                    continue;
                }
                Expr::SuperCall(arguments) => {
                    self.super_reference();
                    self.internal_reference(Name::NEW_TARGET);
                    self.elements(arguments)?;
                }
                Expr::ImportCall { specifier, options, .. } => {
                    if let Some(options) = options {
                        self.expr(*options)?;
                    }
                    id = *specifier;
                    continue;
                }
                Expr::Sequence(list) => list.iter().try_for_each(|e| self.expr(*e))?,
            }
            return Ok(());
        }
    }

    fn super_reference(&mut self) {
        self.internal_reference(Name::THIS_BINDING);
        self.internal_reference(Name::CALLEE);
    }
}
