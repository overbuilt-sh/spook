use std::cell::Cell;

use super::pattern::Bind;
use super::variable::Place;
use super::*;
use crate::syntax::scope::{BindingKind, ScopeKind};

impl Compiler<'_> {
    pub(super) fn program(&mut self) -> Result<Rc<Code>> {
        let id = FunctionId(0);
        let ast = self.ast;
        let function = &ast[id];
        self.unit.id = Some(id);
        let scope = function.scope;
        let Body::Statements(body) = &function.body else { unreachable!("programs have statements") };
        match function.kind {
            FunctionKind::Module => {
                self.enter_module_scope(scope)?;
                self.hoist_functions(body)?;
                // Linking runs up to here, evaluation the rest.
                self.emit(Op::InitialYield);
                let using = super::statement::uses_disposal(ast, body);
                self.with_disposal(using, |c| c.statements(body))?;
                self.emit(Op::Undefined);
                self.emit(Op::Return);
            }
            _ => {
                let completion = self.new_local()?;
                self.unit.completion = Some(completion);
                if function.kind == FunctionKind::Script {
                    self.collect_globals(scope);
                    self.scope = scope;
                } else {
                    self.enter_scope(scope)?;
                    self.declare_eval_vars(scope)?;
                }
                self.scope_body(body)?;
                self.emit(Op::LoadLocal(completion));
                self.emit(Op::Return);
            }
        }
        let name = self.atom(Name::EMPTY);
        self.finish(name)
    }

    /// The environment of a module is made when it is linked, from template 0.
    fn enter_module_scope(&mut self, scope: ScopeId) -> Result<()> {
        self.enter_scope(scope)?;
        if self.ast[scope].has_environment() {
            self.unit.ops.pop();
            self.unit.control.pop();
        } else {
            self.unit.environments.push(Vec::new());
        }
        Ok(())
    }

    fn collect_globals(&mut self, scope: ScopeId) {
        for binding in &self.ast[scope].bindings {
            let name = self.atom(binding.name);
            let globals = &mut self.unit.globals;
            match binding.kind {
                BindingKind::Function => globals.functions.push(name),
                BindingKind::Var => globals.variables.push(name),
                kind if kind.is_lexical() => globals.lexical.push((name, kind.is_immutable())),
                _ => {}
            }
        }
    }

    /// Adds the `var`s of a sloppy `eval` to the function or script around it.
    fn declare_eval_vars(&mut self, scope: ScopeId) -> Result<()> {
        let ast = self.ast;
        if ast[FunctionId(0)].strict {
            return Ok(());
        }
        for binding in &ast[scope].bindings {
            let is_function = binding.kind == BindingKind::Function;
            if !is_function && binding.kind != BindingKind::Var {
                continue;
            }
            let mut next = ast[scope].parent;
            let mut depth = u16::from(ast[scope].has_environment());
            let mut target = None;
            let mut in_parameters = self.context.is_some_and(|c| c.in_parameters);
            while let Some(id) = next {
                let outer = &ast[id];
                let existing = outer.get(binding.name).map(|b| b.kind);
                if existing.is_some_and(BindingKind::is_lexical)
                    || (outer.kind == ScopeKind::Catch && existing.is_some())
                    || (outer.kind == ScopeKind::Function
                        && std::mem::take(&mut in_parameters)
                        && existing.is_some_and(|k| k != BindingKind::FunctionName))
                {
                    let name = self.text(binding.name);
                    let message = format!("Identifier '{name}' has already been declared");
                    return Err(SyntaxError::new(message, 0));
                }
                if outer.kind == ScopeKind::EvalVars {
                    target = Some(Some(depth));
                    break;
                }
                let is_function_level = matches!(outer.kind, ScopeKind::Function | ScopeKind::Body);
                if is_function_level && existing.is_some_and(|k| k != BindingKind::FunctionName) {
                    // Assigning to the existing variable is all there is to do.
                    target = Some(None);
                    break;
                }
                depth += u16::from(outer.has_environment());
                next = outer.parent;
            }
            let name = self.atom(binding.name);
            match target {
                Some(None) => {}
                Some(Some(depth)) => {
                    let name = self.name_index(binding.name);
                    self.emit(Op::DeclareEvalVar { depth, name });
                }
                None if is_function => self.unit.globals.functions.push(name),
                None => self.unit.globals.variables.push(name),
            }
        }
        Ok(())
    }

    /// Pushes a closure of the function.
    pub(super) fn function_expression(&mut self, id: FunctionId, hint: NameHint) -> Result<()> {
        let name = match (self.ast[id].name, hint) {
            (Some(Name::DEFAULT_EXPORT), _) => Some(self.atom(Name::DEFAULT)),
            (Some(name), _) | (None, NameHint::Static(name)) => Some(self.atom(name)),
            _ => None,
        };
        let index = self.function(id, name, false)?;
        self.emit(Op::Closure(index));
        if matches!(hint, NameHint::Key) && self.ast[id].name.is_none() {
            self.emit(Op::NameFromKey { under: false });
        }
        Ok(())
    }

    /// Adds a nested function. Returns its index in the current one.
    pub(super) fn function(&mut self, id: FunctionId, name: Option<Atom>, has_fields: bool) -> Result<u32> {
        let name = name.unwrap_or_else(|| self.atom(Name::EMPTY));
        let function = if self.context.is_some() {
            // The code around an `eval` is only known now.
            LazyCode::from(self.compiled(id, name, has_fields)?)
        } else {
            LazyCode::new(self.info(id, name), Origin { program: Rc::clone(self.program), id, has_fields })
        };
        self.unit.functions.push(Rc::new(function));
        Ok(self.unit.functions.len() as u32 - 1)
    }

    pub(super) fn compiled(&mut self, id: FunctionId, name: Atom, has_fields: bool) -> Result<Rc<Code>> {
        self.check_depth()?;
        let outer_scope = self.scope;
        let outer = std::mem::replace(&mut self.unit, Unit { id: Some(id), ..Unit::default() });
        let result = self.function_body(id, has_fields).and_then(|()| self.finish(name));
        self.unit = outer;
        self.scope = outer_scope;
        result
    }

    fn info(&self, id: FunctionId, name: Atom) -> FunctionInfo {
        let function = &self.ast[id];
        FunctionInfo {
            source: Rc::clone(&self.source),
            start: function.start,
            end: function.end,
            name,
            kind: function.kind,
            is_async: function.is_async,
            is_generator: function.is_generator,
            strict: function.strict,
            length: function.length,
            param_count: function.param_count,
        }
    }

    fn function_body(&mut self, id: FunctionId, has_fields: bool) -> Result<()> {
        let ast = self.ast;
        let function = &ast[id];
        self.at(function.start);
        if let Some(vars) = function.eval_vars.get() {
            self.enter_scope(vars)?;
            self.emit(Op::NewObject(0));
            self.emit(Op::Null);
            self.emit(Op::SetPrototype);
            self.emit(Op::StoreEnv { depth: 0, slot: 0 });
        }

        // The first locals are the arguments. A parameter that is just a name uses its own.
        let count = function.params.len() as u32;
        self.new_locals(count)?;
        if function.reads_arguments_only.get() {
            self.unit.late_arguments = Some(self.new_local()?);
            if !function.strict && function.has_simple_params(ast) {
                // The object is of the kind that shares parameters, but none of
                // them changes.
                self.unit.mapped_params = Some(Vec::new());
            }
        }
        let scope = &ast[function.scope];
        let mut direct = vec![false; function.params.len()];
        for (index, param) in function.params.iter().enumerate() {
            if let (Pattern::Binding(name), None) = (&ast[param.target], param.default)
                && let Some(binding) = scope.find(*name)
                && !scope.bindings[binding].needs_check
            {
                direct[index] = true;
                if !scope.bindings[binding].captured {
                    self.unit.locals.insert((function.scope, binding as u32), index as u32);
                }
            }
        }
        self.enter_scope(function.scope)?;
        for (index, param) in function.params.iter().enumerate() {
            if let Pattern::Binding(name) = ast[param.target]
                && direct[index]
                && scope.get(name).is_some_and(|b| b.captured)
            {
                self.emit(Op::LoadLocal(index as u32));
                self.initialize(name);
            }
        }
        self.special_bindings(function, function.scope);
        if has_fields && function.kind == FunctionKind::Constructor {
            self.emit(Op::LoadThis);
            self.emit(Op::LoadCallee);
            self.init_fields();
            self.emit(Op::Pop);
        }
        for (index, param) in function.params.iter().enumerate() {
            if !direct[index] {
                self.emit(Op::LoadLocal(index as u32));
                self.default_value(*param)?;
                self.bind(param.target, Bind::Initialize)?;
            }
        }
        if let Some(rest) = function.rest {
            self.emit(Op::CreateRest(count));
            self.bind(rest, Bind::Initialize)?;
        }
        if function.body_scope != function.scope {
            self.enter_scope(function.body_scope)?;
            // A `var` with the name of a parameter starts with its value.
            for binding in &ast[function.body_scope].bindings {
                if matches!(binding.kind, BindingKind::Var | BindingKind::Function)
                    && scope.get(binding.name).is_some()
                {
                    let inner = self.lookup(binding.name, u32::MAX);
                    self.scope = function.scope;
                    let mut outer = self.lookup(binding.name, u32::MAX);
                    self.scope = function.body_scope;
                    if let Place::Environment { depth, .. } = &mut outer.place {
                        *depth += u16::from(ast[function.body_scope].has_environment());
                    }
                    self.load_static(outer, false);
                    self.store_place(inner);
                }
            }
        }

        match &function.body {
            Body::Statements(body) => {
                self.hoist_functions(body)?;
                if function.is_generator {
                    self.emit(Op::InitialYield);
                }
                let using = super::statement::uses_disposal(ast, body);
                self.with_disposal(using, |c| c.statements(body))?;
            }
            Body::Expr(e) => {
                self.expr(*e)?;
                self.emit(Op::Return);
                return Ok(());
            }
            Body::Fields(fields) => self.fields(fields)?,
            Body::DefaultConstructor => {
                if function.kind == FunctionKind::DerivedConstructor {
                    self.emit(Op::DefaultSuperCall);
                    self.finish_super_call();
                    self.emit(Op::Pop);
                }
            }
        }
        self.emit(Op::Undefined);
        self.finish_return();
        Ok(())
    }

    /// Fills `arguments` and what arrow functions take from this function.
    fn special_bindings(&mut self, function: &Function, scope: ScopeId) {
        let ast = self.ast;
        for binding in &ast[scope].bindings {
            match (binding.name, binding.kind) {
                (Name::THIS_BINDING, _) if function.kind != FunctionKind::DerivedConstructor => {
                    self.emit(Op::LoadThis);
                }
                (Name::NEW_TARGET, _) => {
                    self.emit(Op::LoadNewTarget);
                }
                (Name::CALLEE, _) | (_, BindingKind::FunctionName) => {
                    self.emit(Op::LoadCallee);
                }
                (Name::ARGUMENTS, BindingKind::Var) if !function.is_arrow() => {
                    if !function.strict && function.has_simple_params(ast) {
                        self.unit.mapped_params = Some(self.map_params(function));
                    }
                    self.emit(Op::CreateArguments);
                }
                _ => continue,
            }
            self.initialize(binding.name);
        }
    }

    /// The environment slot of each parameter, for `arguments` to share.
    fn map_params(&self, function: &Function) -> Vec<Option<u32>> {
        let ast = self.ast;
        let names: Vec<Name> = function
            .params
            .iter()
            .filter_map(|p| match ast[p.target] {
                Pattern::Binding(name) => Some(name),
                _ => None,
            })
            .collect();
        let slot = |(index, name): (usize, &Name)| {
            // Of parameters with the same name, only the last is connected.
            let is_last = !names[index + 1..].contains(name);
            let binding = ast[function.scope].get(*name).filter(|b| b.captured && is_last)?;
            Some(binding.slot)
        };
        names.iter().enumerate().map(slot).collect()
    }

    pub(super) fn finish(&mut self, name: Atom) -> Result<Rc<Code>> {
        let unit = std::mem::take(&mut self.unit);
        let ast = self.ast;
        let id = unit.id.unwrap_or(FunctionId(0));
        let function = &ast[id];
        let uses_arguments = unit.late_arguments.is_some()
            || unit
                .ops
                .iter()
                .any(|op| matches!(op, Op::CreateArguments | Op::CreateRest(_) | Op::DefaultSuperCall));
        // For code that reads the `arguments` of the function itself.
        let arguments = self.atom(Name::ARGUMENTS);
        let reads_arguments = !function.strict && unit.sites.iter().any(|site| site.key == arguments);
        let mut ops = unit.ops;
        if function.strict && unit.id.is_some() {
            for at in 0..ops.len() {
                if let Op::Call(count) = ops[at]
                    && code::returns_at(&ops, at + 1, None)
                {
                    ops[at] = Op::TailCall(count);
                }
            }
        }
        let info = self.info(id, name);
        let keeps_arguments = uses_arguments || reads_arguments;
        let is_simple = !keeps_arguments && !info.is_async && !info.is_class_constructor();
        let mut code = Code {
            info,
            ops,
            strict_ranges: unit.strict_ranges,
            constants: unit.constants,
            sites: unit.sites,
            names: unit.names,
            functions: unit.functions,
            environments: unit.environments,
            templates: unit.templates,
            literals: unit.literals,
            regexps: unit.regexps,
            dynamic: unit.dynamic,
            evals: unit.evals,
            switches: unit.switches,
            positions: unit.positions,
            local_count: unit.local_count,
            frame_size: unit.local_count,
            keeps_arguments,
            is_simple,
            mapped_params: unit.mapped_params,
            globals: unit.globals,
            instance_slots: Cell::new(0),
            marked: Cell::new(0),
            is_old: Cell::new(false),
        };
        if super::lower::lower(&mut code).is_err() {
            return Err(SyntaxError::new("Function is too large", function.start));
        }
        Ok(Rc::new(code))
    }
}
