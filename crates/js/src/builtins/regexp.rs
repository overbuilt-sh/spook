use std::rc::Rc;

use super::string::{Substitution, is_regexp};
use super::*;
use crate::heap::{RegExp, RegExpStringIterator};
use crate::regexp::{Captures, MatchError, Program};
use crate::string::StringBuilder;
use crate::vm::ErrorKind;

pub(super) fn set_up(vm: &mut Vm) {
    let prototype = vm.new_prototype();
    let regexp = vm.constructor("RegExp", 2, construct, prototype);
    vm.species_getter(regexp);
    vm.methods(regexp, &[("escape", 1, escape)]);
    set_up_legacy(vm, regexp);
    let exec = vm.method(prototype, "exec", 1, |vm, call| {
        let regexp = this_regexp(vm, call.this(), "exec")?;
        let text = vm.to_js_string(call.arg(vm, 0))?;
        builtin_exec(vm, regexp, &text)
    });
    vm.methods(
        prototype,
        &[
            ("compile", 2, compile),
            ("test", 1, |vm, call| {
                let regexp = this_object(vm, call.this(), "test")?;
                let text = vm.to_js_string(call.arg(vm, 0))?;
                if is_pristine(vm, regexp) {
                    return Ok(find(vm, regexp, &text)?.is_some().into());
                }
                Ok((exec_object(vm, regexp, &text)? != Value::Null).into())
            }),
            ("toString", 0, |vm, call| {
                let regexp = this_object(vm, call.this(), "toString")?;
                let mut out = StringBuilder::new();
                out.push_str("/");
                let source = vm.get(regexp, vm.names.source)?;
                out.push(&vm.to_js_string(source)?);
                out.push_str("/");
                let flags = vm.get(regexp, vm.names.flags)?;
                out.push(&vm.to_js_string(flags)?);
                Ok(vm.new_js_string(out.finish()))
            }),
        ],
    );
    macro_rules! flag {
        ($($name:literal => $flag:ident),*) => {$(
            vm.getter(prototype, $name, |vm, call| {
                let Value::Object(id) = call.this() else { return vm.wrong_receiver($name, call.this()) };
                if let Kind::RegExp(regexp) = &vm.heap[id].kind {
                    return Ok(regexp.program.flags.$flag.into());
                }
                if vm.is_regexp_prototype(id) {
                    return Ok(Value::Undefined);
                }
                vm.wrong_receiver($name, call.this())
            });
        )*};
    }
    flag! {
        "dotAll" => dot_all, "global" => global, "hasIndices" => has_indices, "ignoreCase" => ignore_case,
        "multiline" => multiline, "sticky" => sticky, "unicode" => unicode, "unicodeSets" => unicode_sets
    }
    vm.getter(prototype, "flags", flags);
    vm.getter(prototype, "source", source);
    let names = vm.names;
    vm.method(prototype, names.sym_match, 1, symbol_match);
    vm.method(prototype, names.sym_match_all, 1, symbol_match_all);
    vm.method(prototype, names.sym_replace, 2, symbol_replace);
    vm.method(prototype, names.sym_search, 1, symbol_search);
    vm.method(prototype, names.sym_split, 2, symbol_split);

    let parent = vm.intrinsics().iterator_prototype;
    let iterator_prototype = vm.heap.new_object(Some(parent), Kind::Ordinary);
    vm.method(iterator_prototype, "next", 0, string_iterator_next);
    vm.tag(iterator_prototype, "RegExp String Iterator");

    let intrinsics = vm.intrinsics_mut();
    intrinsics.regexp = regexp;
    intrinsics.regexp_prototype = prototype;
    intrinsics.regexp_exec = exec;
    intrinsics.regexp_string_iterator_prototype = iterator_prototype;
    let slots = vm.heap[prototype].slots.to_vec();
    let realm = vm.realm as usize;
    vm.realms[realm].regexp_slots = slots;
}

impl Vm {
    fn is_regexp_prototype(&self, id: ObjectId) -> bool {
        self.intrinsics().regexp_prototype == id
    }
}

/// Whether a regular expression behaves as built in, so that its methods can
/// skip the observable steps.
fn is_pristine(vm: &Vm, id: ObjectId) -> bool {
    let prototype = vm.intrinsics().regexp_prototype;
    let object = &vm.heap[id];
    matches!(object.kind, Kind::RegExp(_))
        && object.slots.len() == 1
        && object.slots[0].as_number().is_some()
        && vm.heap.prototype(id) == Some(prototype)
        && *vm.heap[prototype].slots == *vm.realms[vm.realm as usize].regexp_slots
        && vm.heap.find_property(id, vm.names.last_index).is_some_and(|(_, f)| f.writable())
}

