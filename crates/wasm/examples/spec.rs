//! Runs the [tests of the WebAssembly specification][tests] against the engine.
//!
//! ```text
//! cargo run --release -p spook-wasm --example spec -- PATH_TO_TESTS [OPTIONS] [FILTER...]
//! ```
//!
//! A filter is a part of a script's path, such as `core/gc`. Options:
//!
//! - `--stress`: collect garbage at every opportunity
//! - `--verbose`: print why assertions failed
//!
//! Every assertion counts, as does every module that has to work. Some
//! assertions are about the text format only, which browsers do not have. They
//! are left out, and counted apart.
//!
//! [tests]: https://github.com/WebAssembly/spec/tree/main/test

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use spook_wasm::{
    AtomicKind, Extern, Func, FuncType, GlobalType, Heap, InstanceId, Limits, LinkError, MemoryType, Module,
    Outcome, Reached, Ref, RefType, Store, TableType, Trap, ValType,
};
use wast::core::{NanPattern, V128Pattern, WastArgCore, WastRetCore};
use wast::parser::{ParseBuffer, parse};
use wast::{QuoteWat, Wast, WastArg, WastDirective, WastExecute, WastInvoke, WastRet, Wat};

const TIMEOUT: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let (mut root, mut filters) = (None, Vec::new());
    let (mut stress, mut verbose) = (false, false);
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--stress" => stress = true,
            "--verbose" => verbose = true,
            _ if root.is_none() => root = Some(PathBuf::from(argument)),
            _ => filters.push(argument),
        }
    }
    let Some(root) = root else {
        eprintln!("Usage: spec PATH_TO_TESTS [OPTIONS] [FILTER...]");
        return ExitCode::FAILURE;
    };
    let mut scripts = Vec::new();
    find(&root, &mut scripts);
    scripts.sort();
    let name = |path: &Path| path.strip_prefix(&root).unwrap_or(path).to_string_lossy().into_owned();
    scripts.retain(|path| filters.is_empty() || filters.iter().any(|filter| name(path).contains(filter)));
    let (mut files, mut passed, mut failed, mut text) = (0, 0, 0, 0);
    for path in &scripts {
        let name = name(path);
        let run = std::panic::catch_unwind(|| run_script(path, stress));
        let result =
            run.unwrap_or_else(|_| Report { failures: vec!["panicked".to_owned()], ..Report::default() });
        passed += result.passed;
        text += result.text;
        failed += result.failures.len();
        files += usize::from(result.failures.is_empty());
        if !result.failures.is_empty() {
            println!("FAIL {name}: {} of {}", result.failures.len(), result.failures.len() + result.passed);
            for failure in result.failures.iter().take(if verbose { 20 } else { 0 }) {
                println!("    {failure}");
            }
        }
    }
    println!("{files} of {} scripts and {passed} of {} assertions pass.", scripts.len(), passed + failed);
    println!("{text} more are about the text format only.");
    if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn find(path: &Path, found: &mut Vec<PathBuf>) {
    if path.extension().is_some_and(|extension| extension == "wast") {
        found.push(path.to_owned());
    }
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        find(&entry.path(), found);
    }
}

#[derive(Default)]
struct Report {
    passed: usize,
    failures: Vec<String>,
    text: usize,
}

/// What a script did instead of returning.
enum Failure {
    Trap(Trap),
    Exception,
    Link(LinkError),
    Other(String),
}

impl Failure {
    fn message(&self) -> String {
        match self {
            Self::Trap(trap) => trap.to_string(),
            Self::Exception => "exception".to_owned(),
            Self::Link(LinkError::Import(_, _)) => "unlinkable".to_owned(),
            Self::Link(error) => error.to_string(),
            Self::Other(message) => message.clone(),
        }
    }
}

struct Script {
    store: Store,
    deadline: Instant,
    spectest: HashMap<String, Extern>,
    /// Instances by the name that modules import from.
    registered: HashMap<String, InstanceId>,
    named: HashMap<String, InstanceId>,
    definitions: HashMap<String, Arc<Module>>,
    current: Option<InstanceId>,
    last_definition: Option<Arc<Module>>,
    kept: Vec<Reached>,
}

