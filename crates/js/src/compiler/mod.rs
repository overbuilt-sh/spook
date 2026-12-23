//! Syntax tree to bytecode.
//!
//! Between statements the operand stack is empty: whatever has to outlive an
//! expression, such as the iterator of a `for-of` loop, lives in a local.
//! That makes jumps out of nested statements simple, see `control.rs`.

mod class;
mod code;
mod control;
mod expression;
mod function;
mod op;
mod pattern;
mod statement;
mod variable;

use std::rc::Rc;

pub use code::{Cache, Code, Dynamic, EvalContext, GlobalDeclarations, Place, Site, Source, Template};
pub use op::*;

use crate::hash::FastMap;
use crate::heap::{Atom, Heap};
use crate::stack::StackLimit;
use crate::string::JsString;
use crate::syntax::SyntaxError;
use crate::syntax::ast::*;
use crate::syntax::names::Name;
use crate::syntax::scope::ScopeId;
use crate::value::Value;
use control::Control;

type Result<T> = std::result::Result<T, SyntaxError>;

/// Compiles a resolved program. `context` is what surrounds a direct `eval`.
pub fn compile(
    ast: &Ast,
    source: Rc<Source>,
    heap: &mut Heap,
    context: Option<&EvalContext>,
    stack: StackLimit,
) -> Result<Rc<Code>> {
    let mut compiler = Compiler {
        ast,
        heap,
        source,
        context,
        atoms: vec![None; ast.names.len()],
        scope: ast[FunctionId(0)].scope,
        unit: Unit::default(),
        stack,
    };
    compiler.program()
}

struct Compiler<'a> {
    ast: &'a Ast,
    heap: &'a mut Heap,
    source: Rc<Source>,
    context: Option<&'a EvalContext>,
    /// Atoms of the names used so far.
    atoms: Vec<Option<Atom>>,
    scope: ScopeId,
    unit: Unit,
    stack: StackLimit,
}

/// The function being compiled.
#[derive(Default)]
struct Unit {
    id: Option<FunctionId>,
    ops: Vec<Op>,
    strict_ranges: Vec<(u32, u32)>,
    /// The code being compiled is part of a class, which makes it strict.
    class_head: bool,
    constants: Vec<Value>,
    constant_strings: FastMap<Name, u32>,
    sites: Vec<Site>,
    names: Vec<Atom>,
    functions: Vec<Rc<Code>>,
    environments: Vec<Vec<Value>>,
    templates: Vec<Template>,
    regexps: Vec<(JsString, JsString, Rc<crate::regexp::Program>)>,
    dynamic: Vec<code::Dynamic>,
    evals: Vec<EvalContext>,
    positions: Vec<(u32, u32)>,
    /// Source offset for the instructions being emitted.
    position: u32,
    /// Stack slots of bindings, by scope and index in it.
    locals: FastMap<(ScopeId, u32), u32>,
    local_count: u32,
    /// The last place a jump leads to, which instructions cannot be merged across.
    barrier: usize,
    control: Vec<Control>,
    /// Holds a return value while `finally` blocks run.
    return_slot: Option<u32>,
    /// Holds the completion value of a script or `eval`.
    completion: Option<u32>,
    /// Holds the stack of `using` values of the innermost block that has any.
    disposables: Option<u32>,
    /// Short circuits of the optional chains being compiled.
    chains: Vec<Vec<usize>>,
    mapped_params: Option<Vec<Option<u32>>>,
    globals: GlobalDeclarations,
}

/// How an anonymous function gets its name.
#[derive(Clone, Copy)]
enum NameHint {
    None,
    Static(Name),
    /// The property key directly below the function on the stack.
    Key,
}

impl<'a> Compiler<'a> {
    fn emit(&mut self, op: Op) -> usize {
        let unit = &mut self.unit;
        let at = unit.ops.len();
        if unit.positions.last().is_none_or(|(_, p)| *p != unit.position) {
            unit.positions.push((at as u32, unit.position));
        }
        unit.ops.push(op);
        at
    }

    fn at(&mut self, offset: u32) {
        self.unit.position = offset;
    }

    fn here(&mut self) -> u32 {
        self.unit.barrier = self.unit.ops.len();
        self.unit.ops.len() as u32
    }