fn this_object(vm: &mut Vm, this: Value, method: &str) -> JsResult<ObjectId> {
    match this {
        Value::Object(id) => Ok(id),
        _ => vm.wrong_receiver(&format!("RegExp.prototype.{method}"), this),
    }
}

fn this_regexp(vm: &mut Vm, this: Value, method: &str) -> JsResult<ObjectId> {
    match this {
        Value::Object(id) if matches!(vm.heap[id].kind, Kind::RegExp(_)) => Ok(id),
        _ => vm.wrong_receiver(&format!("RegExp.prototype.{method}"), this),
    }
}

fn program(vm: &mut Vm, pattern: &JsString, flags: &JsString) -> JsResult<Rc<Program>> {
    match crate::regexp::compile(pattern, flags, vm.native_stack) {
        Ok(program) => Ok(Rc::new(program)),
        Err(message) => {
            vm.throw(ErrorKind::Syntax, &format!("Invalid regular expression: /{pattern}/{flags}: {message}"))
        }
    }
}

/// `RegExpCreate`
pub(super) fn create(vm: &mut Vm, pattern: Value, flags: &str) -> JsResult {
    let pattern = if pattern.is_undefined() { JsString::empty() } else { vm.to_js_string(pattern)? };
    let flags = JsString::from(flags);
    let program = program(vm, &pattern, &flags)?;
    Ok(vm.new_regexp(pattern, flags, program).into())
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    let (pattern, flags) = (call.arg(vm, 0), call.arg(vm, 1));
    let pattern_is_regexp = is_regexp(vm, pattern)?;
    let mut new_target = call.new_target();
    if !call.is_construct() {
        new_target = call.callee.into();
        if pattern_is_regexp
            && flags.is_undefined()
            && let Value::Object(object) = pattern
            && vm.get(object, vm.names.constructor)? == new_target
        {
            return Ok(pattern);
        }
    }
    let mut source = pattern;
    let mut new_flags = flags;
    let mut known = None;
    if let Value::Object(object) = pattern {
        if let Kind::RegExp(regexp) = &vm.heap[object].kind {
            let (text, own_flags) = (regexp.source.clone(), regexp.flags.clone());
            known = Some((text.clone(), own_flags.clone(), Rc::clone(&regexp.program)));
            source = vm.new_js_string(text);
            if flags.is_undefined() {
                new_flags = vm.new_js_string(own_flags);
            }
        } else if pattern_is_regexp {
            source = vm.get(object, vm.names.source)?;
            if flags.is_undefined() {
                new_flags = vm.get(object, vm.names.flags)?;
            }
        }
    }
    let prototype = vm.prototype_for(new_target, |i| i.regexp_prototype)?;
    let source = if source.is_undefined() { JsString::empty() } else { vm.to_js_string(source)? };
    let flags = if new_flags.is_undefined() { JsString::empty() } else { vm.to_js_string(new_flags)? };
    let program = match known {
        // A copy does the same.
        Some((text, own_flags, program)) if text == source && own_flags == flags => program,
        _ => program(vm, &source, &flags)?,
    };
    let regexp = vm.new_regexp(source, flags, program);
    if prototype != vm.intrinsics().regexp_prototype {
        vm.heap.set_prototype(regexp, Some(prototype));
    }
    Ok(regexp.into())
}

fn compile(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_regexp(vm, call.this(), "compile")?;
    if vm.function_realm(call.callee)? != vm.realm
        || vm.heap.prototype(regexp) != Some(vm.intrinsics().regexp_prototype)
    {
        return vm.throw_type("RegExp.prototype.compile only works on plain regular expressions");
    }
    let (pattern, flags) = (call.arg(vm, 0), call.arg(vm, 1));
    let (source, flags) = match pattern {
        Value::Object(id) if let Kind::RegExp(other) = &vm.heap[id].kind => {
            let parts = (other.source.clone(), other.flags.clone());
            if !flags.is_undefined() {
                return vm.throw_type("Flags are not allowed together with a regular expression");
            }
            parts
        }
        _ => (
            if pattern.is_undefined() { JsString::empty() } else { vm.to_js_string(pattern)? },
            if flags.is_undefined() { JsString::empty() } else { vm.to_js_string(flags)? },
        ),
    };
    let program = program(vm, &source, &flags)?;
    vm.heap[regexp].kind = Kind::RegExp(Box::new(RegExp { source, flags, program }));
    vm.set(regexp, vm.names.last_index, Value::Number(0.0))?;
    Ok(call.this())
}

