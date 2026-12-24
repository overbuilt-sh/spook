use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use super::op::Op;
use crate::heap::{Atom, Marker, ObjectId, ShapeId, Trace};
use crate::regexp::Program;
use crate::string::{JsString, decode_source};
use crate::syntax::ast::FunctionKind;
use crate::syntax::scope::{BindingKind, ScopeKind};
use crate::value::{Packed, Value};

/// Where code is from, for those who read errors.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// How many lines, and characters in the line that it starts in, come
    /// before it in the file that it is a part of.
    pub start: (u32, u32),
    /// What to call the file, if that is not where the code came from. Pages
    /// must not learn where other origins redirect to.
    pub shown_as: Option<String>,
    /// Whether nobody else may learn what goes wrong in it, as another origin
    /// has it.
    pub is_muted: bool,
}

/// The text of a script or module.
#[derive(Debug)]
pub struct Source {
    pub name: String,
    pub text: String,
    /// The text has stand-ins for lone surrogates.
    pub has_surrogates: bool,
    /// The module this is, or that the code belongs to.
    pub module: Option<u32>,
    place: Place,
    line_starts: OnceCell<Vec<u32>>,
}

impl Source {
    pub fn new(name: impl Into<String>, text: impl Into<String>, module: Option<u32>) -> Self {
        Self {
            name: name.into(),
            text: text.into(),
            has_surrogates: false,
            module,
            place: Place::default(),
            line_starts: OnceCell::new(),
        }
    }

    pub fn with_surrogates(self, has_surrogates: bool) -> Self {
        Self { has_surrogates, ..self }
    }

    pub fn at(self, place: Place) -> Self {
        Self { place, ..self }
    }

    /// What the code says it is called, or where it came from:
    /// <https://tc39.es/ecma426/#extract-source-map-url>
    pub fn label(&self) -> &str {
        let mark = "//# sourceURL=";
        let own = self.text.rfind(mark).and_then(|at| self.text[at + mark.len()..].split_whitespace().next());
        own.or(self.place.shown_as.as_deref()).unwrap_or(&self.name)
    }

    pub fn is_muted(&self) -> bool {
        self.place.is_muted
    }

    /// The text between two byte offsets as a script sees it.
    pub fn slice(&self, start: u32, end: u32) -> JsString {
        let text = JsString::from(self.text.get(start as usize..end as usize).unwrap_or_default());
        if self.has_surrogates { decode_source(&text) } else { text }
    }

    /// The line and column of a byte offset, both from 1.
    pub fn position(&self, offset: u32) -> (u32, u32) {
        let starts = self.line_starts.get_or_init(|| {
            let newlines = self.text.bytes().enumerate().filter(|(_, b)| *b == b'\n');
            std::iter::once(0).chain(newlines.map(|(i, _)| i as u32 + 1)).collect()
        });
        let line = starts.partition_point(|s| *s <= offset).max(1);
        let start = starts[line - 1] as usize;
        let column = self.text.get(start..offset as usize).map_or(0, |s| s.encode_utf16().count());
        let before = if line == 1 { self.place.start.1 } else { 0 };
        (line as u32 + self.place.start.0, column as u32 + 1 + before)
    }
}

/// Where a property was found last time.
#[derive(Clone, Copy, Debug)]
pub struct Cache {
    /// The shape of the object that was accessed.
    pub shape: ShapeId,
    /// The prototype that has the property, or `None` for the object itself.
    pub holder: Option<ObjectId>,
    /// The shape after adding the property.
    pub next: ShapeId,
    pub slot: u32,
    pub epoch: u32,
}

impl Cache {
    pub const EMPTY: Self =
        Self { shape: ShapeId::DANGLING, holder: None, next: ShapeId::DANGLING, slot: 0, epoch: 0 };
    /// A `slot` meaning that the property does not exist.
    pub const MISSING: u32 = u32::MAX;
}

/// A place in the code that uses a named property or global.
#[derive(Debug)]
pub struct Site {
    pub key: Atom,
    pub cache: Cell<Cache>,
}

#[derive(Debug)]
pub struct Template {
    pub cooked: Vec<Value>,
    pub raw: Vec<Value>,
    /// The frozen array each evaluation gets, by realm.
    pub object: Cell<Option<(u32, ObjectId)>>,
}

/// A name that has to be looked up in objects at run time.
#[derive(Debug)]
pub struct Dynamic {
    pub name: Atom,
    /// Environment depth of each object, and whether it is from a `with`.
    pub scopes: Vec<(u16, bool)>,
    /// This is for a strict assignment to a name that is not declared in the
    /// source. The global has to exist before the value is evaluated.
    pub assigns_global: bool,
}

/// A scope as a direct `eval` sees it.
#[derive(Clone, Debug)]
pub struct EvalScope {
    pub kind: ScopeKind,
    pub environment_size: u32,
    pub bindings: Vec<(JsString, BindingKind, u32)>,
}

/// What surrounds a direct `eval` call.
#[derive(Debug)]
pub struct EvalContext {
    /// Innermost first.
    pub scopes: Vec<EvalScope>,
    pub strict: bool,
    pub super_property: bool,
    pub super_call: bool,
    pub new_target: bool,
    pub forbid_arguments: bool,
    /// The call is in the parameters of a function whose body has its own scope.
    pub in_parameters: bool,
}