    /// Lets the jump at `index` lead to the next instruction.
    fn patch(&mut self, index: usize) {
        let to = self.here();
        self.patch_to(index, to);
    }

    fn patch_all(&mut self, jumps: Vec<usize>) {
        jumps.into_iter().for_each(|j| self.patch(j));
    }

    fn patch_to(&mut self, index: usize, to: u32) {
        match &mut self.unit.ops[index] {
            Op::Jump(target)
            | Op::Loop(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfTrue(target)
            | Op::JumpIfFalseKeep(target)
            | Op::JumpIfTrueKeep(target)
            | Op::JumpUnlessNullishKeep(target)
            | Op::JumpUnlessUndefinedKeep(target)
            | Op::JumpIfNullishPop(target)
            | Op::JumpIfCalleeNullish(target)
            | Op::JumpIfEmptyPop(target)
            | Op::JumpIfBaseEmpty(target)
            | Op::JumpUnless { target, .. }
            | Op::PushTry(target)
            | Op::IteratorStep { target, .. }
            | Op::IteratorResult { target, .. }
            | Op::ForInStep { target, .. }
            | Op::AfterYield(target)
            | Op::DelegateDone(target)
            | Op::LoadFieldInit(target) => *target = to,
            other => unreachable!("not a jump: {other:?}"),
        }
    }

    fn check_depth(&self) -> Result<()> {
        if self.stack.is_exceeded() {
            return Err(SyntaxError::new("Program is nested too deeply", self.unit.position));
        }
        Ok(())
    }

    // Locals.

    fn new_local(&mut self) -> Result<u32> {
        self.new_locals(1)
    }

    fn new_locals(&mut self, count: u32) -> Result<u32> {
        let unit = &mut self.unit;
        let first = unit.local_count;
        unit.local_count += count;
        if unit.local_count > u32::from(u16::MAX) {
            return Err(SyntaxError::new("Too many variables in one function", unit.position));
        }
        Ok(first)
    }

    // Names and constants.

    fn text(&self, name: Name) -> &'a JsString {
        self.ast.names.get(name)
    }

    fn atom(&mut self, name: Name) -> Atom {
        if let Some(atom) = self.atoms[name.0 as usize] {
            return atom;
        }
        let atom = self.heap.intern(self.ast.names.get(name));
        self.atoms[name.0 as usize] = Some(atom);
        atom
    }

    /// Index of `name` in the unit's list of names.
    fn name_index(&mut self, name: Name) -> u32 {
        let atom = self.atom(name);
        let names = &mut self.unit.names;
        // Recently used names repeat most.
        if let Some(index) = names.iter().rev().take(8).position(|n| *n == atom) {
            return (names.len() - 1 - index) as u32;
        }
        names.push(atom);
        names.len() as u32 - 1
    }

    fn site(&mut self, name: Name) -> u32 {
        let key = self.atom(name);
        self.unit.sites.push(Site { key, cache: Cache::EMPTY.into() });
        self.unit.sites.len() as u32 - 1
    }

    fn string_value(&mut self, name: Name) -> Value {
        let id = self.heap.new_string(self.ast.names.get(name).clone());
        Value::String(id)
    }

    fn push_string(&mut self, name: Name) {
        let index = match self.unit.constant_strings.get(&name) {
            Some(index) => *index,
            None => {
                let value = self.string_value(name);
                self.unit.constants.push(value);
                let index = self.unit.constants.len() as u32 - 1;
                self.unit.constant_strings.insert(name, index);
                index
            }
        };
        self.emit(Op::Const(index));
    }

    fn push_number(&mut self, value: f64) {
        let int = value as i32;
        if f64::from(int) == value && !(value == 0.0 && value.is_sign_negative()) {
            self.emit(Op::Int(int));
        } else {
            self.push_constant(Value::Number(value));
        }
    }

    fn push_constant(&mut self, value: Value) {
        self.unit.constants.push(value);
        let index = self.unit.constants.len() as u32 - 1;
        self.emit(Op::Const(index));
    }

    /// Pushes a property key that is known now, as an index if it is one.
    fn push_key(&mut self, name: Name) {
        match self.text(name).as_index() {
            Some(index) => self.push_number(f64::from(index)),
            None => self.push_string(name),
        }
    }
}