/// `RegExp.escape`
fn escape(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::String(text) = call.arg(vm, 0) else {
        return vm.throw_type("RegExp.escape needs a string");
    };
    let text = vm.heap.string(text);
    let mut out = StringBuilder::new();
    for (index, point) in text.code_points().enumerate() {
        let c = char::from_u32(point);
        match c {
            Some(c) if index == 0 && c.is_ascii_alphanumeric() => out.push_str(&format!("\\x{point:02x}")),
            Some(c) if "^$\\.*+?()[]{}|/".contains(c) => {
                out.push_str("\\");
                out.push_code_point(point);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\u{B}') => out.push_str("\\v"),
            Some('\u{C}') => out.push_str("\\f"),
            Some('\r') => out.push_str("\\r"),
            Some(c) if ",-=<>#&!%:;@~'`\"".contains(c) || crate::numeric::is_space(c) => {
                if point <= 0xFF {
                    out.push_str(&format!("\\x{point:02x}"));
                } else {
                    out.push_str(&format!("\\u{point:04x}"));
                }
            }
            Some(_) => out.push_code_point(point),
            None => out.push_str(&format!("\\u{point:04x}")),
        }
    }
    Ok(vm.new_js_string(out.finish()))
}

fn flags(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "flags")?;
    let names = vm.names;
    let mut text = String::new();
    for (name, letter) in [
        (names.has_indices, 'd'),
        (names.global, 'g'),
        (names.ignore_case, 'i'),
        (names.multiline, 'm'),
        (names.dot_all, 's'),
        (names.unicode, 'u'),
        (names.unicode_sets, 'v'),
        (names.sticky, 'y'),
    ] {
        let value = vm.get(regexp, name)?;
        if vm.to_boolean(value) {
            text.push(letter);
        }
    }
    Ok(vm.new_string(&text))
}

/// The pattern written so that it could stand between slashes.
fn source(vm: &mut Vm, call: &Call) -> JsResult {
    let id = this_object(vm, call.this(), "source")?;
    let Kind::RegExp(regexp) = &vm.heap[id].kind else {
        if vm.is_regexp_prototype(id) {
            return Ok(vm.new_string("(?:)"));
        }
        return vm.wrong_receiver("RegExp.prototype.source", call.this());
    };
    let source = regexp.source.clone();
    if source.is_empty() {
        return Ok(vm.new_string("(?:)"));
    }
    let mut out = StringBuilder::new();
    let (mut in_class, mut escaped) = (false, false);
    for unit in source.units() {
        let c = char::from_u32(u32::from(unit)).unwrap_or(' ');
        let line_break = match c {
            '\n' => Some("n"),
            '\r' => Some("r"),
            '\u{2028}' => Some("u2028"),
            '\u{2029}' => Some("u2029"),
            _ => None,
        };
        if let Some(name) = line_break {
            if !escaped {
                out.push_str("\\");
            }
            out.push_str(name);
        } else {
            if c == '/' && !escaped && !in_class {
                out.push_str("\\");
            }
            out.push_unit(unit);
        }
        if escaped {
            escaped = false;
        } else {
            match c {
                '\\' => escaped = true,
                '[' => in_class = true,
                ']' => in_class = false,
                _ => {}
            }
        }
    }
    Ok(vm.new_js_string(out.finish()))
}

// Matching.

/// Runs the matcher from `lastIndex` and updates that.
fn find(vm: &mut Vm, regexp: ObjectId, text: &JsString) -> JsResult<Option<Captures>> {
    let last_index = vm.get(regexp, vm.names.last_index)?;
    let last_index = vm.to_length(last_index)?;
    let Kind::RegExp(data) = &vm.heap[regexp].kind else { return Ok(None) };
    let program = Rc::clone(&data.program);
    let keeps_index = program.flags.global || program.flags.sticky;
    let last_index = if keeps_index { last_index } else { 0.0 };
    let captures = if last_index > text.len() as f64 {
        None
    } else {
        find_from(vm, &program, text, last_index as usize)?
    };
    if keeps_index {
        let index = captures.as_ref().and_then(|c| c[0]).map_or(0, |(_, end)| end);
        vm.set(regexp, vm.names.last_index, Value::from(index))?;
    }
    if let Some(captures) = &captures {
        remember(vm, regexp, text, captures);
    }
    Ok(captures)
}

// The properties of `RegExp` about the last match, which are not standard but
// have a proposal of their own.

/// `UpdateLegacyRegExpStaticProperties`
fn remember(vm: &mut Vm, regexp: ObjectId, text: &JsString, captures: &Captures) {
    let is_plain = vm.heap.prototype(regexp) == Some(vm.intrinsics().regexp_prototype);
    let realm = &mut vm.realms[vm.realm as usize];
    match &mut realm.last_match {
        Some((last_text, last_captures)) if is_plain => {
            *last_text = text.clone();
            last_captures.clone_from(captures);
        }
        last => *last = is_plain.then(|| (text.clone(), captures.clone())),
    }
    realm.last_input = None;
}

