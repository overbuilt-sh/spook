//! Running source text: scripts, `eval` and `new Function`.

use super::*;
use crate::ahead::ParsedScript;
use crate::compiler::{EvalContext, Place, Source, compile};
use crate::heap::Atom;
use crate::host::CodeFrom;
use crate::string::encode_source;
use crate::syntax::ast::Ast;
use crate::syntax::scope::{BindingKind, Scope, ScopeId};
use crate::syntax::{Goal, OUTSIDE, ParseOptions, SyntaxError, parse, parse_function, parse_maker, resolve};

/// Which function constructor was called.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DynamicFunction {
    pub is_async: bool,
    pub is_generator: bool,
}

/// About what the code and syntax tree of the smallest scripts take.
const SCRIPT_BYTES: usize = 4096;

impl Vm {
    /// Throws a `SyntaxError` that says where in the source it is.
    pub(crate) fn throw_syntax<T>(&mut self, error: &SyntaxError, source: &Source) -> JsResult<T> {
        let object = self.new_error(ErrorKind::Syntax, &error.message);
        let (line, column) = source.position(error.offset);
        let trace = self.stack_trace();
        let separator = if trace.is_empty() { "" } else { "\n" };
        let trace = format!("    at {}:{line}:{column}{separator}{trace}", source.label());
        self.heap[object].kind = Kind::Error(trace.into());
        Err(Error::Exception(object.into()))
    }

    pub(crate) fn build(
        &mut self,
        mut ast: Ast,
        source: &Rc<Source>,
        outer: Option<(ScopeId, &EvalContext)>,
    ) -> Result<Rc<Code>, SyntaxError> {
        resolve(&mut ast, outer.map(|(id, _)| id), self.native_stack)?;
        let context = outer.map(|(_, context)| context);
        let (_, code) = compile(ast, Rc::clone(source), &mut self.heap, context, self.native_stack)?;
        // Pages may run many small ones, all of which stay until they are collected.
        self.heap.allocated += SCRIPT_BYTES + 2 * source.text.len();
        Ok(code)
    }

    /// Runs a classic script in the current realm and returns its completion value.
    pub fn run_script(&mut self, text: &str, name: &str) -> JsResult {
        self.run_script_at(text, name, Place::default())
    }

    /// The same for one that is a part of a file, or came from somewhere else.
    pub fn run_script_at(&mut self, text: &str, name: &str, place: Place) -> JsResult {
        self.run_parsed(text, name, place, parse)
    }

    /// The same for one that was parsed before.
    pub fn run_parsed_script(&mut self, script: ParsedScript, name: &str, place: Place) -> JsResult {
        let (text, ast) = script.take();
        self.run_parsed(&text, name, place, |_, _| Ok(ast))
    }

    /// The same for a function around a named one, like the makers of event
    /// handlers. Inside of that, its name means what it does elsewhere.
    pub fn run_maker_at(&mut self, text: &str, name: &str, place: Place) -> JsResult {
        self.run_parsed(text, name, place, parse_maker)
    }

    fn run_parsed(
        &mut self,
        text: &str,
        name: &str,
        place: Place,
        parse: impl FnOnce(&str, ParseOptions) -> Result<Ast, SyntaxError>,
    ) -> JsResult {
        self.enter(|vm| {
            let source = Rc::new(Source::new(name, text, None).at(place));
            vm.was_muted = source.is_muted();
            let options = ParseOptions::new(Goal::Script, vm.native_stack);
            let code = parse(text, options).and_then(|ast| vm.build(ast, &source, None));
            let code = match code {
                Ok(code) => code,
                Err(error) => return vm.throw_syntax(&error, &source),
            };
            let this = vm.realms[vm.realm as usize].global_this.into();
            // Keeps the code's names and constants alive.
            let function = vm.bare_closure(Rc::clone(&code), None);
            vm.declare_globals(&code, false)?;
            vm.as_entry(Some(vm.realm), |vm| vm.call(function, this, &[]))
        })
    }

    /// Whether a text is a script, without running it.
    pub fn is_script(&mut self, text: &str) -> bool {
        let result: JsResult<bool> = self.enter(|vm| {
            let source = Rc::new(Source::new("", text, None));
            let options = ParseOptions::new(Goal::Script, vm.native_stack);
            Ok(parse(text, options).and_then(|ast| vm.build(ast, &source, None)).is_ok())
        });
        result.unwrap_or(false)
    }

