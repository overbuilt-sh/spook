//! A recursive descent parser.
//!
//! Text that may turn out to be a pattern or arrow function parameters is read
//! as an expression first and then converted, see `pattern.rs`.

mod class;
mod expression;
mod function;
mod module;
mod pattern;
mod statement;

use super::SyntaxError;
use super::ast::*;
use super::lexer::{Lexer, T, Token};
use super::names::Name;
use super::scope::{BindingKind, Scope, ScopeId, ScopeKind};
use std::cell::Cell;
use std::rc::Rc;

use crate::stack::StackLimit;

type Result<T> = std::result::Result<T, SyntaxError>;

const MAX_SOURCE_BYTES: usize = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Script,
    Module,
    Eval,
}

/// What surrounds the source. Only a direct `eval` has any of these.
#[derive(Clone, Debug)]
pub struct ParseOptions {
    pub goal: Goal,
    pub strict: bool,
    pub super_property: bool,
    pub super_call: bool,
    pub new_target: bool,
    pub forbid_arguments: bool,
    /// The source has stand-ins for lone surrogates.
    pub has_surrogates: bool,
    /// Private names that are in scope, with their `#`.
    pub private_names: Vec<crate::string::JsString>,
    pub stack: StackLimit,
}

impl ParseOptions {
    pub fn new(goal: Goal, stack: StackLimit) -> Self {
        Self {
            goal,
            strict: goal == Goal::Module,
            super_property: false,
            super_call: false,
            new_target: false,
            forbid_arguments: false,
            has_surrogates: false,
            private_names: Vec::new(),
            stack,
        }
    }
}

/// What the function being parsed allows.
struct FunctionState {
    id: FunctionId,
    strict: bool,
    is_async: bool,
    is_generator: bool,
    super_property: bool,
    super_call: bool,
    new_target: bool,
    /// Class field initializers and static blocks may not mention `arguments`.
    forbid_arguments: bool,
    static_block: bool,
    can_return: bool,
    labels: Vec<(Name, bool)>,
    loops: u32,
    switches: u32,
    /// Functions in blocks that may also get a `var`: statement, name and enclosing scopes.
    block_functions: Vec<(StmtId, Name, Vec<ScopeId>)>,
    /// Async and generator functions in blocks, which sloppy code may not redeclare either.
    special_functions: Vec<(ScopeId, Name)>,
}

#[derive(Default)]
struct ClassState {
    declared: Vec<(Name, Option<MethodKind>, bool)>,
    used: Vec<(Name, u32)>,
    static_blocks: Vec<FunctionId>,
}

struct Parser<'s> {
    lexer: Lexer<'s>,
    ast: Ast,
    token: Token,
    previous_end: u32,
    state: FunctionState,
    scopes: Vec<ScopeId>,
    classes: Vec<ClassState>,
    is_module: bool,
    /// An `in` here would belong to the `for` around the expression.
    no_in: bool,
    /// Something only a pattern may contain, waiting for one: `{ a = 1 }`.
    cover_error: Option<(u32, &'static str)>,
    /// An operand that has been read already.
    pending: Option<ExprId>,
    /// Where the last `yield` or `await` expression was.
    last_suspension: Option<u32>,
    /// Where `await` was last used as a name, which async arrow parameters may not do.
    await_name: Cell<Option<u32>>,
    /// The last argument list ended in a comma.
    trailing_comma: bool,
    /// Starts of literals like `[...a,]`, which cannot become patterns.
    trailing_spreads: Vec<u32>,
    /// The scope depth of the innermost `switch` body.
    switch_case_level: usize,
    /// `export default class {}`
    anonymous_class_allowed: bool,
    /// Decorators that were read before the class or its `export`, with the
    /// start of the class if it includes them.
    early_decorators: Option<(Option<u32>, Vec<ExprId>)>,
    synthetic_names: u32,
    /// The function that is parsed again, in a source that is known to be valid.
    again: Option<FunctionId>,
    options: ParseOptions,
}

