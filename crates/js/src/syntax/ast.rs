//! The syntax tree: flat arenas addressed by small ids, so that neither
//! dropping nor sharing a deeply nested program recurses.

use std::cell::Cell;
use std::ops::{Index, IndexMut};
use std::rc::Rc;

use super::names::{LooseNames, Name, Names};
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
    functions: Numbered<Function>,
    pub classes: Vec<Class>,
    scopes: Numbered<Scope>,
    pub module: ModuleInfo,
    /// For a function that was parsed again: the tree of the whole source,
    /// which has the scopes, and the functions around this one.
    whole: Option<Rc<Ast>>,
}

/// The tree of a whole source, in a form that can go to another thread.
pub struct LooseAst {
    names: LooseNames,
    exprs: Vec<(Expr, u32)>,
    stmts: Vec<(Stmt, u32)>,
    patterns: Vec<(Pattern, u32)>,
    functions: Numbered<Function>,
    classes: Vec<Class>,
    scopes: Numbered<Scope>,
    module: ModuleInfo,
}

impl From<Ast> for LooseAst {
    fn from(ast: Ast) -> Self {
        let Ast { names, exprs, stmts, patterns, functions, classes, scopes, module, whole } = ast;
        debug_assert!(whole.is_none(), "a part of a tree stays with the rest");
        Self { names: names.into(), exprs, stmts, patterns, functions, classes, scopes, module }
    }
}

impl From<LooseAst> for Ast {
    fn from(loose: LooseAst) -> Self {
        let LooseAst { names, exprs, stmts, patterns, functions, classes, scopes, module } = loose;
        Self { names: names.into(), exprs, stmts, patterns, functions, classes, scopes, module, whole: None }
    }
}

/// Things with ids that count up, which may start later and leave some out.
#[derive(Debug)]
struct Numbered<T> {
    items: Vec<T>,
    /// The ids of the items, unless they are all there.
    ids: Option<Vec<u32>>,
    next: u32,
}

impl<T> Default for Numbered<T> {
    fn default() -> Self {
        Self { items: Vec::new(), ids: None, next: 0 }
    }
}

impl<T> Numbered<T> {
    fn starting_at(next: u32) -> Self {
        Self { items: Vec::new(), ids: Some(Vec::new()), next }
    }

    fn push(&mut self, item: T) -> u32 {
        self.items.push(item);
        if let Some(ids) = &mut self.ids {
            ids.push(self.next);
        }
        self.next += 1;
        self.next - 1
    }

    #[inline]
    fn index(&self, id: u32) -> Option<usize> {
        match &self.ids {
            None => Some(id as usize),
            Some(ids) => ids.binary_search(&id).ok(),
        }
    }

    #[inline]
    fn get(&self, id: u32) -> Option<&T> {
        self.items.get(self.index(id)?)
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut T> {
        let index = self.index(id)?;
        self.items.get_mut(index)
    }
}

/// How to parse a function again after its tree is gone.
#[derive(Clone, Copy, Debug)]
pub struct Again {
    pub from: AgainFrom,
    /// What the parser had made before this, and once it was done.
    pub before: Counts,
    pub after: Counts,
    /// Where the function ends. For constructors, `Function::end` is the end
    /// of the class.
    pub end: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum AgainFrom {
    /// The parameter list, which starts here.
    Params(u32),
    /// The start of an arrow function. An `in` might not belong to its body.
    Arrow { no_in: bool },
    /// The class whose fields this initializes, or whose static block it is.
    Class { at: u32, is_async: bool, is_generator: bool, has_decorators: bool },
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
            functions: Numbered::starting_at(before.functions),
            scopes: Numbered::starting_at(before.scopes),
            whole: Some(whole),
            ..Self::default()
        }
    }

    pub fn counts(&self) -> Counts {
        Counts { functions: self.functions.next, scopes: self.scopes.next, synthetic_names: 0 }
    }

    pub fn whole(&self) -> Option<&Rc<Ast>> {
        self.whole.as_ref()
    }

    pub fn add_function(&mut self, function: Function) -> FunctionId {
        FunctionId(self.functions.push(function))
    }

    /// Adds a function without what is in it.
    pub fn add_unread(&mut self, function: Function, after: Counts) -> FunctionId {
        let id = self.add_function(function);
        self.functions.next = after.functions;
        self.scopes.next = after.scopes;
        id
    }

    pub fn add_scope(&mut self, scope: Scope) -> ScopeId {
        ScopeId(self.scopes.push(scope))
    }

    pub fn functions(&self) -> &[Function] {
        &self.functions.items
    }

