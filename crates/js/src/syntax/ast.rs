//! The syntax tree: flat arenas addressed by small ids, so that neither
//! dropping nor sharing a deeply nested program recurses.

use std::cell::Cell;
use std::ops::{Index, IndexMut};
use std::rc::Rc;

use super::names::{Name, Names};
use super::scope::{Scope, ScopeId};

macro_rules! id {
    ($($name:ident),*) => { $(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name(pub u32);
    )* };
}
id!(ExprId, StmtId, PatternId, FunctionId, ClassId);

#[derive(Debug, Default)]
pub struct Ast {
    pub names: Names,
    exprs: Vec<(Expr, u32)>,
    stmts: Vec<(Stmt, u32)>,
    patterns: Vec<(Pattern, u32)>,
    functions: Vec<Function>,
    pub classes: Vec<Class>,
    scopes: Vec<Scope>,
    pub module: ModuleInfo,
    /// For a function that was parsed again: the tree of the whole source,
    /// which has the scopes, and the functions around this one.
    whole: Option<Rc<Ast>>,
    first_function: u32,
    first_scope: u32,
}

/// How to parse a function again after its tree is gone.
#[derive(Clone, Copy, Debug)]
pub struct Again {
    /// Where its parameter list starts. Arrow functions are read from their start.
    pub params_at: u32,
    pub before: Counts,
    /// An `in` would not belong to its body.
    pub no_in: bool,
}

/// How many things of a kind the parser had made at some place.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub functions: u32,
    pub scopes: u32,
    pub synthetic_names: u32,
}

impl Ast {
    /// An empty tree for a piece of `whole`.
    pub fn part_of(whole: Rc<Ast>, before: Counts) -> Self {
        Self {
            first_function: before.functions,
            first_scope: before.scopes,
            whole: Some(whole),
            ..Self::default()
        }
    }

    pub fn counts(&self) -> Counts {
        Counts {
            functions: self.first_function + self.functions.len() as u32,
            scopes: self.first_scope + self.scopes.len() as u32,
            synthetic_names: 0,
        }
    }

    pub fn whole(&self) -> Option<&Rc<Ast>> {
        self.whole.as_ref()
    }

    pub fn add_function(&mut self, function: Function) -> FunctionId {
        self.functions.push(function);
        FunctionId(self.first_function + self.functions.len() as u32 - 1)
    }

    pub fn add_scope(&mut self, scope: Scope) -> ScopeId {
        self.scopes.push(scope);
        ScopeId(self.first_scope + self.scopes.len() as u32 - 1)
    }

    pub fn functions(&self) -> &[Function] {
        &self.functions
    }

    /// For the resolver, which changes them while it looks at the rest.
    pub fn take_scopes(&mut self) -> Vec<Scope> {
        std::mem::take(&mut self.scopes)
    }

    pub fn put_scopes(&mut self, scopes: Vec<Scope>) {
        self.scopes = scopes;
    }

    /// The innermost function that can be parsed by itself and has `id` in it,
    /// or the whole program.
    pub fn again_from(&self, mut id: FunctionId) -> FunctionId {
        while self[id].again.is_none() {
            let mut next = self[self[id].scope].parent;
            while let Some(scope) = next
                && self[scope].function == id
            {
                next = self[scope].parent;
            }
            let Some(scope) = next else { return FunctionId(0) };
            id = self[scope].function;
        }
        id
    }

    /// Lets go of everything that parsing again can bring back.
    pub fn forget_nodes(&mut self) {
        self.exprs = Vec::new();
        self.stmts = Vec::new();
        self.patterns = Vec::new();
        self.classes = Vec::new();
        for function in &mut self.functions {
            function.params = Vec::new();
            function.rest = None;
            function.body = Body::Statements(Vec::new());
        }
    }