fn run_script(path: &Path, stress: bool) -> Report {
    let mut report = Report::default();
    let source = std::fs::read_to_string(path).unwrap_or_default();
    let is_old = path.components().any(|part| part.as_os_str() == "legacy");
    let source = if is_old { unfold_try(&source) } else { source };
    let failed =
        |error: wast::Error| Report { failures: vec![format!("cannot parse: {error}")], ..Report::default() };
    let mut lexer = wast::lexer::Lexer::new(&source);
    lexer.allow_confusing_unicode(true);
    let buffer = match ParseBuffer::new_with_lexer(lexer) {
        Ok(buffer) => buffer,
        Err(error) => return failed(error),
    };
    let wast = match parse::<Wast>(&buffer) {
        Ok(wast) => wast,
        Err(error) => return failed(error),
    };
    let mut script = Script::new(stress);
    for directive in wast.directives {
        let line = directive.span().linecol_in(&source).0 + 1;
        match script.run(directive) {
            Ok(true) => report.passed += 1,
            Ok(false) => report.text += 1,
            Err(message) => report.failures.push(format!("line {line}: {message}")),
        }
    }
    report
}

impl Script {
    fn new(stress: bool) -> Self {
        let mut store = Store::new();
        store.set_stress(stress);
        let mut script = Self {
            store,
            deadline: Instant::now() + TIMEOUT,
            spectest: HashMap::new(),
            registered: HashMap::new(),
            named: HashMap::new(),
            definitions: HashMap::new(),
            current: None,
            last_definition: None,
            kept: Vec::new(),
        };
        script.add_spectest();
        script
    }

    fn add_spectest(&mut self) {
        use ValType::{F32, F64, I32, I64};
        let store = &mut self.store;
        let functions: [(&str, &[ValType]); 7] = [
            ("print", &[]),
            ("print_i32", &[I32]),
            ("print_i64", &[I64]),
            ("print_f32", &[F32]),
            ("print_f64", &[F64]),
            ("print_i32_f32", &[I32, F32]),
            ("print_f64_f64", &[F64, F64]),
        ];
        for (name, params) in functions {
            let func = store.new_host_function(FuncType { params: params.into(), results: [].into() }, 0);
            self.spectest.insert(name.to_owned(), Extern::Func(func));
        }
        for (name, ty, value) in [
            ("global_i32", I32, 666),
            ("global_i64", I64, 666),
            ("global_f32", F32, 666.6_f32.to_bits().into()),
            ("global_f64", F64, 666.6_f64.to_bits()),
        ] {
            let global = store.new_global(GlobalType { value: ty, mutable: false }, [value, 0]);
            self.spectest.insert(name.to_owned(), Extern::Global(global));
        }
        for (name, is_64) in [("table", false), ("table64", true)] {
            let limits = Limits { min: 10, max: Some(20) };
            let table =
                store.new_table(TableType { limits, is_64, element: RefType::FUNC }, 0).expect("small");
            self.spectest.insert(name.to_owned(), Extern::Table(table));
        }
        for (name, is_shared) in [("memory", false), ("shared_memory", true)] {
            let limits = Limits { min: 1, max: Some(2) };
            let memory = store.new_memory(MemoryType { limits, is_64: false, is_shared }).expect("small");
            self.spectest.insert(name.to_owned(), Extern::Memory(memory));
        }
        self.kept.extend(self.spectest.values().map(|external| Reached::from(*external)));
    }