    /// `GlobalDeclarationInstantiation` up to where functions are created.
    fn declare_globals(&mut self, code: &Code, deletable: bool) -> JsResult<()> {
        let globals = &code.globals;
        let global = self.global();
        for (name, _) in &globals.lexical {
            let is_restricted =
                self.get_own_property(global, (*name).into())?.is_some_and(|p| !p.flags.configurable());
            if is_restricted || self.realms[self.realm as usize].lexical_names.contains_key(name) {
                return self.throw_redeclared(*name);
            }
        }
        for name in globals.functions.iter().chain(&globals.variables) {
            if self.realms[self.realm as usize].lexical_names.contains_key(name) {
                return self.throw_redeclared(*name);
            }
        }
        for name in globals.functions.iter().rev() {
            if !self.can_declare_function(*name)? {
                let name = self.heap[*name].text.to_string();
                return self.throw_type(&format!("Cannot declare global function '{name}'"));
            }
        }
        let mut missing = Vec::new();
        for name in &globals.variables {
            if self.get_own_property(global, (*name).into())?.is_none() {
                if !self.is_extensible(global)? {
                    let name = self.heap[*name].text.to_string();
                    return self.throw_type(&format!("Cannot declare global variable '{name}'"));
                }
                missing.push(*name);
            }
        }
        if !globals.lexical.is_empty() {
            // Uses of these names may have been cached as global properties.
            self.heap.own_shape(global);
        }
        let realm = &mut self.realms[self.realm as usize];
        for (name, is_constant) in &globals.lexical {
            realm.lexical_names.insert(*name, realm.lexicals.len() as u32);
            realm.lexicals.push(Lexical { value: Value::Empty, is_constant: *is_constant });
        }
        let flags = Flags::ALL.with(Flags::CONFIGURABLE, deletable);
        for name in missing {
            self.define_or_throw(global, name.into(), Descriptor::data(Value::Undefined, flags))?;
        }
        Ok(())
    }

    fn throw_redeclared<T>(&mut self, name: Atom) -> JsResult<T> {
        let name = self.heap[name].text.to_string();
        self.throw(ErrorKind::Syntax, &format!("Identifier '{name}' has already been declared"))
    }

    /// What the imports of the running code are relative to.
    pub(crate) fn referrer(&self) -> String {
        self.frames.last().map_or_else(String::new, |frame| frame.code.source.base().to_owned())
    }

    /// Code that is made of strings imports like the code that makes it.
    fn place_of_strings(&self) -> Place {
        Place { base: Some(self.referrer()), ..Place::default() }
    }

    fn guard_eval(&mut self, source: Value) -> JsResult {
        let Some(guard) = self.code_guard.filter(|_| matches!(source, Value::String(_) | Value::Object(_)))
        else {
            return Ok(source);
        };
        let mut arguments = vec![source];
        guard(self, &mut arguments, CodeFrom::Eval)?;
        Ok(arguments.first().copied().unwrap_or_default())
    }

    /// `eval` called by any other name, or from native code.
    pub(crate) fn indirect_eval(&mut self, source: Value) -> JsResult {
        let source = self.guard_eval(source)?;
        let Value::String(text) = source else { return Ok(source) };
        let (text, has_surrogates) = encode_source(&self.heap.string(text));
        let source = Source::new("eval", text.as_str(), None).at(self.place_of_strings());
        let source = Rc::new(source.with_surrogates(has_surrogates));
        let options = ParseOptions { has_surrogates, ..ParseOptions::new(Goal::Eval, self.native_stack) };
        let code = parse(&text, options).and_then(|ast| self.build(ast, &source, None));
        let code = match code {
            Ok(code) => code,
            Err(error) => return self.throw_syntax(&error, &source),
        };
        let this = self.realms[self.realm as usize].global_this.into();
        let function = self.bare_closure(Rc::clone(&code), None);
        self.declare_globals(&code, true)?;
        self.call(function, this, &[])
    }

    /// `eval` called by name, which sees the variables around the call.
    pub(crate) fn direct_eval(&mut self, source: Value, context: &EvalContext) -> JsResult {
        let source = self.guard_eval(source)?;
        let Value::String(text) = source else { return Ok(source) };
        let (text, has_surrogates) = encode_source(&self.heap.string(text));
        let Some(frame) = self.frames.last() else { return Ok(Value::Undefined) };
        let (environment, this) = (frame.environment, self.stack[frame.registers + 1].get());
        let outer = &frame.code.source;
        let place = Place { base: Some(outer.base().to_owned()), ..Place::default() };
        let source = Source::new(outer.name.as_str(), text.as_str(), outer.module).at(place);
        let source = Rc::new(source.with_surrogates(has_surrogates));
        let bindings = context.scopes.iter().flat_map(|s| &s.bindings);
        let private_names = bindings.filter(|(_, kind, _)| *kind == BindingKind::PrivateName);
        let options = ParseOptions {
            strict: context.strict,
            super_property: context.super_property,
            super_call: context.super_call,
            new_target: context.new_target,
            forbid_arguments: context.forbid_arguments,
            has_surrogates,
            private_names: private_names.map(|(name, ..)| name.clone()).collect(),
            ..ParseOptions::new(Goal::Eval, self.native_stack)
        };
        let code = parse(&text, options).and_then(|mut ast| {
            let outer = add_outer_scopes(&mut ast, context);
            self.build(ast, &source, outer.map(|id| (id, context)))
        });
        let code = match code {
            Ok(code) => code,
            Err(error) => return self.throw_syntax(&error, &source),
        };
        let function = self.bare_closure(Rc::clone(&code), environment);
        self.declare_globals(&code, true)?;
        self.call(function, this, &[])
    }