fn set_up_legacy(vm: &mut Vm, regexp: ObjectId) {
    for name in ["input", "$_"] {
        vm.getter(regexp, name, |vm, call| {
            check_legacy_receiver(vm, call)?;
            let realm = &vm.realms[vm.realm as usize];
            let matched = realm.last_match.as_ref().map(|(text, _)| text);
            let text = realm.last_input.as_ref().or(matched).cloned();
            Ok(vm.new_js_string(text.unwrap_or(JsString::empty())))
        });
        vm.setter(regexp, name, |vm, call| {
            check_legacy_receiver(vm, call)?;
            let text = vm.to_js_string(call.arg(vm, 0))?;
            vm.realms[vm.realm as usize].last_input = Some(text);
            Ok(Value::Undefined)
        });
    }
    let parts: [(&str, &str, Native); 4] = [
        ("lastMatch", "$&", |vm, call| last_match(vm, call, |_, captures| captures[0])),
        ("lastParen", "$+", |vm, call| {
            last_match(
                vm,
                call,
                |_, captures| if captures.len() > 1 { captures[captures.len() - 1] } else { None },
            )
        }),
        ("leftContext", "$`", |vm, call| last_match(vm, call, |_, captures| Some((0, captures[0]?.0)))),
        ("rightContext", "$'", |vm, call| {
            last_match(vm, call, |text, captures| Some((captures[0]?.1, text.len())))
        }),
    ];
    for (name, short_name, function) in parts {
        vm.getter(regexp, name, function);
        vm.getter(regexp, short_name, function);
    }
    macro_rules! groups {
        ($($name:literal => $index:literal),*) => {$(
            vm.getter(regexp, $name, |vm, call| {
                last_match(vm, call, |_, captures| captures.get($index).copied().flatten())
            });
        )*};
    }
    groups! { "$1" => 1, "$2" => 2, "$3" => 3, "$4" => 4, "$5" => 5, "$6" => 6, "$7" => 7, "$8" => 8, "$9" => 9 }
}

fn check_legacy_receiver(vm: &mut Vm, call: &Call) -> JsResult<()> {
    if call.this() == Value::Object(vm.intrinsics().regexp) {
        return Ok(());
    }
    vm.throw_type("This property of RegExp only works on RegExp itself")
}

/// The part of the last match that `part` picks, or an empty string.
fn last_match(
    vm: &mut Vm,
    call: &Call,
    part: fn(&JsString, &Captures) -> Option<(usize, usize)>,
) -> JsResult {
    check_legacy_receiver(vm, call)?;
    let last = &vm.realms[vm.realm as usize].last_match;
    let text = last
        .as_ref()
        .and_then(|(text, captures)| part(text, captures).map(|(start, end)| text.slice(start, end)));
    Ok(vm.new_js_string(text.unwrap_or(JsString::empty())))
}

fn find_from(vm: &mut Vm, program: &Program, text: &JsString, start: usize) -> JsResult<Option<Captures>> {
    let hooks = &mut vm.hooks;
    match program.find(text, start, program.flags.sticky, &mut || hooks.should_interrupt()) {
        Ok(captures) => Ok(captures),
        Err(MatchError::Interrupted) => Err(vm.terminate()),
        Err(MatchError::TooComplex) => vm.throw_range("Regular expression too complex"),
    }
}

/// `RegExpBuiltinExec`
fn builtin_exec(vm: &mut Vm, regexp: ObjectId, text: &JsString) -> JsResult {
    let Some(captures) = find(vm, regexp, text)? else { return Ok(Value::Null) };
    let Kind::RegExp(data) = &vm.heap[regexp].kind else { return Ok(Value::Null) };
    let program = Rc::clone(&data.program);
    let values = capture_values(vm, text, &captures);
    let (start, _) = captures[0].unwrap_or_default();
    let groups = groups_object(vm, &program, &values);
    let result = vm.new_array(values);
    let input = vm.new_js_string(text.clone());
    let names = vm.names;
    vm.heap.add_property(result, names.index, Value::from(start), Flags::ALL);
    vm.heap.add_property(result, names.input, input, Flags::ALL);
    vm.heap.add_property(result, names.groups, groups, Flags::ALL);
    if program.flags.has_indices {
        let pairs = captures.iter().map(|range| match range {
            Some((start, end)) => vm.new_array(vec![Value::from(*start), Value::from(*end)]).into(),
            None => Value::Undefined,
        });
        let pairs: Vec<Value> = pairs.collect();
        let groups = groups_object(vm, &program, &pairs);
        let indices = vm.new_array(pairs);
        vm.heap.add_property(indices, names.groups, groups, Flags::ALL);
        vm.heap.add_property(result, names.indices, indices.into(), Flags::ALL);
    }
    Ok(result.into())
}