pub fn parse(source: &str, options: ParseOptions) -> Result<Ast> {
    let mut parser = Parser::new(source, options)?;
    let kind = match parser.options.goal {
        Goal::Script => (FunctionKind::Script, ScopeKind::Global),
        Goal::Module => (FunctionKind::Module, ScopeKind::Module),
        Goal::Eval => (FunctionKind::Eval, ScopeKind::Eval),
    };
    parser.program(kind.0, kind.1, source.len() as u32)?;
    Ok(parser.finish())
}

/// Parses a script that is a function around a named one, which is function 2 of
/// the result. The name of that is not visible inside.
pub fn parse_maker(source: &str, options: ParseOptions) -> Result<Ast> {
    let mut ast = parse(source, options)?;
    ast[FunctionId(2)].binds_own_name = false;
    Ok(ast)
}

/// Parses the source `new Function` builds: exactly one function expression.
/// It is function 1 of the result; function 0 is the program around it.
pub fn parse_function(source: &str, options: ParseOptions) -> Result<Ast> {
    let mut parser = Parser::new(source, options)?;
    parser.lexer.html_comments = true;
    let scope = parser.push_scope(ScopeKind::Global);
    parser.ast[FunctionId(0)].scope = scope;
    parser.ast[FunctionId(0)].body_scope = scope;
    let expr = parser.assignment()?;
    let Expr::Function(function) = parser.ast[expr] else { return parser.unexpected() };
    if parser.token.kind != T::End {
        return parser.unexpected();
    }
    // The name is not visible inside.
    parser.ast[function].binds_own_name = false;
    let stmt = parser.ast.add_stmt(Stmt::Expr(expr), 0);
    parser.ast[FunctionId(0)].body = Body::Statements(vec![stmt]);
    Ok(parser.finish())
}

/// Parses the function `id` again, after `whole` has let go of its nodes. The
/// functions in it are left out, and the result refers to the scopes of `whole`.
///
/// V8 also skips inner functions that it has seen before:
/// <https://v8.dev/blog/preparser>
pub fn parse_again(source: &str, whole: &Rc<Ast>, id: FunctionId, stack: StackLimit) -> Result<Ast> {
    let function = &whole[id];
    let Some(again) = function.again else { unreachable!("these have no nodes") };
    let goal = match whole[FunctionId(0)].kind {
        FunctionKind::Module => Goal::Module,
        FunctionKind::Eval => Goal::Eval,
        _ => Goal::Script,
    };
    let mut lexer = Lexer::with_names(source, goal != Goal::Module, whole.names.clone());
    let mut options = ParseOptions::new(goal, stack);
    // What is an error here or not has been checked before.
    options.strict = function.strict;
    (options.super_property, options.super_call, options.new_target) = (true, true, true);
    lexer.seek(match again.from {
        AgainFrom::Params(at) | AgainFrom::Class { at, .. } => at,
        AgainFrom::Arrow { .. } => function.start,
    });
    let mut parser = Parser::with(lexer, Ast::part_of(Rc::clone(whole), again.before), options)?;
    parser.scopes.push(ScopeId(0));
    parser.synthetic_names = again.before.synthetic_names;
    parser.again = Some(id);
    match again.from {
        AgainFrom::Params(_) => {
            parser.function_rest(&function::Header {
                name: function.name,
                is_async: function.is_async,
                is_generator: function.is_generator,
                binds_own_name: function.binds_own_name,
                ..function::Header::new(function.kind, function.start)
            })?;
        }
        AgainFrom::Arrow { no_in } => {
            parser.no_in = no_in;
            parser.assignment()?;
        }
        AgainFrom::Class { is_async, is_generator, has_decorators, .. } => {
            (parser.state.is_async, parser.state.is_generator) = (is_async, is_generator);
            if has_decorators {
                // Only whether there were any matters here.
                parser.early_decorators = Some((None, vec![ExprId(0)]));
            }
            parser.class(false)?;
        }
    }
    let mut part = parser.finish();
    part.finish_part();
    Ok(part)
}

