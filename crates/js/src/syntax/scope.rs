use super::ast::FunctionId;
use super::names::Name;
use crate::hash::FastMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScopeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    /// Parameters, and usually also the body of a function.
    Function,
    /// A function body kept apart from its parameters.
    Body,
    Block,
    /// The parameter of a `catch`.
    Catch,
    /// `catch (e)` with a plain name, which a `var e` inside may repeat.
    SimpleCatch,
    Class,
    With,
    /// Variables that a direct `eval` adds to a sloppy function.
    EvalVars,
    /// Top level of a script: its bindings live on the global environment.
    Global,
    Module,
    Eval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Var,
    /// A function declaration at function level, which behaves like `var`.
    Function,
    /// A function declaration in a block.
    BlockFunction,
    Param,
    CatchParam,
    Let,
    Const,
    Class,
    Import,
    /// A function expression's own name. Assignments are ignored or, in strict code, throw.
    FunctionName,
    /// Bindings the compiler adds, such as `this` for arrow functions.
    Internal,
    PrivateName,
}

impl BindingKind {
    pub fn is_lexical(self) -> bool {
        matches!(self, Self::BlockFunction | Self::Let | Self::Const | Self::Class | Self::Import)
    }

    /// Whether the binding is unusable until its declaration runs.
    pub fn has_dead_zone(self) -> bool {
        matches!(self, Self::Let | Self::Const | Self::Class)
    }

    pub fn is_immutable(self) -> bool {
        matches!(self, Self::Const | Self::Import)
    }
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub name: Name,
    pub kind: BindingKind,
    /// Used by an inner function, so it has to live on the heap.
    pub captured: bool,
    /// Something besides the declaration itself gives it a value.
    pub assigned: bool,
    /// Some use may run before the declaration.
    pub needs_check: bool,
    /// Where the declaration is complete. Later uses in the same function are safe.
    pub declared_at: u32,
    /// Slot in the environment, once captured bindings are numbered.
    pub slot: u32,
}

#[derive(Clone, Debug)]
pub struct Scope {
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    pub function: FunctionId,
    pub bindings: Vec<Binding>,
    index: FastMap<Name, u32>,
    /// `var` names that were hoisted through this scope.
    pub hoisted: Vec<Name>,
    /// A direct `eval` can see this scope, so every binding has to stay addressable.
    pub visible_to_eval: bool,
    /// How many bindings live in the scope's environment.
    pub environment_size: u32,
}

const LINEAR_LIMIT: usize = 8;

impl Scope {
    pub fn new(kind: ScopeKind, function: FunctionId) -> Self {
        Self {
            kind,
            parent: None,
            function,
            bindings: Vec::new(),
            index: FastMap::default(),
            hoisted: Vec::new(),
            visible_to_eval: false,
            environment_size: 0,
        }
    }

    pub fn find(&self, name: Name) -> Option<usize> {
        if self.bindings.len() <= LINEAR_LIMIT {
            return self.bindings.iter().position(|b| b.name == name);
        }
        self.index.get(&name).map(|i| *i as usize)
    }

    pub fn get(&self, name: Name) -> Option<&Binding> {
        self.find(name).map(|i| &self.bindings[i])
    }

    pub fn declare(&mut self, name: Name, kind: BindingKind, declared_at: u32) -> usize {
        let index = self.bindings.len();
        self.bindings.push(Binding {
            name,
            kind,
            captured: false,
            assigned: false,
            needs_check: false,
            declared_at,
            slot: 0,
        });
        if index == LINEAR_LIMIT {
            self.index = self.bindings.iter().enumerate().map(|(i, b)| (b.name, i as u32)).collect();
        } else if index > LINEAR_LIMIT {
            self.index.insert(name, index as u32);
        }
        index
    }

    /// Whether the scope looks names up in an object at run time.
    pub fn is_dynamic(&self) -> bool {
        matches!(self.kind, ScopeKind::With | ScopeKind::EvalVars)
    }

    pub fn has_environment(&self) -> bool {
        self.environment_size > 0
    }
}