    /// Takes what is known of names from the whole tree.
    pub fn finish_part(&mut self) {
        let Some(whole) = &self.whole else { return };
        debug_assert!(
            self.scopes
                .iter()
                .enumerate()
                .all(|(index, scope)| { whole.scopes[self.first_scope as usize + index].kind == scope.kind })
        );
        for (index, function) in self.functions.iter_mut().enumerate() {
            let known = &whole.functions[self.first_function as usize + index];
            debug_assert!(known.start == function.start && known.scope == function.scope);
            function.is_hoisted.set(known.is_hoisted.get());
            function.eval_vars.set(known.eval_vars.get());
        }
        self.scopes = Vec::new();
        self.shrink();
    }

    fn shrink(&mut self) {
        self.exprs.shrink_to_fit();
        self.stmts.shrink_to_fit();
        self.patterns.shrink_to_fit();
        self.functions.shrink_to_fit();
    }

    pub fn add_expr(&mut self, expr: Expr, at: u32) -> ExprId {
        self.exprs.push((expr, at));
        ExprId(self.exprs.len() as u32 - 1)
    }

    pub fn add_stmt(&mut self, stmt: Stmt, at: u32) -> StmtId {
        self.stmts.push((stmt, at));
        StmtId(self.stmts.len() as u32 - 1)
    }

    pub fn add_pattern(&mut self, pattern: Pattern, at: u32) -> PatternId {
        self.patterns.push((pattern, at));
        PatternId(self.patterns.len() as u32 - 1)
    }

    /// Lets go of what is only needed until names are resolved.
    pub fn finish(&mut self) {
        self.names.finish();
        self.shrink();
        self.scopes.shrink_to_fit();
        self.scopes.iter_mut().for_each(|scope| scope.hoisted = Vec::new());
    }

    /// About how many bytes this takes.
    pub fn size(&self) -> usize {
        size_of_val(&*self.exprs)
            + size_of_val(&*self.stmts)
            + size_of_val(&*self.patterns)
            + size_of_val(&*self.functions)
            + size_of_val(&*self.scopes)
            + if self.whole.is_none() { self.names.len() * 48 } else { 0 }
    }

    /// Source offsets of nodes.
    pub fn expr_at(&self, id: ExprId) -> u32 {
        self.exprs[id.0 as usize].1
    }

    pub fn stmt_at(&self, id: StmtId) -> u32 {
        self.stmts[id.0 as usize].1
    }

    pub fn pattern_at(&self, id: PatternId) -> u32 {
        self.patterns[id.0 as usize].1
    }

    pub fn unparenthesized(&self, mut id: ExprId) -> ExprId {
        while let Expr::Paren(inner) = self[id] {
            id = inner;
        }
        id
    }

    /// `IsAnonymousFunctionDefinition`
    pub fn is_anonymous_function(&self, id: ExprId) -> bool {
        match &self[self.unparenthesized(id)] {
            Expr::Function(f) => self[*f].name.is_none(),
            Expr::Class(c) => self[*c].name.is_none(),
            _ => false,
        }
    }
}

macro_rules! index {
    ($($id:ident, $out:ty, $field:ident $(, $tuple:tt)?;)*) => { $(
        impl Index<$id> for Ast {
            type Output = $out;
            fn index(&self, id: $id) -> &$out { &self.$field[id.0 as usize]$(.$tuple)? }
        }
        impl IndexMut<$id> for Ast {
            fn index_mut(&mut self, id: $id) -> &mut $out { &mut self.$field[id.0 as usize]$(.$tuple)? }
        }
    )* };
}
index! {
    ExprId, Expr, exprs, 0;
    StmtId, Stmt, stmts, 0;
    PatternId, Pattern, patterns, 0;
    ClassId, Class, classes;
}