fn capture_values(vm: &mut Vm, text: &JsString, captures: &Captures) -> Vec<Value> {
    let value = |range: &Option<(usize, usize)>| match range {
        Some((start, end)) => vm.new_js_string(text.slice(*start, *end)),
        None => Value::Undefined,
    };
    captures.iter().map(value).collect()
}

/// The `groups` object with the value of each named group, if there are any.
fn groups_object(vm: &mut Vm, program: &Program, values: &[Value]) -> Value {
    if program.names.is_empty() {
        return Value::Undefined;
    }
    let object = vm.heap.new_object(None, Kind::Ordinary);
    for (name, groups) in &program.names {
        let value = groups.iter().map(|g| values[*g as usize]).find(|v| !v.is_undefined());
        let key = vm.heap.intern(&JsString::from_units(name));
        vm.heap.put(object, key, value.unwrap_or_default(), Flags::ALL);
    }
    object.into()
}

/// `RegExpExec`: goes through the `exec` property.
fn exec_object(vm: &mut Vm, regexp: ObjectId, text: &JsString) -> JsResult {
    let exec = vm.get(regexp, vm.names.exec)?;
    if vm.is_callable(exec) && exec != Value::Object(vm.intrinsics().regexp_exec) {
        let argument = vm.new_js_string(text.clone());
        let result = vm.call(exec, regexp.into(), &[argument])?;
        if !result.is_object() && result != Value::Null {
            return vm.throw_type("The exec method must return an object or null");
        }
        return Ok(result);
    }
    let regexp = this_regexp(vm, regexp.into(), "exec")?;
    builtin_exec(vm, regexp, text)
}

/// `AdvanceStringIndex`
fn advance(text: &JsString, index: f64, unicode: bool) -> f64 {
    if !unicode || index >= text.len() as f64 {
        return index + 1.0;
    }
    index + text.code_point_at(index as usize).map_or(1.0, |(_, size)| size as f64)
}

/// Moves `lastIndex` on after an empty match.
fn advance_last_index(vm: &mut Vm, regexp: ObjectId, text: &JsString, unicode: bool) -> JsResult<()> {
    let index = vm.get(regexp, vm.names.last_index)?;
    let index = vm.to_length(index)?;
    vm.set(regexp, vm.names.last_index, Value::Number(advance(text, index, unicode)))
}

fn read_flags(vm: &mut Vm, regexp: ObjectId) -> JsResult<JsString> {
    if is_pristine(vm, regexp)
        && let Kind::RegExp(data) = &vm.heap[regexp].kind
    {
        if data.flags.len() < 2 {
            return Ok(data.flags.clone());
        }
        // The getter names them in the order of the alphabet.
        let mut flags: Vec<u16> = data.flags.units().collect();
        flags.sort_unstable();
        return Ok(JsString::from_units(&flags));
    }
    let flags = vm.get(regexp, vm.names.flags)?;
    vm.to_js_string(flags)
}

fn has_flag(flags: &JsString, flag: &str) -> bool {
    flags.index_of(&JsString::from(flag), 0).is_some()
}

/// All matches of a pristine global expression, which is left as at the end of a search.
fn find_all(vm: &mut Vm, regexp: ObjectId, text: &JsString) -> JsResult<Vec<Captures>> {
    let Kind::RegExp(data) = &vm.heap[regexp].kind else { return Ok(Vec::new()) };
    let program = Rc::clone(&data.program);
    let mut all = Vec::new();
    let mut at = 0;
    while at <= text.len() {
        vm.tick()?;
        let Some(captures) = find_from(vm, &program, text, at)? else { break };
        let (start, end) = captures[0].unwrap_or_default();
        at = if start == end {
            advance(text, end as f64, program.flags.by_code_point()) as usize
        } else {
            end
        };
        vm.heap.allocated += captures.len() * 24;
        all.push(captures);
    }
    vm.set(regexp, vm.names.last_index, Value::Number(0.0))?;
    Ok(all)
}