    /// Throws a `SyntaxError` unless the text can be the body of a function.
    pub fn check_function(&mut self, parameters: &str, body: &str, name: &str, place: Place) -> JsResult<()> {
        self.enter(|vm| {
            let text = format!("function anonymous({parameters}\n) {{\n{body}\n}}");
            match parse_function(&text, ParseOptions::new(Goal::Script, vm.native_stack)) {
                Ok(_) => Ok(()),
                Err(error) => {
                    let source = Rc::new(Source::new(name, text.as_str(), None).at(place));
                    vm.throw_syntax(&error, &source)
                }
            }
        })
    }

    /// `CreateDynamicFunction`
    pub(crate) fn dynamic_function(
        &mut self,
        kind: DynamicFunction,
        arguments: &[Value],
        new_target: Value,
    ) -> JsResult {
        let prefix = match (kind.is_async, kind.is_generator) {
            (false, false) => "function",
            (true, false) => "async function",
            (false, true) => "function*",
            (true, true) => "async function*",
        };
        let mut arguments = arguments.to_vec();
        if let Some(guard) = self.code_guard {
            guard(self, &mut arguments, CodeFrom::Function(prefix))?;
        }
        let mut parts = Vec::new();
        let mut has_surrogates = false;
        for argument in &arguments {
            let (text, lone) = encode_source(&self.to_js_string(*argument)?);
            parts.push(text);
            has_surrogates |= lone;
        }
        let body = parts.pop().unwrap_or_default();
        let parameters = parts.join(",");
        let text = format!("{prefix} anonymous({parameters}\n) {{\n{body}\n}}");
        let source = Source::new("anonymous", text.as_str(), None).at(self.place_of_strings());
        let source = Rc::new(source.with_surrogates(has_surrogates));
        // Each part has to be valid by itself, not just both together.
        let options = ParseOptions { has_surrogates, ..ParseOptions::new(Goal::Script, self.native_stack) };
        let code = parse_function(&format!("{prefix} anonymous({parameters}\n) {{\n}}"), options.clone())
            .and_then(|_| parse_function(&format!("{prefix} anonymous(\n) {{\n{body}\n}}"), options.clone()))
            .and_then(|_| parse_function(&text, options.clone()))
            .and_then(|ast| self.build(ast, &source, None));
        let code = match code {
            Ok(code) => code,
            Err(error) => return self.throw_syntax(&error, &source),
        };
        let Some(function) = code.functions.first().map(Rc::clone) else { return Ok(Value::Undefined) };
        let function = self.new_function(function, None);
        let default: fn(&Intrinsics) -> ObjectId = match (kind.is_async, kind.is_generator) {
            (false, false) => |i| i.function_prototype,
            (true, false) => |i| i.async_function_prototype,
            (false, true) => |i| i.generator_function_prototype,
            (true, true) => |i| i.async_generator_function_prototype,
        };
        let prototype = self.prototype_for(new_target, default)?;
        self.heap.set_prototype(function, Some(prototype));
        Ok(function.into())
    }
}

/// Adds the scopes around a direct `eval` to its tree. Returns the innermost.
fn add_outer_scopes(ast: &mut Ast, context: &EvalContext) -> Option<ScopeId> {
    let mut parent = None;
    for outer in context.scopes.iter().rev() {
        let mut scope = Scope::new(outer.kind, OUTSIDE);
        scope.parent = parent;
        scope.environment_size = outer.environment_size;
        for (name, kind, slot) in &outer.bindings {
            let name = ast.names.intern(name.clone());
            let index = scope.declare(name, *kind, 0);
            scope.bindings[index].captured = true;
            scope.bindings[index].slot = *slot;
        }
        parent = Some(ast.add_scope(scope));
    }
    parent
}