    /// Returns whether it was about more than text.
    fn run(&mut self, directive: WastDirective) -> Result<bool, String> {
        match directive {
            WastDirective::Module(mut module) => {
                let name = name_of(&module);
                self.current = None;
                let module = self.compile(&mut module)?;
                let instance = self.instantiate(&module).map_err(|f| f.message())?;
                if let Some(name) = name {
                    self.named.insert(name, instance);
                }
                self.current = Some(instance);
            }
            WastDirective::ModuleDefinition(mut module) => {
                let name = name_of(&module);
                let module = self.compile(&mut module)?;
                if let Some(name) = name {
                    self.definitions.insert(name, Arc::clone(&module));
                }
                self.last_definition = Some(module);
            }
            WastDirective::ModuleInstance { instance, module, .. } => {
                let module = match module {
                    Some(id) => self.definitions.get(id.name()).cloned(),
                    None => self.last_definition.clone(),
                };
                let module = module.ok_or("unknown module")?;
                let created = self.instantiate(&module).map_err(|f| f.message())?;
                if let Some(id) = instance {
                    self.named.insert(id.name().to_owned(), created);
                }
                self.current = Some(created);
            }
            WastDirective::AssertMalformed { mut module, .. }
            | WastDirective::AssertMalformedCustom { mut module, .. } => {
                if matches!(module, QuoteWat::QuoteModule(..)) {
                    return Ok(false);
                }
                let Ok(bytes) = module.encode() else { return Ok(false) };
                if Module::new(&bytes).is_ok() {
                    return Err("a malformed module was accepted".to_owned());
                }
            }
            // Engines do not look into custom sections.
            WastDirective::AssertInvalidCustom { .. } => return Ok(false),
            WastDirective::AssertInvalid { mut module, message, .. } => {
                let Ok(bytes) = module.encode() else { return Ok(false) };
                if Module::new(&bytes).is_ok() {
                    return Err(format!("an invalid module was accepted: {message}"));
                }
            }
            WastDirective::Register { name, module, .. } => {
                let instance = self.instance(module)?;
                self.registered.insert(name.to_owned(), instance);
            }
            WastDirective::Invoke(invoke) => {
                self.invoke(&invoke).map_err(|f| f.message())?;
            }
            WastDirective::AssertTrap { exec, message, .. } => self.expect_failure(exec, message)?,
            WastDirective::AssertExhaustion { call, message, .. } => {
                self.expect_failure(WastExecute::Invoke(call), message)?;
            }
            WastDirective::AssertUnlinkable { module, message, .. } => {
                self.expect_failure(WastExecute::Wat(module), message)?;
            }
            WastDirective::AssertException { exec, .. } => self.expect_failure(exec, "exception")?,
            WastDirective::AssertReturn { exec, results, .. } => {
                let (values, types) = self.execute(exec).map_err(|f| f.message())?;
                if types.len() != results.len() {
                    return Err(format!("{} results instead of {}", types.len(), results.len()));
                }
                let mut slot = 0;
                for (ty, expected) in types.iter().zip(&results) {
                    let value = &values[slot..slot + ty.slots() as usize];
                    slot += value.len();
                    if !self.matches(value, expected) {
                        return Err(format!("{value:x?} instead of {expected:?}"));
                    }
                }
            }
            _ => return Err("unsupported directive".to_owned()),
        }
        Ok(true)
    }

    fn compile(&self, module: &mut QuoteWat) -> Result<Arc<Module>, String> {
        let bytes = module.encode().map_err(|error| error.to_string())?;
        Module::new(&bytes).map(Arc::new).map_err(|error| error.to_string())
    }

    fn instantiate(&mut self, module: &Arc<Module>) -> Result<InstanceId, Failure> {
        let mut imports = Vec::new();
        for (index, import) in module.imports().iter().enumerate() {
            let external = if import.module == "spectest" {
                self.spectest.get(&import.name).copied()
            } else {
                self.registered.get(&import.module).and_then(|instance| self.export(*instance, &import.name))
            };
            let unknown = || Failure::Link(LinkError::Import(index, "unknown import".to_owned()));
            imports.push(external.ok_or_else(unknown)?);
        }
        let instance = self.store.instantiate(module, &imports).map_err(|error| match error {
            LinkError::Trap(trap) => Failure::Trap(trap),
            error => Failure::Link(error),
        })?;
        self.kept.push(Reached::Instance(instance));
        if let Some(start) = self.store.start_function(instance) {
            self.call(start, &[])?;
        }
        Ok(instance)
    }

    fn instance(&self, id: Option<wast::token::Id>) -> Result<InstanceId, String> {
        let instance = match id {
            Some(id) => self.named.get(id.name()).copied(),
            None => self.current,
        };
        instance.ok_or_else(|| "unknown instance".to_owned())
    }

    fn export(&self, instance: InstanceId, name: &str) -> Option<Extern> {
        let index = self.store.module(instance).exports().iter().position(|export| export.name == name)?;
        Some(self.store.exports(instance)[index])
    }

    fn expect_failure(&mut self, exec: WastExecute, expected: &str) -> Result<(), String> {
        match self.execute(exec) {
            Ok(_) => Err(format!("returned instead of: {expected}")),
            Err(Failure::Link(_)) => Ok(()),
            Err(failure) => {
                let message = failure.message();
                let is_same = expected.starts_with(&message) || message.starts_with(expected);
                if is_same { Ok(()) } else { Err(format!("'{message}' instead of '{expected}'")) }
            }
        }
    }