impl<'s> Parser<'s> {
    fn new(source: &'s str, options: ParseOptions) -> Result<Self> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(SyntaxError::new("Source is too long", 0));
        }
        let is_module = options.goal == Goal::Module;
        let mut lexer = Lexer::new(source, !is_module);
        lexer.names.has_surrogates = options.has_surrogates;
        let mut ast = Ast::default();
        ast.add_function(empty_function(FunctionKind::Script, 0));
        Self::with(lexer, ast, options)
    }

    fn with(mut lexer: Lexer<'s>, ast: Ast, options: ParseOptions) -> Result<Self> {
        let is_module = options.goal == Goal::Module;
        let token = lexer.next()?;
        let id = FunctionId(0);
        let state = FunctionState {
            id,
            strict: options.strict,
            is_async: is_module,
            is_generator: false,
            super_property: options.super_property,
            super_call: options.super_call,
            new_target: options.new_target,
            forbid_arguments: options.forbid_arguments,
            static_block: false,
            can_return: false,
            labels: Vec::new(),
            loops: 0,
            switches: 0,
            block_functions: Vec::new(),
            special_functions: Vec::new(),
        };
        Ok(Self {
            lexer,
            ast,
            token,
            previous_end: 0,
            state,
            scopes: Vec::new(),
            classes: Vec::new(),
            is_module,
            no_in: false,
            cover_error: None,
            pending: None,
            last_suspension: None,
            trailing_comma: false,
            trailing_spreads: Vec::new(),
            await_name: Cell::new(None),
            switch_case_level: 0,
            anonymous_class_allowed: false,
            early_decorators: None,
            synthetic_names: 0,
            again: None,
            options,
        })
    }

    fn finish(self) -> Ast {
        let mut ast = self.ast;
        ast.names = self.lexer.names;
        ast
    }

    fn program(&mut self, kind: FunctionKind, scope_kind: ScopeKind, end: u32) -> Result<()> {
        let scope = self.push_scope(scope_kind);
        let body =
            if self.is_module { self.module_items()? } else { self.function_statements(T::End, true)? };
        let function = &mut self.ast[FunctionId(0)];
        function.kind = kind;
        function.strict = self.state.strict;
        function.is_async = self.is_module;
        function.scope = scope;
        function.body_scope = scope;
        function.body = Body::Statements(body);
        function.end = end;
        Ok(())
    }

    // Tokens.

    fn advance(&mut self) -> Result<Token> {
        let next = self.lexer.next()?;
        self.previous_end = self.token.end;
        Ok(std::mem::replace(&mut self.token, next))
    }

    /// The token after the current one.
    fn peek(&mut self) -> Result<Token> {
        let next = self.lexer.next();
        self.lexer.seek(self.token.end);
        next
    }

    fn at(&self, kind: T) -> bool {
        self.token.kind == kind
    }

    fn at_word(&self, name: Name) -> bool {
        self.token.kind == T::Word(name) && !self.token.escaped
    }

    fn eat(&mut self, kind: T) -> Result<bool> {
        let found = self.at(kind);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn eat_word(&mut self, name: Name) -> Result<bool> {
        let found = self.at_word(name);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn expect(&mut self, kind: T) -> Result<Token> {
        if self.at(kind) { self.advance() } else { self.unexpected() }
    }

    fn expect_word(&mut self, name: Name) -> Result<Token> {
        if self.at_word(name) { self.advance() } else { self.unexpected() }
    }

    /// Automatic semicolon insertion.
    fn semicolon(&mut self) -> Result<()> {
        if self.eat(T::Semicolon)?
            || self.token.newline_before
            || matches!(self.token.kind, T::RBrace | T::End)
        {
            return Ok(());
        }
        self.unexpected()
    }

    fn unexpected<R>(&self) -> Result<R> {
        self.unexpected_token(self.token)
    }

    fn unexpected_token<R>(&self, token: Token) -> Result<R> {
        let message = match token.kind {
            T::End => "Unexpected end of input".to_owned(),
            T::Word(name) => format!("Unexpected token '{}'", self.lexer.names.get(name)),
            T::String(_) => "Unexpected string".to_owned(),
            T::Number(_) | T::BigInt(_) => "Unexpected number".to_owned(),
            T::Template { .. } => "Unexpected template string".to_owned(),
            _ => format!("Unexpected token '{}'", self.lexer.text(token)),
        };
        Err(SyntaxError::new(message, token.start))
    }

    fn error<R>(&self, at: u32, message: impl Into<String>) -> Result<R> {
        Err(SyntaxError::new(message, at))
    }

    fn check_depth(&self) -> Result<()> {
        if self.options.stack.is_exceeded() {
            return self.error(self.token.start, "Program is nested too deeply");
        }
        Ok(())
    }

    fn synthetic_name(&mut self, prefix: &str) -> Name {
        self.synthetic_names += 1;
        let text = format!("%{prefix}{}", self.synthetic_names);
        self.lexer.names.intern_latin1(text.as_bytes())
    }

    fn expr(&mut self, expr: Expr, at: u32) -> ExprId {
        self.ast.add_expr(expr, at)
    }

    /// What there is before a function that starts here.
    fn counts(&self) -> Counts {
        Counts { synthetic_names: self.synthetic_names, ..self.ast.counts() }
    }

    /// Goes past the next function, if that is one inside of what is parsed again.
    fn skip_function(&mut self, is_arrow: bool) -> Result<Option<FunctionId>> {
        let (Some(again), Some(whole)) = (self.again, self.ast.whole()) else { return Ok(None) };
        let id = FunctionId(self.ast.counts().functions);
        if id == again || id.0 as usize >= whole.functions().len() {
            return Ok(None);
        }
        let function = &whole[id];
        // Nothing else that starts here would have made the next function.
        if function.is_arrow() != is_arrow || (is_arrow && function.start != self.token.start) {
            return Ok(None);
        }
        let Some(Again { after, end, .. }) = function.again else { return Ok(None) };
        let function = function.clone();
        let id = self.ast.add_unread(function, after);
        self.synthetic_names = after.synthetic_names;
        self.lexer.seek(end);
        self.token = self.lexer.next()?;
        self.previous_end = end;
        Ok(Some(id))
    }

    // Scopes.

    fn new_scope(&mut self, kind: ScopeKind) -> ScopeId {
        self.ast.add_scope(Scope::new(kind, self.state.id))
    }

    fn push_scope(&mut self, kind: ScopeKind) -> ScopeId {
        let scope = self.new_scope(kind);
        self.scopes.push(scope);
        scope
    }

    fn scope(&self) -> ScopeId {
        *self.scopes.last().expect("the program scope is never popped")
    }

    fn already_declared<R>(&self, name: Name, at: u32) -> Result<R> {
        let name = self.lexer.names.get(name);
        self.error(at, format!("Identifier '{name}' has already been declared"))
    }

    /// Declares `let`, `const`, a class or a block function in the current scope.
    fn declare_lexical(&mut self, name: Name, kind: BindingKind, at: u32, declared_at: u32) -> Result<()> {
        let id = self.scope();
        let scope = &self.ast[id];
        if let Some(existing) = scope.get(name) {
            let both_functions = existing.kind == BindingKind::BlockFunction
                && kind == BindingKind::BlockFunction
                && !self.state.special_functions.contains(&(id, name));
            if both_functions && !self.state.strict {
                return Ok(());
            }
            return self.already_declared(name, at);
        }
        if scope.hoisted.contains(&name) {
            return self.already_declared(name, at);
        }
        // A function body and a catch body cannot redeclare the parameters around them.
        let outer = self.scopes.len().checked_sub(2).map(|i| self.scopes[i]);
        if let Some(outer) = outer {
            let conflicts = match (scope.kind, self.ast[outer].kind) {
                (ScopeKind::Body, _) | (_, ScopeKind::Catch | ScopeKind::SimpleCatch) => {
                    self.ast[outer].get(name).is_some_and(|b| b.kind != BindingKind::FunctionName)
                }
                _ => false,
            };
            if conflicts {
                return self.already_declared(name, at);
            }
        }
        self.ast[id].declare(name, kind, declared_at);
        Ok(())
    }

    /// Declares a `var` (or function-level function), hoisting it to the function.
    fn declare_var(&mut self, name: Name, kind: BindingKind, at: u32) -> Result<()> {
        for index in (0..self.scopes.len()).rev() {
            let id = self.scopes[index];
            let scope = &mut self.ast[id];
            let is_top = matches!(
                scope.kind,
                ScopeKind::Function
                    | ScopeKind::Body
                    | ScopeKind::Global
                    | ScopeKind::Module
                    | ScopeKind::Eval
            );
            let existing = scope.find(name).map(|i| &mut scope.bindings[i]);
            match existing {
                Some(b) if b.kind.is_lexical() => return self.already_declared(name, at),
                Some(b) if b.kind == BindingKind::CatchParam && scope.kind == ScopeKind::Catch => {
                    return self.already_declared(name, at);
                }
                Some(b) if is_top => {
                    if kind == BindingKind::Function && b.kind == BindingKind::Var {
                        b.kind = kind;
                    }
                    return Ok(());
                }
                _ if is_top => {
                    scope.declare(name, kind, 0);
                    return Ok(());
                }
                _ => {
                    if !scope.hoisted.contains(&name) {
                        scope.hoisted.push(name);
                    }
                }
            }
        }
        Ok(())
    }

    /// Annex B.3.3: functions in blocks of sloppy code also assign a `var`,
    /// unless a `var` of that name would be an error.
    fn hoist_block_functions(&mut self) {
        for (stmt, name, scopes) in std::mem::take(&mut self.state.block_functions) {
            let blocked = scopes.iter().rev().skip(1).any(|scope| {
                let scope = &self.ast[*scope];
                scope.get(name).is_some_and(|b| {
                    b.kind.is_lexical()
                        || b.kind == BindingKind::Param
                        || (b.kind == BindingKind::CatchParam && scope.kind == ScopeKind::Catch)
                })
            });
            if blocked {
                continue;
            }
            let Some(top) = scopes.first() else { continue };
            // With separate scopes, a parameter of the same name also blocks it.
            if self.ast[*top].kind == ScopeKind::Body {
                let params = self.ast[self.state.id].scope;
                if params != *top && self.ast[params].get(name).is_some_and(|b| b.kind == BindingKind::Param)
                {
                    continue;
                }
            }
            if self.ast[*top].get(name).is_none() {
                self.ast[*top].declare(name, BindingKind::Var, 0);
            }
            for scope in &scopes[1..scopes.len() - 1] {
                self.ast[*scope].hoisted.push(name);
            }
            if let Stmt::Function { annex_b, .. } = &mut self.ast[stmt] {
                *annex_b = true;
            }
        }
    }

    // Identifiers.

    fn check_identifier(&self, name: Name, at: u32) -> Result<()> {
        let state = &self.state;
        let reserved = name.is_reserved()
            || (state.strict && name.is_strict_reserved())
            || (name == Name::YIELD && state.is_generator)
            || (name == Name::AWAIT && (state.is_async || self.is_module || state.static_block));
        if reserved {
            let name = self.lexer.names.get(name);
            return self.error(at, format!("Unexpected reserved word '{name}'"));
        }
        if name == Name::AWAIT {
            self.await_name.set(Some(at));
        }
        Ok(())
    }

    /// Checks a name that is used as a variable.
    fn check_reference(&self, name: Name, at: u32) -> Result<()> {
        self.check_identifier(name, at)?;
        if name == Name::ARGUMENTS && self.state.forbid_arguments {
            return self.error(at, "'arguments' is not allowed in class field initializer or static block");
        }
        Ok(())
    }

    fn check_binding_name(&self, name: Name, at: u32) -> Result<()> {
        self.check_identifier(name, at)?;
        if self.state.strict && matches!(name, Name::EVAL | Name::ARGUMENTS) {
            return self.error(at, "Unexpected eval or arguments in strict mode");
        }
        Ok(())
    }

    fn binding_identifier(&mut self) -> Result<Name> {
        let T::Word(name) = self.token.kind else { return self.unexpected() };
        self.check_binding_name(name, self.token.start)?;
        self.advance()?;
        Ok(name)
    }
}

fn empty_function(kind: FunctionKind, start: u32) -> Function {
    Function {
        name: None,
        kind,
        is_async: false,
        is_generator: false,
        strict: false,
        binds_own_name: false,
        params: Vec::new(),
        rest: None,
        param_count: 0,
        length: 0,
        body: Body::Statements(Vec::new()),
        scope: ScopeId(0),
        body_scope: ScopeId(0),
        start,
        end: start,
        is_hoisted: Cell::new(false),
        eval_vars: Cell::new(None),
        reads_arguments_only: Cell::new(false),
        again: None,
    }
}