/// The names a script adds to the global scope.
#[derive(Debug, Default)]
pub struct GlobalDeclarations {
    /// With whether it is constant.
    pub lexical: Vec<(Atom, bool)>,
    pub functions: Vec<Atom>,
    pub variables: Vec<Atom>,
}

/// A compiled function, or the top level of a script or module.
#[derive(Debug)]
pub struct Code {
    pub ops: Vec<Op>,
    /// The parts of sloppy code that are strict anyway: heads and keys of classes.
    pub strict_ranges: Vec<(u32, u32)>,
    pub constants: Vec<Packed>,
    pub sites: Vec<Site>,
    pub names: Vec<Atom>,
    pub functions: Vec<Rc<Code>>,
    pub environments: Vec<Vec<Packed>>,
    pub templates: Vec<Template>,
    pub regexps: Vec<(JsString, JsString, Rc<Program>)>,
    pub dynamic: Vec<Dynamic>,
    pub evals: Vec<EvalContext>,
    /// Instruction index to source offset, ascending.
    pub positions: Vec<(u32, u32)>,
    pub source: Rc<Source>,
    pub start: u32,
    pub end: u32,
    pub name: Atom,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    /// The value of the function's `length`.
    pub length: u32,
    /// Parameters that are passed in locals.
    pub param_count: u32,
    pub local_count: u32,
    /// Locals and places for operands.
    pub frame_size: u32,
    /// Whether the full argument list has to be kept.
    pub keeps_arguments: bool,
    /// For `arguments` that share storage with parameters: their slots.
    pub mapped_params: Option<Vec<Option<u32>>>,
    pub globals: GlobalDeclarations,
    /// How many properties the last object that this constructed had.
    pub instance_slots: Cell<u32>,
    /// The last collection that visited this.
    pub marked: Cell<u32>,
}

impl Code {
    /// Whether the instruction before `pc` is strict code.
    pub fn is_strict_at(&self, pc: usize) -> bool {
        self.strict
            || self.strict_ranges.iter().any(|(start, end)| (*start as usize) < pc && pc <= *end as usize)
    }

    /// The source offset of the instruction at `pc`.
    pub fn offset_at(&self, pc: usize) -> u32 {
        let index = self.positions.partition_point(|(p, _)| *p as usize <= pc);
        index.checked_sub(1).map_or(self.start, |i| self.positions[i].1)
    }

    pub fn is_constructor(&self) -> bool {
        match self.kind {
            FunctionKind::Constructor | FunctionKind::DerivedConstructor => true,
            FunctionKind::Normal => !self.is_async && !self.is_generator,
            _ => false,
        }
    }

    /// Whether `caller` and `arguments` of the function can be read.
    pub fn has_legacy_properties(&self) -> bool {
        !self.strict && self.kind == FunctionKind::Normal && self.is_constructor()
    }

    /// Whether the call before `pc`, whose result goes to a register, is in tail position.
    pub fn is_tail_call(&self, pc: usize, register: usize) -> bool {
        let is_program =
            matches!(self.kind, FunctionKind::Script | FunctionKind::Module | FunctionKind::Eval);
        self.strict && !is_program && returns_at(&self.ops, pc, Some(register))
    }

    /// Whether other functions may see this one as their `caller`.
    pub fn can_be_caller(&self) -> bool {
        use FunctionKind::{Arrow, Getter, Method, Normal, Setter};
        !self.strict
            && !self.is_async
            && !self.is_generator
            && matches!(self.kind, Normal | Arrow | Method | Getter | Setter)
    }

    pub fn is_class_constructor(&self) -> bool {
        matches!(self.kind, FunctionKind::Constructor | FunctionKind::DerivedConstructor)
    }
}

impl Trace for Code {
    fn trace(&self, m: &mut Marker<'_>) {
        m.atom(self.name);
        m.packed(&self.constants);
        self.sites.iter().for_each(|s| m.atom(s.key));
        self.names.iter().for_each(|n| m.atom(*n));
        self.functions.iter().for_each(|f| m.code(f));
        self.dynamic.iter().for_each(|d| m.atom(d.name));
        for template in &self.templates {
            m.values(&template.cooked);
            m.values(&template.raw);
            template.object.get().iter().for_each(|(_, o)| m.object(*o));
        }
        let globals = &self.globals;
        globals.lexical.iter().for_each(|(n, _)| m.atom(*n));
        globals.functions.iter().chain(&globals.variables).for_each(|n| m.atom(*n));
    }
}

/// Whether the code at `pc` does nothing but return what is on the stack or in a register.
pub(crate) fn returns_at(ops: &[Op], mut pc: usize, register: Option<usize>) -> bool {
    // Jumps to jumps are rare, and a loop could go on forever.
    for _ in 0..16 {
        match ops.get(pc) {
            Some(Op::Return) => return register.is_none(),
            Some(Op::ReturnRegister(r)) => return register == Some(usize::from(*r)),
            Some(Op::Jump(target)) => pc = *target as usize,
            _ => return false,
        }
    }
    false
}
