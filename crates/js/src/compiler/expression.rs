use super::code::EvalScope;
use super::pattern::Bind;
use super::variable::OUTSIDE;
use super::*;
use crate::numeric;
use crate::syntax::scope::ScopeKind;

/// How much room a literal gets in advance.
fn room_for(count: usize) -> u16 {
    count.min(1024) as u16
}

fn has_spread(arguments: &[Element]) -> bool {
    arguments.iter().any(|a| matches!(a, Element::Spread(_)))
}

/// Larger literals get their properties one by one, so that the frame stays small.
const MOST_FIELDS: usize = 16;

/// How many pieces of a template are on the stack before they are joined.
const MOST_PIECES: u32 = 32;

impl Compiler<'_> {
    /// Evaluates an expression for its effects only.
    pub(super) fn expr_void(&mut self, id: ExprId) -> Result<()> {
        let ast = self.ast;
        match &ast[ast.unparenthesized(id)] {
            Expr::Update { target, increment, .. } => {
                if let Expr::Ident(name) = &ast[*target] {
                    let variable = self.lookup(*name, ast.expr_at(*target));
                    if *increment
                        && self.is_plain_local(&variable)
                        && let super::variable::Place::Local(slot) = variable.place
                    {
                        self.emit(Op::IncrementLocal(slot));
                        return Ok(());
                    }
                }
                // Without its value, the prefix form is the same and simpler.
                self.update(*target, *increment, true)?;
                self.emit(Op::Pop);
            }
            Expr::Assign { op: AssignOp::Assign, target, value }
                if matches!(ast[*target], Pattern::Target(_)) =>
            {
                self.at(ast.expr_at(id));
                let place = self.prepare_target(*target, Bind::Assign)?;
                self.named_expr(*value, self.name_of_pattern(*target))?;
                self.at(ast.pattern_at(*target));
                self.store_target(place);
            }
            _ => {
                self.expr(id)?;
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }

    /// Evaluates an expression, naming it if it is an anonymous function.
    pub(super) fn named_expr(&mut self, id: ExprId, name: NameHint) -> Result<()> {
        if matches!(name, NameHint::None) || !self.ast.is_anonymous_function(id) {
            return self.expr(id);
        }
        match self.ast[self.ast.unparenthesized(id)] {
            Expr::Function(function) => self.function_expression(function, name),
            Expr::Class(class) => self.class(class, name),
            _ => self.expr(id),
        }
    }

    pub(super) fn expr(&mut self, id: ExprId) -> Result<()> {
        self.check_depth()?;
        let ast = self.ast;
        let at = ast.expr_at(id);
        self.at(at);
        match &ast[id] {
            Expr::Ident(name) if *name == Name::UNDEFINED => {
                let variable = self.lookup(*name, at);
                if variable.kind.is_none() && variable.dynamic.is_none() {
                    // The global `undefined` cannot be changed.
                    self.emit(Op::Undefined);
                } else {
                    self.load_variable(variable, false);
                }
            }
            Expr::Ident(name) => self.load(*name, at),
            Expr::This => self.load_this(),
            Expr::NewTarget => self.load_from_function(Name::NEW_TARGET, Op::LoadNewTarget),
            Expr::ImportMeta => {
                self.emit(Op::ImportMeta);
            }
            Expr::Null => {
                self.emit(Op::Null);
            }
            Expr::Bool(value) => {
                self.emit(if *value { Op::True } else { Op::False });
            }
            Expr::Number(value) => self.push_number(*value),
            Expr::String(value) => self.push_string(*value),
            Expr::BigInt(digits) => {
                let value = numeric::parse_bigint_literal(&self.text(*digits).to_string());
                let value = self.heap.new_bigint(value);
                self.push_constant(value);
            }
            Expr::Regex { pattern, flags } => {
                let (source, flags) = (self.text(*pattern).clone(), self.text(*flags).clone());
                let program = crate::regexp::compile(&source, &flags, self.stack).map_err(|message| {
                    SyntaxError::new(format!("Invalid regular expression: {message}"), at)
                })?;
                self.unit.regexps.push((source, flags, Rc::new(program)));
                let index = self.unit.regexps.len() as u32 - 1;
                self.emit(Op::RegExp(index));
            }
            Expr::Template(parts) => {
                let TemplateParts { quasis, exprs } = &**parts;
                // The parser only lets tagged ones have no cooked text.
                let mut texts = quasis.iter().map(|(cooked, raw)| cooked.unwrap_or(*raw));
                let mut count = 0;
                if let Some(text) = texts.next()
                    && (exprs.is_empty() || !self.text(text).is_empty())
                {
                    self.push_string(text);
                    count += 1;
                }
                for (e, quasi) in exprs.iter().zip(texts) {
                    self.expr(*e)?;
                    self.emit(Op::ToString);
                    count += 1;
                    if !self.text(quasi).is_empty() {
                        self.push_string(quasi);
                        count += 1;
                    }
                    if count >= MOST_PIECES {
                        self.emit(Op::JoinStrings(count));
                        count = 1;
                    }
                }
                if count > 1 {
                    self.emit(Op::JoinStrings(count));
                }
            }
            Expr::TaggedTemplate(tag, parts) => {
                let TemplateParts { quasis, exprs } = &**parts;
                self.callee(*tag)?;
                let cooked = quasis.iter().map(|(c, _)| c.map_or(Value::Undefined, |c| self.string_value(c)));
                let cooked = cooked.collect();
                let raw = quasis.iter().map(|(_, raw)| self.string_value(*raw)).collect();
                self.unit.templates.push(Template { cooked, raw, object: None.into() });
                let index = self.unit.templates.len() as u32 - 1;
                self.emit(Op::TemplateObject(index));
                for e in exprs {
                    self.expr(*e)?;
                }
                self.at(at);
                self.emit(Op::Call(exprs.len() as u32 + 1));
            }
            Expr::Array(elements) => self.array(elements)?,
            Expr::Object(properties) => self.object(properties)?,
            Expr::Function(function) => self.function_expression(*function, NameHint::None)?,
            Expr::Class(class) => self.class(*class, NameHint::None)?,
            Expr::Unary(op, operand) => self.unary(*op, *operand, at)?,
            Expr::Update { target, increment, prefix } => self.update(*target, *increment, *prefix)?,
            Expr::Binary(..) => self.binary(id)?,
            Expr::PrivateIn(name, object) => {
                self.expr(*object)?;
                self.load(*name, u32::MAX);
                self.at(at);
                self.emit(Op::HasPrivate);
            }
            Expr::Logical(op, left, right) => {
                self.expr(*left)?;
                let end = self.emit(match op {
                    LogicalOp::And => Op::JumpIfFalseKeep(0),
                    LogicalOp::Or => Op::JumpIfTrueKeep(0),
                    LogicalOp::Coalesce => Op::JumpUnlessNullishKeep(0),
                });
                self.expr(*right)?;
                self.patch(end);
            }
            Expr::Assign { op, target, value } => self.assign(*op, *target, *value, at)?,
            Expr::Conditional(test, yes, no) => {
                let otherwise = self.branch(*test, false)?;
                self.expr(*yes)?;
                let end = self.emit(Op::Jump(0));
                self.patch_all(otherwise);
                self.expr(*no)?;
                self.patch(end);
            }
            Expr::Call { .. } | Expr::Member { .. } | Expr::Index { .. }
                if let Some(local) = self.unit.late_arguments
                    && let Some(what) = ast.arguments_use(&ast[id]) =>
            {
                let op = match what {
                    ArgumentsUse::Length => Op::ArgumentsLength(local),
                    ArgumentsUse::Element(index) => {
                        self.expr(index)?;
                        Op::GetArgument(local)
                    }
                    ArgumentsUse::Apply(this) => {
                        if let Expr::Call { callee, .. } = ast[id] {
                            self.callee(callee)?;
                        }
                        self.expr(this)?;
                        Op::ApplyArguments(local)
                    }
                };
                self.at(at);
                self.emit(op);
            }
            Expr::Call { callee, arguments, optional } => {
                self.callee(*callee)?;
                if *optional {
                    let exit = self.emit(Op::JumpIfCalleeNullish(0));
                    self.unit.chains.last_mut().expect("the parser wraps optional chains").push(exit);
                }
                let is_eval =
                    matches!(ast[ast.unparenthesized(*callee)], Expr::Ident(Name::EVAL)) && !optional;
                self.call(arguments, is_eval, at)?;
            }
            Expr::New { callee, arguments } => {
                self.expr(*callee)?;
                if !has_spread(arguments) {
                    self.emit(Op::Empty);
                }
                if self.last_spread(arguments)? {
                    self.at(at);
                    self.emit(Op::NewSpreadLast(arguments.len() as u32 - 1));
                    return Ok(());
                }
                let spread = self.arguments(arguments)?;
                self.at(at);
                self.emit(if spread { Op::NewSpread } else { Op::New(arguments.len() as u32) });
            }
            Expr::Member { object, name, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.at(at);
                self.get_named(*name);
            }
            Expr::Index { object, index, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.expr(*index)?;
                self.at(at);
                self.emit(Op::GetIndex);
            }
            Expr::PrivateMember { object, name, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.at(at);
                self.load(*name, u32::MAX);
                self.emit(Op::GetPrivate);
            }
            Expr::SuperMember(_) | Expr::SuperIndex(_) => {
                self.prepare_reference(id)?;
                self.at(at);
                self.emit(Op::GetSuper);
            }
            Expr::SuperCall(arguments) => self.super_call(arguments, at)?,
            Expr::ImportCall { phase, specifier, options } => {
                self.expr(*specifier)?;
                match options {
                    Some(options) => self.expr(*options)?,
                    None => {
                        self.emit(Op::Undefined);
                    }
                }
                self.at(at);
                self.emit(Op::ImportCall(*phase));
            }
            Expr::OptionalChain(inner) => {
                self.unit.chains.push(Vec::new());
                self.expr(*inner)?;
                self.end_chain(&[Op::Undefined]);
            }
            Expr::Sequence(list) => {
                for (index, e) in list.iter().enumerate() {
                    if index + 1 == list.len() {
                        self.expr(*e)?;
                    } else {
                        self.expr_void(*e)?;
                    }
                }
            }
            Expr::Yield { argument, delegate } => self.yield_expression(*argument, *delegate, at)?,
            Expr::Await(operand) => {
                self.expr(*operand)?;
                self.at(at);
                self.emit(Op::Await);
            }
            Expr::Paren(inner) => self.expr(*inner)?,
        }
        Ok(())
    }

    /// Leaves the current optional chain if the value on the stack is nullish.
    fn optional_link(&mut self, optional: bool) {
        if optional {
            let exit = self.emit(Op::JumpIfNullishPop(0));
            self.unit.chains.last_mut().expect("the parser wraps optional chains").push(exit);
        }
    }

    /// Ends an optional chain, running `otherwise` if it was cut short.
    fn end_chain(&mut self, otherwise: &[Op]) {
        let exits = self.unit.chains.pop().unwrap_or_default();
        let end = self.emit(Op::Jump(0));
        self.patch_all(exits);
        otherwise.iter().for_each(|op| {
            self.emit(*op);
        });
        self.patch(end);
    }

    /// Jumps if the condition's truth is `when`. Returns the jumps to patch.
    pub(super) fn branch(&mut self, id: ExprId, when: bool) -> Result<Vec<usize>> {
        self.check_depth()?;
        let ast = self.ast;
        let id = ast.unparenthesized(id);
        match &ast[id] {
            Expr::Unary(UnaryOp::Not, inner) => self.branch(*inner, !when),
            Expr::Logical(op @ (LogicalOp::And | LogicalOp::Or), left, right) => {
                // What decides without looking at the right side.
                let shortcut = *op == LogicalOp::Or;
                let mut jumps = self.branch(*left, shortcut)?;
                if shortcut == when {
                    jumps.extend(self.branch(*right, when)?);
                    return Ok(jumps);
                }
                let result = self.branch(*right, when)?;
                self.patch_all(jumps);
                Ok(result)
            }
            Expr::Binary(op, left, right) if !when && op.is_comparison() => {
                self.expr(*left)?;
                self.expr(*right)?;
                self.at(ast.expr_at(id));
                Ok(vec![self.emit(Op::JumpUnless { op: *op, target: 0 })])
            }
            _ => {
                self.expr(id)?;
                Ok(vec![self.emit(if when { Op::JumpIfTrue(0) } else { Op::JumpIfFalse(0) })])
            }
        }
    }

    fn binary(&mut self, id: ExprId) -> Result<()> {
        let ast = self.ast;
        // Long chains such as `a + b + c + ...` lean left.
        let mut chain = Vec::new();
        let mut first = id;
        while let Expr::Binary(op, left, right) = &ast[first] {
            chain.push((*op, *right, ast.expr_at(first)));
            first = *left;
        }
        self.expr(first)?;
        for (op, right, at) in chain.into_iter().rev() {
            self.expr(right)?;
            self.at(at);
            self.binary_op(op);
        }
        Ok(())
    }

    fn binary_op(&mut self, op: BinaryOp) {
        self.emit(match op {
            BinaryOp::Add => Op::Add,
            BinaryOp::Sub => Op::Sub,
            BinaryOp::Mul => Op::Mul,
            BinaryOp::Div => Op::Div,
            BinaryOp::Lt => Op::Lt,
            BinaryOp::StrictEq => Op::StrictEq,
            op => Op::Binary(op),
        });
    }

    fn unary(&mut self, op: UnaryOp, operand: ExprId, at: u32) -> Result<()> {
        let ast = self.ast;
        match (op, &ast[ast.unparenthesized(operand)]) {
            (UnaryOp::Minus, Expr::Number(value)) => {
                self.push_number(-value);
                return Ok(());
            }
            (UnaryOp::Typeof, Expr::Ident(name)) => {
                let variable = self.lookup(*name, at);
                self.load_variable(variable, true);
            }
            (UnaryOp::Delete, _) => return self.delete(operand),
            _ => self.expr(operand)?,
        }
        self.at(at);
        self.emit(match op {
            UnaryOp::Not => Op::Not,
            UnaryOp::BitNot => Op::BitNot,
            UnaryOp::Plus => Op::ToNumber,
            UnaryOp::Minus => Op::Negate,
            UnaryOp::Typeof => Op::Typeof,
            UnaryOp::Void | UnaryOp::Delete => Op::Pop,
        });
        if op == UnaryOp::Void {
            self.emit(Op::Undefined);
        }
        Ok(())
    }

    fn delete(&mut self, operand: ExprId) -> Result<()> {
        let ast = self.ast;
        let operand = ast.unparenthesized(operand);
        match &ast[operand] {
            Expr::Member { object, name, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.push_key(*name);
                self.emit(Op::DeleteIndex);
            }
            Expr::Index { object, index, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.expr(*index)?;
                self.emit(Op::DeleteIndex);
            }
            Expr::OptionalChain(inner) => {
                self.unit.chains.push(Vec::new());
                self.delete(*inner)?;
                self.end_chain(&[Op::True]);
            }
            Expr::SuperMember(_) => {
                self.load_this();
                self.emit(Op::ThrowError(ErrorCode::DeleteSuper));
            }
            Expr::SuperIndex(index) => {
                self.load_this();
                self.expr(*index)?;
                self.emit(Op::ThrowError(ErrorCode::DeleteSuper));
            }
            Expr::Ident(name) => {
                let variable = self.lookup(*name, u32::MAX);
                let mut end = None;
                if let Some(dynamic) = variable.dynamic {
                    self.emit(Op::ResolveDynamic(dynamic));
                    let fallback = self.emit(Op::JumpIfEmptyPop(0));
                    self.emit(Op::DeleteDynamic(dynamic));
                    end = Some(self.emit(Op::Jump(0)));
                    self.patch(fallback);
                }
                if variable.kind.is_none() {
                    let name = self.name_index(*name);
                    self.emit(Op::DeleteGlobal(name));
                } else {
                    self.emit(Op::False);
                }
                end.into_iter().for_each(|e| self.patch(e));
            }
            _ => {
                self.expr(operand)?;
                self.emit(Op::Pop);
                self.emit(Op::True);
            }
        }
        Ok(())
    }

    fn update(&mut self, target: ExprId, increment: bool, prefix: bool) -> Result<()> {
        let at = self.unit.position;
        let place = self.prepare_reference(target)?;
        self.get_target(&place)?;
        self.at(at);
        let step = if increment { Op::Increment } else { Op::Decrement };
        if prefix {
            self.emit(step);
            self.set_target(&place);
            return Ok(());
        }
        self.emit(Op::ToNumeric);
        let old = self.new_local()?;
        self.emit(Op::Dup);
        self.emit(Op::StoreLocal(old));
        self.emit(step);
        self.store_target(place);
        self.emit(Op::LoadLocal(old));
        Ok(())
    }

    fn assign(&mut self, op: AssignOp, target: PatternId, value: ExprId, at: u32) -> Result<()> {
        let ast = self.ast;
        let is_pattern = !matches!(ast[target], Pattern::Target(_));
        if is_pattern {
            self.expr(value)?;
            self.emit(Op::Dup);
            return self.bind(target, Bind::Assign);
        }
        let place = self.prepare_target(target, Bind::Assign)?;
        let hint = self.name_of_pattern(target);
        match op {
            AssignOp::Assign => {
                self.named_expr(value, hint)?;
                self.at(at);
                self.set_target(&place);
                return Ok(());
            }
            AssignOp::Binary(op) => {
                self.get_target(&place)?;
                self.expr(value)?;
                self.at(at);
                self.binary_op(op);
            }
            AssignOp::Logical(op) => {
                self.get_target(&place)?;
                let done = self.emit(match op {
                    LogicalOp::And => Op::JumpIfFalseKeep(0),
                    LogicalOp::Or => Op::JumpIfTrueKeep(0),
                    LogicalOp::Coalesce => Op::JumpUnlessNullishKeep(0),
                });
                self.named_expr(value, hint)?;
                self.set_target(&place);
                let end = self.emit(Op::Jump(0));
                self.patch(done);
                self.drop_target(&place);
                self.patch(end);
                return Ok(());
            }
        }
        self.at(ast.pattern_at(target));
        self.set_target(&place);
        Ok(())
    }

    /// Pushes a function to call and its `this`.
    pub(super) fn callee(&mut self, id: ExprId) -> Result<()> {
        let ast = self.ast;
        let id = ast.unparenthesized(id);
        let at = ast.expr_at(id);
        match &ast[id] {
            Expr::Member { object, name, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.at(at);
                if self.text(*name).as_index().is_some() {
                    self.push_key(*name);
                    self.emit(Op::GetIndexMethod);
                } else {
                    let site = self.site(*name);
                    self.emit(Op::GetMethod(site));
                }
            }
            Expr::Index { object, index, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.expr(*index)?;
                self.at(at);
                self.emit(Op::GetIndexMethod);
            }
            Expr::PrivateMember { object, name, optional } => {
                self.expr(*object)?;
                self.optional_link(*optional);
                self.at(at);
                self.emit(Op::Dup);
                self.load(*name, u32::MAX);
                self.emit(Op::GetPrivate);
                self.emit(Op::Swap);
            }
            Expr::SuperMember(_) | Expr::SuperIndex(_) => {
                self.expr(id)?;
                self.load_this();
            }
            Expr::OptionalChain(inner) => {
                self.unit.chains.push(Vec::new());
                self.callee(*inner)?;
                self.end_chain(&[Op::Undefined, Op::Undefined]);
            }
            Expr::Ident(name) => {
                self.at(at);
                let variable = self.lookup(*name, at);
                let Some(dynamic) = variable.dynamic else {
                    self.load_static(variable, false);
                    self.emit(Op::Undefined);
                    return Ok(());
                };
                self.emit(Op::ResolveDynamic(dynamic));
                let fallback = self.emit(Op::JumpIfEmptyPop(0));
                self.emit(Op::LoadDynamicCallee(dynamic));
                let end = self.emit(Op::Jump(0));
                self.patch(fallback);
                self.load_static(variable, false);
                self.emit(Op::Undefined);
                self.patch(end);
            }
            _ => {
                self.expr(id)?;
                self.emit(Op::Undefined);
            }
        }
        Ok(())
    }

    /// Pushes arguments one by one or, with a spread among them, as one array.
    /// Returns whether it did the latter.
    fn arguments(&mut self, arguments: &[Element]) -> Result<bool> {
        if has_spread(arguments) {
            self.array(arguments)?;
            return Ok(true);
        }
        for argument in arguments {
            if let Element::Expr(e) = argument {
                self.expr(*e)?;
            }
        }
        Ok(false)
    }

    /// Pushes arguments of which only the last is a spread, and then what is
    /// spread. Does nothing and says so if they are others.
    fn last_spread(&mut self, arguments: &[Element]) -> Result<bool> {
        let Some((Element::Spread(list), before)) = arguments.split_last() else { return Ok(false) };
        if has_spread(before) {
            return Ok(false);
        }
        self.arguments(before)?;
        self.expr(*list)?;
        Ok(true)
    }

    fn call(&mut self, arguments: &[Element], is_eval: bool, at: u32) -> Result<()> {
        if !is_eval && self.last_spread(arguments)? {
            self.at(at);
            self.emit(Op::CallSpreadLast(arguments.len() as u32 - 1));
            return Ok(());
        }
        let spread = self.arguments(arguments)?;
        self.at(at);
        let count = arguments.len();
        let op = match (is_eval, spread) {
            (true, true) => Op::CallEvalSpread(self.eval_context()),
            (true, false) if count <= usize::from(u16::MAX) => {
                Op::CallEval { count: count as u16, scope: self.eval_context() }
            }
            (_, true) => Op::CallSpread,
            (_, false) => Op::Call(count as u32),
        };
        self.emit(op);
        Ok(())
    }

    /// Records the scopes around a direct `eval`.
    fn eval_context(&mut self) -> u32 {
        let ast = self.ast;
        let mut scopes = Vec::new();
        let mut next = Some(self.scope);
        while let Some(id) = next {
            let scope = &ast[id];
            let bindings = scope
                .bindings
                .iter()
                .filter(|b| !crate::syntax::lives_elsewhere(ast, scope, b.kind))
                .map(|b| (self.text(b.name).clone(), b.kind, b.slot))
                .collect();
            scopes.push(EvalScope { kind: scope.kind, environment_size: scope.environment_size, bindings });
            next = scope.parent;
        }
        let strict = self.is_strict();
        let outer = self.context;
        let mut next = Some(self.scope);
        while let Some(id) = next
            && !matches!(ast[id].kind, ScopeKind::Function | ScopeKind::Body)
        {
            next = ast[id].parent;
        }
        let in_parameters = match next {
            Some(id) if ast[id].kind == ScopeKind::Function && ast[id].function != OUTSIDE => {
                ast[ast[id].function].body_scope != id
            }
            Some(_) => false,
            None => outer.is_some_and(|c| c.in_parameters),
        };
        let context = match self.this_scope() {
            Some((_, function)) if function != OUTSIDE => {
                let kind = ast[function].kind;
                EvalContext {
                    scopes,
                    strict,
                    super_property: !matches!(kind, FunctionKind::Normal),
                    super_call: kind == FunctionKind::DerivedConstructor,
                    new_target: true,
                    forbid_arguments: kind == FunctionKind::ClassInit,
                    in_parameters,
                }
            }
            _ => EvalContext {
                scopes,
                strict,
                super_property: outer.is_some_and(|c| c.super_property),
                super_call: outer.is_some_and(|c| c.super_call),
                new_target: outer.is_some_and(|c| c.new_target),
                forbid_arguments: outer.is_some_and(|c| c.forbid_arguments),
                in_parameters,
            },
        };
        self.unit.evals.push(context);
        self.unit.evals.len() as u32 - 1
    }

    fn super_call(&mut self, arguments: &[Element], at: u32) -> Result<()> {
        self.load_from_function(Name::CALLEE, Op::LoadCallee);
        self.emit(Op::SuperConstructor);
        self.load_from_function(Name::NEW_TARGET, Op::LoadNewTarget);
        self.array(arguments)?;
        self.at(at);
        self.emit(Op::SuperCall);
        self.finish_super_call();
        Ok(())
    }

    /// Makes the object on the stack `this` and initializes its fields.
    pub(super) fn finish_super_call(&mut self) {
        let this = self.lookup(Name::THIS_BINDING, u32::MAX);
        self.load_static(this, false);
        self.emit(Op::CheckSuperOnce);
        self.emit(Op::Dup);
        self.store_place(this);
        self.load_from_function(Name::CALLEE, Op::LoadCallee);
        self.init_fields();
    }

    /// `this constructor -> this`
    pub(super) fn init_fields(&mut self) {
        let none = self.emit(Op::LoadFieldInit(0));
        self.emit(Op::Call(0));
        self.emit(Op::Pop);
        self.patch(none);
    }

    fn array(&mut self, elements: &[Element]) -> Result<()> {
        self.emit(Op::NewArray(room_for(elements.len())));
        for element in elements {
            match element {
                Element::Hole => self.emit(Op::ArrayHole),
                Element::Expr(e) => {
                    self.expr(*e)?;
                    self.emit(Op::ArrayPush)
                }
                Element::Spread(e) => {
                    self.expr(*e)?;
                    self.at(self.ast.expr_at(*e));
                    self.emit(Op::ArraySpread)
                }
            };
        }
        Ok(())
    }

    fn object(&mut self, properties: &[Property]) -> Result<()> {
        if self.plain_object(properties)? {
            return Ok(());
        }
        self.emit(Op::NewObject(room_for(properties.len())));
        for property in properties {
            match property {
                Property::Value { name: PropertyName::Static(name), value, .. } => {
                    let is_index = self.text(*name).as_index().is_some();
                    if is_index {
                        self.push_key(*name);
                    }
                    self.named_expr(*value, NameHint::Static(*name))?;
                    if is_index {
                        self.emit(Op::DefineIndex);
                    } else {
                        let site = self.site(*name);
                        self.emit(Op::DefineField(site));
                    }
                }
                Property::Value { name, value, .. } => {
                    self.property_key(*name)?;
                    self.named_expr(*value, NameHint::Key)?;
                    self.emit(Op::DefineIndex);
                }
                Property::Method { name, function, kind } => {
                    self.property_key(*name)?;
                    self.function_expression(*function, NameHint::None)?;
                    self.emit(Op::DefineMethod { kind: *kind, enumerable: true });
                }
                Property::Spread(e) => {
                    self.expr(*e)?;
                    self.emit(Op::CopyProperties);
                }
                Property::Proto(e) => {
                    self.expr(*e)?;
                    self.emit(Op::SetPrototype);
                }
            }
        }
        Ok(())
    }

    /// Compiles a literal of a few different names with values, whose object can
    /// be made at once when all values are there. Says whether it is one.
    fn plain_object(&mut self, properties: &[Property]) -> Result<bool> {
        let literal = self.unit.literals.len();
        let Ok(index) = u16::try_from(literal) else { return Ok(false) };
        if properties.is_empty() || properties.len() > MOST_FIELDS {
            return Ok(false);
        }
        let mut fields: Vec<(Name, ExprId)> = Vec::with_capacity(properties.len());
        for property in properties {
            let Property::Value { name: PropertyName::Static(name), value, .. } = property else {
                return Ok(false);
            };
            if fields.iter().any(|(known, _)| known == name) || self.text(*name).as_index().is_some() {
                return Ok(false);
            }
            fields.push((*name, *value));
        }
        let keys = fields.iter().map(|(name, _)| self.atom(*name)).collect();
        // Those in the values come after it.
        self.unit.literals.push(Literal { keys, made: std::cell::Cell::default() });
        for (name, value) in &fields {
            self.named_expr(*value, NameHint::Static(*name))?;
        }
        self.emit(Op::NewObjectOf { count: fields.len() as u16, literal: index });
        Ok(true)
    }

    /// Pushes a property key, evaluating it if it is computed.
    pub(super) fn property_key(&mut self, name: PropertyName) -> Result<()> {
        match name {
            PropertyName::Static(name) => self.push_key(name),
            PropertyName::Private(name) => self.load(name, u32::MAX),
            PropertyName::Computed(key) => {
                self.expr(key)?;
                self.emit(Op::ToPropertyKey);
            }
        }
        Ok(())
    }

    fn is_async_generator(&self) -> bool {
        self.unit.id.is_some_and(|f| self.ast[f].is_async)
    }

    fn yield_expression(&mut self, argument: Option<ExprId>, delegate: bool, at: u32) -> Result<()> {
        match argument {
            Some(e) => self.expr(e)?,
            None => {
                self.emit(Op::Undefined);
            }
        }
        self.at(at);
        let is_async = self.is_async_generator();
        if delegate {
            return self.yield_delegate(is_async);
        }
        if is_async {
            self.emit(Op::Await);
        }
        self.emit(Op::Yield);
        let next = self.emit(Op::AfterYield(0));
        if is_async {
            self.emit(Op::Await);
        }
        self.return_value()?;
        self.patch(next);
        Ok(())
    }

    fn yield_delegate(&mut self, is_async: bool) -> Result<()> {
        let slot = self.new_locals(5)?;
        let (how, received) = (slot + 3, slot + 4);
        self.emit(if is_async { Op::GetAsyncIterator(slot) } else { Op::GetIterator(slot) });
        self.emit(Op::Int(0));
        self.emit(Op::StoreLocal(how));
        self.emit(Op::Undefined);
        self.emit(Op::StoreLocal(received));

        let start = self.here();
        self.emit(Op::DelegateCall(slot));
        let no_return = self.emit(Op::JumpIfEmptyPop(0));
        if is_async {
            self.emit(Op::Await);
        }
        self.emit(Op::CheckObject);
        let done = self.emit(Op::DelegateDone(0));
        if is_async {
            self.emit(Op::IteratorResultValue);
            self.emit(Op::Yield);
        } else {
            self.emit(Op::YieldResult);
        }
        self.emit(Op::StoreLocal(how));
        self.emit(Op::StoreLocal(received));
        if is_async {
            // A value to return is awaited before the inner iterator sees it.
            self.emit(Op::LoadLocal(how));
            self.emit(Op::Int(RESUME_RETURN as i32));
            let skip = self.emit(Op::JumpUnless { op: BinaryOp::StrictEq, target: 0 });
            let handler = self.emit(Op::PushTry(0));
            self.emit(Op::LoadLocal(received));
            self.emit(Op::Await);
            self.emit(Op::StoreLocal(received));
            self.emit(Op::PopTry);
            self.emit(Op::Loop(start));
            self.patch(handler);
            self.emit(Op::StoreLocal(received));
            self.emit(Op::Int(RESUME_THROW as i32));
            self.emit(Op::StoreLocal(how));
            self.patch(skip);
        }
        self.emit(Op::Loop(start));

        self.patch(no_return);
        self.emit(Op::LoadLocal(received));
        if is_async {
            self.emit(Op::Await);
        }
        self.return_value()?;

        self.patch(done);
        self.emit(Op::LoadLocal(how));
        self.emit(Op::Int(RESUME_RETURN as i32));
        let normal = self.emit(Op::JumpUnless { op: BinaryOp::StrictEq, target: 0 });
        self.return_value()?;
        self.patch(normal);
        Ok(())
    }
}