macro_rules! index_part {
    ($($id:ident, $out:ty, $field:ident, $first:ident;)*) => { $(
        impl Index<$id> for Ast {
            type Output = $out;
            fn index(&self, id: $id) -> &$out {
                match (self.$field.get(id.0.wrapping_sub(self.$first) as usize), &self.whole) {
                    (Some(own), _) => own,
                    (None, Some(whole)) => &whole.$field[id.0 as usize],
                    (None, None) => unreachable!("ids come from the tree"),
                }
            }
        }
        impl IndexMut<$id> for Ast {
            fn index_mut(&mut self, id: $id) -> &mut $out {
                &mut self.$field[(id.0 - self.$first) as usize]
            }
        }
    )* };
}
index_part! {
    FunctionId, Function, functions, first_function;
    ScopeId, Scope, scopes, first_scope;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    BitNot,
    Plus,
    Minus,
    Typeof,
    Void,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    InstanceOf,
}

impl BinaryOp {
    pub fn is_comparison(self) -> bool {
        use BinaryOp::{Eq, Ge, Gt, Le, Lt, Ne, StrictEq, StrictNe};
        matches!(self, Lt | Le | Gt | Ge | Eq | Ne | StrictEq | StrictNe)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
    Coalesce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Binary(BinaryOp),
    Logical(LogicalOp),
}

#[derive(Clone, Copy, Debug)]
pub enum Element {
    Hole,
    Expr(ExprId),
    Spread(ExprId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyName {
    Static(Name),
    Computed(ExprId),
    Private(Name),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodKind {
    Method,
    Get,
    Set,
}

impl MethodKind {
    /// What the name of the function starts with.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Method => "",
            Self::Get => "get ",
            Self::Set => "set ",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Property {
    /// Also `{ a }`, and `{ a = 1 }` while it may still become a pattern.
    Value {
        name: PropertyName,
        value: ExprId,
    },
    Method {
        name: PropertyName,
        function: FunctionId,
        kind: MethodKind,
    },
    Spread(ExprId),
    /// `__proto__: value`
    Proto(ExprId),
}

/// Apart from expressions, which would all have to be larger otherwise.
#[derive(Clone, Debug)]
pub struct TemplateParts {
    /// Cooked, unless it has invalid escapes, and raw.
    pub quasis: Vec<(Option<Name>, Name)>,
    pub exprs: Vec<ExprId>,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Ident(Name),
    This,
    NewTarget,
    ImportMeta,
    Null,
    Bool(bool),
    Number(f64),
    String(Name),
    BigInt(Name),
    Regex {
        pattern: Name,
        flags: Name,
    },
    Template(Box<TemplateParts>),
    TaggedTemplate(ExprId, Box<TemplateParts>),
    Array(Vec<Element>),
    Object(Vec<Property>),
    Function(FunctionId),
    Class(ClassId),
    Unary(UnaryOp, ExprId),
    Update {
        target: ExprId,
        increment: bool,
        prefix: bool,
    },
    Binary(BinaryOp, ExprId, ExprId),
    PrivateIn(Name, ExprId),
    Logical(LogicalOp, ExprId, ExprId),
    /// Only a plain assignment can have a destructuring target.
    Assign {
        op: AssignOp,
        target: PatternId,
        value: ExprId,
    },
    Conditional(ExprId, ExprId, ExprId),
    Call {
        callee: ExprId,
        arguments: Vec<Element>,
        optional: bool,
    },
    New {
        callee: ExprId,
        arguments: Vec<Element>,
    },
    Member {
        object: ExprId,
        name: Name,
        optional: bool,
    },
    PrivateMember {
        object: ExprId,
        name: Name,
        optional: bool,
    },
    Index {
        object: ExprId,
        index: ExprId,
        optional: bool,
    },
    SuperMember(Name),
    SuperIndex(ExprId),
    SuperCall(Vec<Element>),
    ImportCall {
        phase: Phase,
        specifier: ExprId,
        options: Option<ExprId>,
    },
    /// Everything a `?.` inside short-circuits.
    OptionalChain(ExprId),
    Sequence(Vec<ExprId>),
    Yield {
        argument: Option<ExprId>,
        delegate: bool,
    },
    Await(ExprId),
    Paren(ExprId),
}

#[derive(Clone, Copy, Debug)]
pub struct PatternElement {
    pub target: PatternId,
    pub default: Option<ExprId>,
}

#[derive(Clone, Debug)]
pub enum Pattern {
    /// A name being declared.
    Binding(Name),
    /// An assignment to an existing variable or property.
    Target(ExprId),
    Array {
        items: Vec<Option<PatternElement>>,
        rest: Option<PatternId>,
    },
    Object {
        properties: Vec<(PropertyName, PatternElement)>,
        rest: Option<PatternId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
    Using,
    AwaitUsing,
}

#[derive(Clone, Debug)]
pub enum ForInit {
    None,
    Expr(ExprId),
    Declaration(StmtId),
}

#[derive(Clone, Copy, Debug)]
pub enum ForTarget {
    Assign(PatternId),
    Declare { kind: VarKind, pattern: PatternId, initializer: Option<ExprId> },
}

#[derive(Clone, Debug)]
pub struct Case {
    pub test: Option<ExprId>,
    pub body: Vec<StmtId>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Empty,
    Expr(ExprId),
    Declare {
        kind: VarKind,
        declarations: Vec<(PatternId, Option<ExprId>)>,
    },
    /// `annex_b` functions in blocks also assign a `var` of the same name.
    Function {
        function: FunctionId,
        annex_b: bool,
    },
    Class(ClassId),
    Return(Option<ExprId>),
    If {
        test: ExprId,
        consequent: StmtId,
        alternate: Option<StmtId>,
    },
    For {
        scope: ScopeId,
        init: ForInit,
        test: Option<ExprId>,
        update: Option<ExprId>,
        body: StmtId,
    },
    ForIn {
        scope: ScopeId,
        target: ForTarget,
        object: ExprId,
        body: StmtId,
    },
    ForOf {
        scope: ScopeId,
        target: ForTarget,
        iterable: ExprId,
        body: StmtId,
        is_await: bool,
    },
    While {
        test: ExprId,
        body: StmtId,
    },
    DoWhile {
        body: StmtId,
        test: ExprId,
    },
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(ExprId),
    Try {
        block: StmtId,
        catch: Option<Catch>,
        finalizer: Option<StmtId>,
    },
    Switch {
        scope: ScopeId,
        discriminant: ExprId,
        cases: Vec<Case>,
    },
    Labeled(Name, StmtId),
    Block {
        scope: ScopeId,
        body: Vec<StmtId>,
    },
    With {
        scope: ScopeId,
        object: ExprId,
        body: StmtId,
    },
    ExportDefault(ExprId),
}

#[derive(Clone, Copy, Debug)]
pub struct Catch {
    pub scope: ScopeId,
    pub parameter: Option<PatternId>,
    pub body: StmtId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionKind {
    /// The top level of a script, module or eval.
    Script,
    Module,
    Eval,
    Normal,
    Arrow,
    Method,
    Getter,
    Setter,
    Constructor,
    DerivedConstructor,
    /// Runs field initializers or a static block with `this` as the target.
    ClassInit,
}

#[derive(Clone, Debug)]
pub enum Body {
    Statements(Vec<StmtId>),
    Expr(ExprId),
    /// Field definitions, for `ClassInit` functions.
    Fields(Vec<FieldInit>),
    /// A class without an explicit constructor.
    DefaultConstructor,
}

#[derive(Clone, Debug)]
pub enum FieldInit {
    Field {
        name: FieldName,
        value: Option<ExprId>,
        at: u32,
        decorated: Option<DecoratedField>,
    },
    StaticBlock(FunctionId),
    /// `is_ready` if the function has its name already, or is a pair of them.
    PrivateMethod {
        name: Name,
        kind: MethodKind,
        binding: Name,
        is_ready: bool,
    },
    /// Runs what decorators of other elements gave to `addInitializer`.
    Added {
        record: Name,
    },
}

/// A field with decorators.
#[derive(Clone, Copy, Debug)]
pub struct DecoratedField {
    /// The class scope binding of the record that `vm/decorator.rs` works with.
    pub record: Name,
    /// The place of the field among the elements in the record.
    pub element: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum FieldName {
    Static(Name),
    Private(Name),
    /// The class scope binding that holds the evaluated key.
    Computed(Name),
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: Option<Name>,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    /// A function expression whose own name is in scope inside it.
    pub binds_own_name: bool,
    pub params: Vec<PatternElement>,
    pub rest: Option<PatternId>,
    pub body: Body,
    pub scope: ScopeId,
    /// Differs from `scope` when parameters have expressions.
    pub body_scope: ScopeId,
    pub start: u32,
    pub end: u32,
    /// A declaration, which exists before the statements around it have run.
    pub is_hoisted: Cell<bool>,
    /// Where a sloppy direct `eval` in the function puts its variables.
    pub eval_vars: Cell<Option<ScopeId>>,
    /// Unless only what is around it can be parsed again.
    pub again: Option<Again>,
}

impl Function {
    pub fn is_arrow(&self) -> bool {
        self.kind == FunctionKind::Arrow
    }

    pub fn has_simple_params(&self, ast: &Ast) -> bool {
        self.rest.is_none()
            && self.params.iter().all(|p| p.default.is_none() && matches!(ast[p.target], Pattern::Binding(_)))
    }
}

#[derive(Clone, Debug)]
pub enum Member {
    Method {
        name: PropertyName,
        function: FunctionId,
        kind: MethodKind,
        is_static: bool,
    },
    /// A private instance method, kept in the class scope until instances get it.
    PrivateMethod {
        name: Name,
        function: FunctionId,
        kind: MethodKind,
        binding: Name,
    },
    /// Evaluates a computed field key and keeps it in the class scope.
    FieldKey {
        key: ExprId,
        binding: Name,
    },
    /// An `accessor` field: a getter and setter over private storage.
    Accessor {
        name: PropertyName,
        storage: Name,
        is_static: bool,
        /// Where the class scope keeps the functions until instances get them,
        /// for private names.
        binding: Option<Name>,
    },
    /// The decorators of the next member.
    Decorators(Vec<ExprId>),
    /// A field with decorators. Others are only in the function that initializes them.
    DecoratedField {
        name: FieldName,
        is_static: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Class {
    pub name: Option<Name>,
    pub scope: ScopeId,
    pub decorators: Vec<ExprId>,
    /// The binding of the record of a class in which anything has decorators.
    pub record: Option<Name>,
    pub heritage: Option<ExprId>,
    pub constructor: FunctionId,
    pub members: Vec<Member>,
    pub instance_init: Option<FunctionId>,
    pub static_init: Option<FunctionId>,
    pub private_names: Vec<Name>,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportName {
    Name(Name),
    /// All exports, or for `import defer`, a namespace that evaluates the module when it is used.
    Namespace,
    /// The module's source, from `import source`.
    Source,
}

/// How far an import takes a module.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// `import source` loads it, but not what it needs.
    Source,
    /// `import defer` also links it.
    Defer,
    #[default]
    Evaluation,
}

#[derive(Clone, Debug)]
pub struct ImportEntry {
    pub request: u32,
    pub name: ImportName,
    pub local: Name,
}

/// What a module imports and exports, from its syntax alone.
#[derive(Clone, Debug, Default)]
pub struct ModuleInfo {
    /// Specifiers with their `type` attribute, if any.
    pub requests: Vec<(Name, Option<Name>, Phase)>,
    pub imports: Vec<ImportEntry>,
    /// Exported name to local name.
    pub local_exports: Vec<(Name, Name)>,
    pub indirect_exports: Vec<(Name, u32, ImportName)>,
    pub star_exports: Vec<u32>,
    pub has_top_level_await: bool,
}