    fn execute(&mut self, exec: WastExecute) -> Result<(Vec<u64>, Vec<ValType>), Failure> {
        match exec {
            WastExecute::Invoke(invoke) => self.invoke(&invoke),
            WastExecute::Wat(Wat::Module(module)) => {
                let module = self.compile(&mut QuoteWat::Wat(Wat::Module(module))).map_err(Failure::Other)?;
                self.instantiate(&module)?;
                Ok((Vec::new(), Vec::new()))
            }
            WastExecute::Wat(Wat::Component(_)) => {
                Err(Failure::Other("components are not supported".to_owned()))
            }
            WastExecute::Get { module, global, .. } => {
                let instance = self.instance(module).map_err(Failure::Other)?;
                let Some(Extern::Global(global)) = self.export(instance, global) else {
                    return Err(Failure::Other("unknown global".to_owned()));
                };
                let ty = self.store.global_type(global).value;
                Ok((self.store.global_get(global)[..ty.slots() as usize].to_vec(), vec![ty]))
            }
        }
    }

    fn invoke(&mut self, invoke: &WastInvoke) -> Result<(Vec<u64>, Vec<ValType>), Failure> {
        let instance = self.instance(invoke.module).map_err(Failure::Other)?;
        let Some(Extern::Func(func)) = self.export(instance, invoke.name) else {
            return Err(Failure::Other(format!("unknown function {}", invoke.name)));
        };
        let arguments: Vec<u64> = invoke.args.iter().flat_map(argument).collect();
        let results = self.call(func, &arguments)?;
        Ok((results, self.store.func_type(func).results.to_vec()))
    }

    /// Does what the interpreter asks for until the function is over.
    fn call(&mut self, func: Func, arguments: &[u64]) -> Result<Vec<u64>, Failure> {
        let mut outcome = self.store.call(func, arguments);
        loop {
            outcome = match outcome {
                Outcome::Done => {
                    let count = spook_wasm::slots(&self.store.func_type(func).results);
                    return Ok(self.store.results(count).to_vec());
                }
                Outcome::Trap(trap) => return Err(Failure::Trap(trap)),
                Outcome::Exception(_) => return Err(Failure::Exception),
                Outcome::Call { .. } => self.store.finish_call(&[]),
                // Nobody else is there to wait or to be woken up.
                Outcome::Atomic(wait) => match wait.kind {
                    AtomicKind::Notify(_) => self.store.finish_call(&[0]),
                    AtomicKind::Wait(_) => self.store.finish_call(&[2]),
                },
                Outcome::Collect => {
                    for kept in self.kept.clone() {
                        self.store.mark(kept, &mut |_| {});
                    }
                    self.store.mark_stack(&mut |_| {});
                    self.store.sweep();
                    self.store.resume()
                }
                Outcome::Interrupt if Instant::now() > self.deadline => {
                    self.store.abandon();
                    return Err(Failure::Other("timeout".to_owned()));
                }
                Outcome::Interrupt => self.store.resume(),
            }
        }
    }

    fn matches(&self, value: &[u64], expected: &WastRet) -> bool {
        let WastRet::Core(expected) = expected else { return false };
        self.core_matches(value, expected)
    }

    fn core_matches(&self, value: &[u64], expected: &WastRetCore) -> bool {
        let bits = value[0];
        let reference = Ref::from_bits(bits);
        let is = |heap| self.store.ref_is(bits, RefType { nullable: false, heap });
        match expected {
            WastRetCore::I32(expected) => bits == u64::from(*expected as u32),
            WastRetCore::I64(expected) => bits == *expected as u64,
            WastRetCore::F32(expected) => f32_matches(bits as u32, expected) && bits >> 32 == 0,
            WastRetCore::F64(expected) => f64_matches(bits, expected),
            WastRetCore::V128(expected) => vector_matches(value, expected),
            WastRetCore::RefNull(_) => bits == 0,
            WastRetCore::RefExtern(None) => reference.is_some(),
            WastRetCore::RefExtern(Some(expected)) | WastRetCore::RefHost(expected) => {
                reference == Some(Ref::Extern(*expected))
            }
            WastRetCore::RefFunc(_) => matches!(reference, Some(Ref::Func(_))),
            WastRetCore::RefAny => reference.is_some(),
            WastRetCore::RefEq => is(Heap::Eq),
            WastRetCore::RefArray => is(Heap::Array),
            WastRetCore::RefStruct => is(Heap::Struct),
            WastRetCore::RefI31 | WastRetCore::RefI31Shared => is(Heap::I31),
            WastRetCore::Either(options) => options.iter().any(|option| self.core_matches(value, option)),
        }
    }
}