fn symbol_match(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "[Symbol.match]")?;
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let flags = read_flags(vm, regexp)?;
    if !has_flag(&flags, "g") {
        return exec_object(vm, regexp, &text);
    }
    let mut found = Vec::new();
    if is_pristine(vm, regexp) {
        for captures in find_all(vm, regexp, &text)? {
            let (start, end) = captures[0].unwrap_or_default();
            found.push(vm.new_js_string(text.slice(start, end)));
        }
    } else {
        let unicode = has_flag(&flags, "u") || has_flag(&flags, "v");
        vm.set(regexp, vm.names.last_index, Value::Number(0.0))?;
        while let Value::Object(result) = exec_object(vm, regexp, &text)? {
            vm.tick()?;
            let matched = vm.get(result, 0)?;
            let matched = vm.to_js_string(matched)?;
            if matched.is_empty() {
                advance_last_index(vm, regexp, &text, unicode)?;
            }
            found.push(vm.new_js_string(matched));
        }
    }
    if found.is_empty() {
        return Ok(Value::Null);
    }
    Ok(vm.new_array(found).into())
}

fn symbol_match_all(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "[Symbol.matchAll]")?;
    let string = vm.to_string_id(call.arg(vm, 0))?;
    let default = vm.intrinsics().regexp;
    let constructor = vm.species(regexp, default)?;
    let flags = read_flags(vm, regexp)?;
    let flags_value = vm.new_js_string(flags.clone());
    let matcher = vm.construct(constructor, &[call.this(), flags_value], constructor)?;
    let matcher = vm.to_object(matcher)?;
    let last_index = vm.get(regexp, vm.names.last_index)?;
    let last_index = vm.to_length(last_index)?;
    vm.set(matcher, vm.names.last_index, Value::Number(last_index))?;
    let state = RegExpStringIterator {
        regexp: matcher,
        string,
        global: has_flag(&flags, "g"),
        unicode: has_flag(&flags, "u") || has_flag(&flags, "v"),
        done: false,
    };
    let prototype = vm.intrinsics().regexp_string_iterator_prototype;
    Ok(vm.heap.new_object(Some(prototype), Kind::RegExpStringIterator(Box::new(state))).into())
}

fn string_iterator_next(vm: &mut Vm, call: &Call) -> JsResult {
    let state = match call.this() {
        Value::Object(id) => match &vm.heap[id].kind {
            Kind::RegExpStringIterator(state) => Some((id, **state)),
            _ => None,
        },
        _ => None,
    };
    let Some((id, state)) = state else { return vm.wrong_receiver("next", call.this()) };
    if state.done {
        return Ok(vm.iterator_object(Value::Undefined, true));
    }
    let text = vm.heap.string(state.string);
    let result = exec_object(vm, state.regexp, &text);
    let finished = !matches!(result, Ok(Value::Object(_))) || !state.global;
    if finished && let Kind::RegExpStringIterator(state) = &mut vm.heap[id].kind {
        state.done = true;
    }
    let Value::Object(result) = result? else { return Ok(vm.iterator_object(Value::Undefined, true)) };
    if state.global {
        let matched = vm.get(result, 0)?;
        if vm.to_js_string(matched)?.is_empty() {
            advance_last_index(vm, state.regexp, &text, state.unicode)?;
        }
    }
    Ok(vm.iterator_object(result.into(), false))
}

fn symbol_search(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "[Symbol.search]")?;
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let previous = vm.get(regexp, vm.names.last_index)?;
    if !vm.same_value(previous, Value::Number(0.0)) {
        vm.set(regexp, vm.names.last_index, Value::Number(0.0))?;
    }
    let result = exec_object(vm, regexp, &text)?;
    let current = vm.get(regexp, vm.names.last_index)?;
    if !vm.same_value(current, previous) {
        vm.set(regexp, vm.names.last_index, previous)?;
    }
    match result {
        Value::Object(result) => vm.get(result, vm.names.index),
        _ => Ok(Value::Number(-1.0)),
    }
}