    /// For the resolver, which changes them while it looks at the rest.
    pub fn take_scopes(&mut self) -> Vec<Scope> {
        std::mem::take(&mut self.scopes.items)
    }

    pub fn put_scopes(&mut self, scopes: Vec<Scope>) {
        self.scopes.items = scopes;
    }

    /// Lets go of everything that parsing again can bring back.
    pub fn forget_nodes(&mut self) {
        self.exprs = Vec::new();
        self.stmts = Vec::new();
        self.patterns = Vec::new();
        self.classes = Vec::new();
        for function in &mut self.functions.items {
            function.params = Vec::new();
            function.rest = None;
            if !matches!(function.body, Body::DefaultConstructor) {
                function.body = Body::Statements(Vec::new());
            }
        }
    }

    /// Takes what is known of names from the whole tree.
    pub fn finish_part(&mut self) {
        let Some(whole) = &self.whole else { return };
        for (index, function) in self.functions.items.iter_mut().enumerate() {
            let id = self.functions.ids.as_ref().map_or(index as u32, |ids| ids[index]);
            let known = &whole[FunctionId(id)];
            debug_assert!(known.kind == function.kind && known.scope == function.scope);
            (function.name, function.start, function.end) = (known.name, known.start, known.end);
            function.is_hoisted.set(known.is_hoisted.get());
            function.eval_vars.set(known.eval_vars.get());
            function.reads_arguments_only.set(known.reads_arguments_only.get());
        }
        self.scopes = Numbered::starting_at(0);
    }

    fn shrink(&mut self) {
        self.exprs.shrink_to_fit();
        self.stmts.shrink_to_fit();
        self.patterns.shrink_to_fit();
        self.functions.items.shrink_to_fit();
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
        self.scopes.items.shrink_to_fit();
        self.scopes.items.iter_mut().for_each(|scope| scope.hoisted = Vec::new());
    }

    /// About how many bytes this takes.
    pub fn size(&self) -> usize {
        size_of_val(&*self.exprs)
            + size_of_val(&*self.stmts)
            + size_of_val(&*self.patterns)
            + size_of_val(&*self.functions.items)
            + size_of_val(&*self.scopes.items)
            + self.names.len() * 48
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
    ($($id:ident, $out:ty, $field:ident;)*) => { $(
        impl Index<$id> for Ast {
            type Output = $out;
            fn index(&self, id: $id) -> &$out {
                match (self.$field.get(id.0), &self.whole) {
                    (Some(own), _) => own,
                    (None, Some(whole)) => &whole[id],
                    (None, None) => unreachable!("ids come from the tree"),
                }
            }
        }
        impl IndexMut<$id> for Ast {
            fn index_mut(&mut self, id: $id) -> &mut $out {
                self.$field.get_mut(id.0).expect("only what was just parsed changes")
            }
        }
    )* };
}
index_part! {
    FunctionId, Function, functions;
    ScopeId, Scope, scopes;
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
    /// How many parameters there are, and how many before one that is optional.
    pub param_count: u32,
    pub length: u32,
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
    /// All that it does with `arguments` is to read elements and the length, and
    /// to give them to `apply`. No parameter that they share is changed either,
    /// so there does not have to be an object.
    pub reads_arguments_only: Cell<bool>,
    /// All but programs and default constructors have this.
    pub again: Option<Again>,
}

/// Something that is done with `arguments` and needs no object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgumentsUse {
    Length,
    Element(ExprId),
    /// `function.apply(this, arguments)`, with what `this` is to be.
    Apply(ExprId),
}

impl Ast {
    /// What an expression does with `arguments`, if that needs no object.
    /// Places to assign to or to delete, and what is called, are no such uses.
    pub fn arguments_use(&self, expr: &Expr) -> Option<ArgumentsUse> {
        let is_arguments = |id: ExprId| matches!(self[id], Expr::Ident(Name::ARGUMENTS));
        match expr {
            Expr::Member { object, name: Name::LENGTH, optional: false } if is_arguments(*object) => {
                Some(ArgumentsUse::Length)
            }
            Expr::Index { object, index, optional: false } if is_arguments(*object) => {
                Some(ArgumentsUse::Element(*index))
            }
            Expr::Call { callee, arguments, optional: false } => match arguments[..] {
                [Element::Expr(this), Element::Expr(list)]
                    if is_arguments(list)
                        && matches!(
                            self[*callee],
                            Expr::Member { name: Name::APPLY, optional: false, .. }
                        ) =>
                {
                    Some(ArgumentsUse::Apply(this))
                }
                _ => None,
            },
            _ => None,
        }
    }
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