/// Rewrites `(try (do A) (catch $e B))` as `try A catch $e B end`. The parser does not know the folded form of the older instructions any more.
fn unfold_try(source: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find("(try") {
        let end = start + closing(&rest[start..]);
        let body = &rest[start + 4..end];
        let Some(parts) = body.find("(do") else {
            result.push_str(&rest[..start + 4]);
            rest = &rest[start + 4..];
            continue;
        };
        let (head, mut parts) = body.split_at(parts);
        result.push_str(&format!("{} try {head} ", &rest[..start]));
        let mut has_end = true;
        while let Some(start) = parts.find('(') {
            let end = start + closing(&parts[start..]);
            let part = &parts[start + 1..end];
            result.push_str(&unfold_try(part.strip_prefix("do").unwrap_or(part)));
            result.push(' ');
            has_end &= !part.starts_with("delegate");
            parts = &parts[end + 1..];
        }
        result.push_str(if has_end { "end" } else { "" });
        rest = &rest[end + 1..];
    }
    result + rest
}

/// Where the parenthesis that `text` starts with is closed.
fn closing(text: &str) -> usize {
    let mut depth = 0;
    let end = text.bytes().position(|byte| {
        depth += i32::from(byte == b'(') - i32::from(byte == b')');
        depth == 0
    });
    end.unwrap_or(text.len() - 1)
}

fn name_of(module: &QuoteWat) -> Option<String> {
    module.name().map(|id| id.name().to_owned())
}

fn argument(argument: &WastArg) -> Vec<u64> {
    let WastArg::Core(argument) = argument else { return vec![0] };
    match argument {
        WastArgCore::I32(value) => vec![u64::from(*value as u32)],
        WastArgCore::I64(value) => vec![*value as u64],
        WastArgCore::F32(value) => vec![u64::from(value.bits)],
        WastArgCore::F64(value) => vec![value.bits],
        WastArgCore::V128(value) => {
            let value = u128::from_le_bytes(value.to_le_bytes());
            vec![value as u64, (value >> 64) as u64]
        }
        WastArgCore::RefNull(_) => vec![0],
        WastArgCore::RefExtern(id) | WastArgCore::RefHost(id) => vec![Ref::Extern(*id).to_bits()],
    }
}

fn f32_matches(bits: u32, expected: &NanPattern<wast::token::F32>) -> bool {
    match expected {
        NanPattern::CanonicalNan => bits & 0x7fff_ffff == 0x7fc0_0000,
        NanPattern::ArithmeticNan => bits & 0x7fc0_0000 == 0x7fc0_0000,
        NanPattern::Value(value) => bits == value.bits,
    }
}

fn f64_matches(bits: u64, expected: &NanPattern<wast::token::F64>) -> bool {
    match expected {
        NanPattern::CanonicalNan => bits << 1 == 0x7ff8_0000_0000_0000 << 1,
        NanPattern::ArithmeticNan => bits & 0x7ff8_0000_0000_0000 == 0x7ff8_0000_0000_0000,
        NanPattern::Value(value) => bits == value.bits,
    }
}

fn vector_matches(value: &[u64], expected: &V128Pattern) -> bool {
    let vector = u128::from(value[0]) | u128::from(value[1]) << 64;
    let lane = |index: usize, bits: usize| (vector >> (index * bits)) as u64 & (u64::MAX >> (64 - bits));
    match expected {
        V128Pattern::I8x16(lanes) => lanes.iter().enumerate().all(|(i, x)| lane(i, 8) == u64::from(*x as u8)),
        V128Pattern::I16x8(lanes) => {
            lanes.iter().enumerate().all(|(i, x)| lane(i, 16) == u64::from(*x as u16))
        }
        V128Pattern::I32x4(lanes) => {
            lanes.iter().enumerate().all(|(i, x)| lane(i, 32) == u64::from(*x as u32))
        }
        V128Pattern::I64x2(lanes) => lanes.iter().enumerate().all(|(i, x)| lane(i, 64) == *x as u64),
        V128Pattern::F32x4(lanes) => {
            lanes.iter().enumerate().all(|(i, x)| f32_matches(lane(i, 32) as u32, x))
        }
        V128Pattern::F64x2(lanes) => lanes.iter().enumerate().all(|(i, x)| f64_matches(lane(i, 64), x)),
    }
}