fn symbol_split(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "[Symbol.split]")?;
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let default = vm.intrinsics().regexp;
    let constructor = vm.species(regexp, default)?;
    let limit = call.arg(vm, 1);
    // Nobody can see the copy that is made otherwise, and no script runs on the way.
    if constructor == Value::Object(default)
        && matches!(limit, Value::Undefined | Value::Number(_))
        && !text.is_empty()
        && is_pristine(vm, regexp)
    {
        let limit = if limit.is_undefined() { u32::MAX } else { vm.to_uint32(limit)? } as usize;
        if limit == 0 {
            return Ok(vm.new_array(Vec::new()).into());
        }
        return split_directly(vm, regexp, &text, limit);
    }
    let flags = read_flags(vm, regexp)?;
    let unicode = has_flag(&flags, "u") || has_flag(&flags, "v");
    let mut new_flags = flags.to_string();
    if !has_flag(&flags, "y") {
        new_flags.push('y');
    }
    let new_flags = vm.new_string(&new_flags);
    let splitter = vm.construct(constructor, &[call.this(), new_flags], constructor)?;
    let splitter = vm.to_object(splitter)?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_uint32(limit)? } as usize;
    let mut parts = Vec::new();
    if limit == 0 {
        return Ok(vm.new_array(parts).into());
    }
    if text.is_empty() {
        if exec_object(vm, splitter, &text)? == Value::Null {
            parts.push(vm.new_js_string(text));
        }
        return Ok(vm.new_array(parts).into());
    }
    if is_pristine(vm, splitter) {
        return split_directly(vm, splitter, &text, limit);
    }
    let size = text.len() as f64;
    let mut start = 0.0;
    let mut at = 0.0;
    while at < size {
        vm.tick()?;
        vm.set(splitter, vm.names.last_index, Value::Number(at))?;
        let result = exec_object(vm, splitter, &text)?;
        let Value::Object(result) = result else {
            at = advance(&text, at, unicode);
            continue;
        };
        let end = vm.get(splitter, vm.names.last_index)?;
        let end = vm.to_length(end)?.min(size);
        if end == start {
            at = advance(&text, at, unicode);
            continue;
        }
        parts.push(vm.new_js_string(text.slice(start as usize, at as usize)));
        if parts.len() >= limit {
            return Ok(vm.new_array(parts).into());
        }
        start = end;
        let count = vm.length_of(result)?;
        let mut index = 1.0;
        while index < count {
            parts.push(vm.get_position(result, index)?);
            if parts.len() >= limit {
                return Ok(vm.new_array(parts).into());
            }
            index += 1.0;
        }
        at = start;
    }
    parts.push(vm.new_js_string(text.slice(start as usize, text.len())));
    Ok(vm.new_array(parts).into())
}

/// Splits with one search per match instead of one attempt per position.
fn split_directly(vm: &mut Vm, splitter: ObjectId, text: &JsString, limit: usize) -> JsResult {
    let Kind::RegExp(data) = &vm.heap[splitter].kind else { return Ok(Value::Undefined) };
    let program = Rc::clone(&data.program);
    let unicode = program.flags.by_code_point();
    let mut parts = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < text.len() {
        vm.tick()?;
        let hooks = &mut vm.hooks;
        let found = program.find(text, at, false, &mut || hooks.should_interrupt());
        let captures = match found {
            Ok(Some(captures)) => captures,
            Ok(None) => break,
            Err(MatchError::Interrupted) => return Err(vm.terminate()),
            Err(MatchError::TooComplex) => return vm.throw_range("Regular expression too complex"),
        };
        let (from, end) = captures[0].unwrap_or_default();
        if from >= text.len() {
            break;
        }
        remember(vm, splitter, text, &captures);
        if end == start || end == from && from == start {
            at = advance(text, from as f64, unicode) as usize;
            continue;
        }
        parts.push(vm.new_js_string(text.slice(start, from)));
        parts.extend(capture_values(vm, text, &captures).into_iter().skip(1));
        if parts.len() >= limit {
            parts.truncate(limit);
            return Ok(vm.new_array(parts).into());
        }
        start = end;
        at = end;
    }
    parts.push(vm.new_js_string(text.slice(start, text.len())));
    Ok(vm.new_array(parts).into())
}

fn symbol_replace(vm: &mut Vm, call: &Call) -> JsResult {
    let regexp = this_object(vm, call.this(), "[Symbol.replace]")?;
    let text = vm.to_js_string(call.arg(vm, 0))?;
    let replacement = call.arg(vm, 1);
    let template = if vm.is_callable(replacement) { None } else { Some(vm.to_js_string(replacement)?) };
    let flags = read_flags(vm, regexp)?;
    let is_global = has_flag(&flags, "g");
    if is_pristine(vm, regexp) {
        return replace_directly(vm, regexp, &text, replacement, template.as_ref(), is_global);
    }
    let unicode = has_flag(&flags, "u") || has_flag(&flags, "v");
    if is_global {
        vm.set(regexp, vm.names.last_index, Value::Number(0.0))?;
    }
    let mut results = Vec::new();
    while let Value::Object(result) = exec_object(vm, regexp, &text)? {
        vm.tick()?;
        results.push(result);
        if !is_global {
            break;
        }
        let matched = vm.get(result, 0)?;
        if vm.to_js_string(matched)?.is_empty() {
            advance_last_index(vm, regexp, &text, unicode)?;
        }
    }
    let mut out = StringBuilder::new();
    let mut end = 0;
    let whole = if template.is_none() { vm.new_js_string(text.clone()) } else { Value::Undefined };
    for result in results {
        let count = (vm.length_of(result)? - 1.0).max(0.0);
        let matched = vm.get(result, 0)?;
        let matched = vm.to_js_string(matched)?;
        let position = vm.get(result, vm.names.index)?;
        let position = vm.to_integer(position)?.clamp(0.0, text.len() as f64) as usize;
        let mut captures = Vec::new();
        let mut index = 1.0;
        while index <= count {
            vm.tick()?;
            let capture = vm.get_position(result, index)?;
            captures.push(if capture.is_undefined() { None } else { Some(vm.to_js_string(capture)?) });
            index += 1.0;
        }
        let groups = vm.get(result, vm.names.groups)?;
        let mut piece = StringBuilder::new();
        match &template {
            None => {
                let captures =
                    captures.into_iter().map(|c| c.map_or(Value::Undefined, |c| vm.new_js_string(c)));
                let captures: Vec<Value> = captures.collect();
                let matched = vm.new_js_string(matched.clone());
                piece.push(&call_replacer(vm, replacement, matched, captures, position, whole, groups)?);
            }
            Some(template) => {
                let groups = if groups.is_undefined() { groups } else { vm.to_object(groups)?.into() };
                let end = position + matched.len();
                // A strange `exec` may report a match that is not in the text.
                if text.slice(position, end) == matched {
                    let found = Substitution { text: &text, position, end, captures: &captures, groups };
                    found.apply(vm, template, &mut piece)?;
                } else {
                    let mut whole = StringBuilder::new();
                    whole.push_range(&text, 0, position);
                    whole.push(&matched);
                    whole.push(&text.slice(end, text.len()));
                    let whole = whole.finish();
                    let found = Substitution { text: &whole, position, end, captures: &captures, groups };
                    found.apply(vm, template, &mut piece)?;
                }
            }
        }
        if position >= end {
            out.push_range(&text, end, position);
            out.push(&piece.finish());
            if out.len() > crate::heap::MAX_STRING {
                return vm.throw_range("Invalid string length");
            }
            end = (position + matched.len()).min(text.len());
        }
    }
    finish_replace(vm, out, &text, end)
}

fn finish_replace(vm: &mut Vm, mut out: StringBuilder, text: &JsString, end: usize) -> JsResult {
    out.push_range(text, end, text.len());
    if out.len() > crate::heap::MAX_STRING {
        return vm.throw_range("Invalid string length");
    }
    Ok(vm.new_js_string(out.finish()))
}

fn call_replacer(
    vm: &mut Vm,
    function: Value,
    matched: Value,
    captures: Vec<Value>,
    position: usize,
    text: Value,
    groups: Value,
) -> JsResult<JsString> {
    let mut arguments = vec![matched];
    arguments.extend(captures);
    arguments.push(Value::from(position));
    arguments.push(text);
    if !groups.is_undefined() {
        arguments.push(groups);
    }
    let result = vm.call(function, Value::Undefined, &arguments)?;
    vm.to_js_string(result)
}

fn replace_directly(
    vm: &mut Vm,
    regexp: ObjectId,
    text: &JsString,
    replacement: Value,
    template: Option<&JsString>,
    is_global: bool,
) -> JsResult {
    let Kind::RegExp(data) = &vm.heap[regexp].kind else { return Ok(Value::Undefined) };
    let program = Rc::clone(&data.program);
    let all =
        if is_global { find_all(vm, regexp, text)? } else { find(vm, regexp, text)?.into_iter().collect() };
    if all.is_empty() {
        return Ok(vm.new_js_string(text.clone()));
    }
    let plain = template.is_some_and(|t| t.index_of(&JsString::from("$"), 0).is_none());
    let mut out = StringBuilder::new();
    let mut end = 0;
    let whole = if template.is_none() { vm.new_js_string(text.clone()) } else { Value::Undefined };
    for captures in all {
        vm.tick()?;
        let (from, to) = captures[0].unwrap_or_default();
        out.push_range(text, end, from);
        end = to;
        match template {
            Some(template) if plain => out.push(template),
            Some(template) => {
                let groups = if program.names.is_empty() {
                    Value::Undefined
                } else {
                    let values = capture_values(vm, text, &captures);
                    groups_object(vm, &program, &values)
                };
                let slices: Vec<_> =
                    captures[1..].iter().map(|c| c.map(|(start, end)| text.slice(start, end))).collect();
                let found = Substitution { text, position: from, end: to, captures: &slices, groups };
                found.apply(vm, template, &mut out)?;
            }
            None => {
                let mut values = capture_values(vm, text, &captures);
                let groups = groups_object(vm, &program, &values);
                let matched = values.remove(0);
                out.push(&call_replacer(vm, replacement, matched, values, from, whole, groups)?);
            }
        }
        if out.len() > crate::heap::MAX_STRING {
            return vm.throw_range("Invalid string length");
        }
    }
    finish_replace(vm, out, text, end)
}
