//! Runs [Test262](https://github.com/tc39/test262) against the engine.
//!
//! ```text
//! cargo run --release -p spook-js --example test262 -- PATH_TO_TEST262 [OPTIONS] [FILTER...]
//! ```
//!
//! A filter is a part of a test's path, such as `built-ins/Array`. Options:
//!
//! - `--jobs N`: worker processes, by default one per core
//! - `--timeout SECONDS`: for each test, by default 10
//! - `--stress N`: collect garbage at every n-th opportunity
//! - `--results FILE`: write one sorted `status path` line per test, to compare runs
//! - `--compare FILE`: list what changed since that earlier `--results` file
//! - `--verbose`: print why each test failed
//!
//! Tests run in worker processes, so that a crash or hang only costs the test
//! that caused it. Tests for features the engine does not have are skipped.
//! They count as not passing.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use spook_js::{
    Call, Error, Hooks, HostClass, HostData, HostImport, HostModule, JsResult, Limits, ModuleId,
    ModuleSource, ObjectId, Persistent, SharedMemory, Tracer, Value, Vm,
};

/// Features that are not implemented, with the reason.
const UNSUPPORTED: &[(&str, &str)] =
    &[("ShadowRealm", "not in the standard"), ("export-defer", "not in the standard")];

fn main() -> ExitCode {
    let options = match Options::parse() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    if options.is_worker {
        run_worker(&options);
        return ExitCode::SUCCESS;
    }
    let started = Instant::now();
    let tests = Arc::new(options.tests());
    if tests.is_empty() {
        eprintln!("No tests found in {}", options.root.display());
        return ExitCode::FAILURE;
    }
    let next = Arc::new(Mutex::new(0));
    let threads: Vec<_> = (0..options.jobs.min(tests.len()))
        .map(|_| {
            let (tests, next, options) = (Arc::clone(&tests), Arc::clone(&next), options.clone());
            std::thread::spawn(move || drive_worker(&options, &tests, &next))
        })
        .collect();
    let mut results: Vec<(String, Outcome)> = Vec::new();
    for thread in threads {
        results.extend(thread.join().expect("driver threads do not panic"));
    }
    results.sort_by(|a, b| a.0.cmp(&b.0));
    report(&options, &results, started.elapsed());
    ExitCode::SUCCESS
}

#[derive(Clone, Debug)]
struct Options {
    root: PathBuf,
    filters: Vec<String>,
    jobs: usize,
    timeout: Duration,
    stress: u32,
    results: Option<PathBuf>,
    compare: Option<PathBuf>,
    verbose: bool,
    is_worker: bool,
}

impl Options {
    fn parse() -> Result<Self, String> {
        let mut options = Self {
            root: PathBuf::new(),
            filters: Vec::new(),
            jobs: std::thread::available_parallelism().map_or(4, Into::into),
            timeout: Duration::from_secs(10),
            stress: 0,
            results: None,
            compare: None,
            verbose: false,
            is_worker: false,
        };
        let mut arguments = std::env::args().skip(1);
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
            let number = |text: String| text.parse::<u32>().map_err(|e| format!("{text}: {e}"));
            match argument.as_str() {
                "--jobs" => options.jobs = number(value()?)?.max(1) as usize,
                "--timeout" => options.timeout = Duration::from_secs(number(value()?)?.into()),
                "--stress" => options.stress = number(value()?)?,
                "--results" => options.results = Some(value()?.into()),
                "--compare" => options.compare = Some(value()?.into()),
                "--verbose" => options.verbose = true,
                "--worker" => options.is_worker = true,
                _ if options.root.as_os_str().is_empty() => options.root = argument.into(),
                _ => options.filters.push(argument),
            }
        }
        if options.root.as_os_str().is_empty() {
            return Err("Usage: test262 PATH_TO_TEST262 [OPTIONS] [FILTER...]".to_owned());
        }
        Ok(options)
    }

    /// Paths of all tests that match, relative to the `test` directory.
    fn tests(&self) -> Vec<String> {
        let root = self.root.join("test");
        let mut found = Vec::new();
        let mut directories = vec![root.clone()];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    directories.push(path);
                    continue;
                }
                let name = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().into_owned();
                let is_test = name.ends_with(".js") && !name.contains("_FIXTURE");
                if is_test
                    && (self.filters.is_empty() || self.filters.iter().any(|f| name.contains(f.as_str())))
                {
                    found.push(name);
                }
            }
        }
        found.sort();
        found
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Pass,
    Fail,
    Skip,
    Timeout,
    Crash,
}

impl Status {
    const ALL: [(Self, &'static str); 5] = [
        (Self::Pass, "pass"),
        (Self::Fail, "fail"),
        (Self::Skip, "skip"),
        (Self::Timeout, "timeout"),
        (Self::Crash, "crash"),
    ];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|(s, _)| *s == self).map_or("", |(_, name)| name)
    }
}

#[derive(Clone, Debug)]
struct Outcome {
    status: Status,
    reason: String,
}

// The parent's side.

struct Worker {
    process: Child,
    input: ChildStdin,
    output: Receiver<String>,
}

impl Worker {
    fn start(options: &Options) -> Self {
        let program = std::env::current_exe().expect("the program knows its path");
        let mut process = Command::new(program)
            .arg(&options.root)
            .arg("--worker")
            .args(["--timeout", &options.timeout.as_secs().to_string()])
            .args(["--stress", &options.stress.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("a worker can be started");
        let input = process.stdin.take().expect("stdin is piped");
        let stdout = process.stdout.take().expect("stdout is piped");
        let (sender, output) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self { process, input, output }
    }

    /// `None` if the worker died or hung.
    fn run(&mut self, test: &str, timeout: Duration) -> Result<Outcome, Status> {
        if writeln!(self.input, "{test}").is_err() {
            return Err(Status::Crash);
        }
        // The worker stops slow tests itself, unless something is badly wrong.
        let line = self.output.recv_timeout(timeout * 4).map_err(|error| match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => Status::Timeout,
            std::sync::mpsc::RecvTimeoutError::Disconnected => Status::Crash,
        })?;
        let (status, reason) = line.split_once('\t').unwrap_or((&line, ""));
        let status = Status::ALL.iter().find(|(_, name)| *name == status).map(|(s, _)| *s);
        Ok(Outcome { status: status.ok_or(Status::Crash)?, reason: reason.to_owned() })
    }
}

fn drive_worker(options: &Options, tests: &[String], next: &Mutex<usize>) -> Vec<(String, Outcome)> {
    let mut results = Vec::new();
    let mut worker = Worker::start(options);
    loop {
        let index = {
            let mut next = next.lock().expect("no thread panics with the lock");
            *next += 1;
            *next - 1
        };
        let Some(test) = tests.get(index) else { break };
        let outcome = worker.run(test, options.timeout).unwrap_or_else(|status| {
            let _ = worker.process.kill();
            let _ = worker.process.wait();
            worker = Worker::start(options);
            Outcome { status, reason: "the worker process ended or hung".to_owned() }
        });
        results.push((test.clone(), outcome));
    }
    drop(worker.input);
    let _ = worker.process.wait();
    results
}

/// The directory a test is counted under.
fn group(test: &str) -> String {
    let parts: Vec<&str> = test.split('/').collect();
    let depth = if parts.len() > 2 { 2 } else { 1 };
    parts[..depth].join("/")
}

fn report(options: &Options, results: &[(String, Outcome)], elapsed: Duration) {
    if options.verbose {
        for (test, outcome) in
            results.iter().filter(|(_, o)| !matches!(o.status, Status::Pass | Status::Skip))
        {
            println!("{} {test}: {}", outcome.status.name(), outcome.reason);
        }
    }
    let mut groups: BTreeMap<String, BTreeMap<Status, usize>> = BTreeMap::new();
    let mut total: BTreeMap<Status, usize> = BTreeMap::new();
    let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
    for (test, outcome) in results {
        for name in [group(test), test.split('/').next().unwrap_or_default().to_owned()] {
            *groups.entry(name).or_default().entry(outcome.status).or_default() += 1;
        }
        *total.entry(outcome.status).or_default() += 1;
        if outcome.status == Status::Skip {
            *skipped.entry(&outcome.reason).or_default() += 1;
        }
    }
    println!("{:<44} {:>7} {:>7} {:>7}", "", "passed", "of", "%");
    let line = |name: &str, counts: &BTreeMap<Status, usize>| {
        let all: usize = counts.values().sum();
        let passed = counts.get(&Status::Pass).copied().unwrap_or(0);
        let mut rest = String::new();
        for (status, name) in &Status::ALL[2..] {
            if let Some(count) = counts.get(status) {
                rest.push_str(&format!("  {count} {name}"));
            }
        }
        println!("{name:<44} {passed:>7} {all:>7} {:>6.1}%{rest}", passed as f64 * 100.0 / all as f64);
    };
    for (name, counts) in &groups {
        line(name, counts);
    }
    line("total", &total);
    if !skipped.is_empty() {
        println!("\nSkipped:");
        for (reason, count) in skipped {
            println!("{count:>7} {reason}");
        }
    }
    println!("\nTook {:.0} s", elapsed.as_secs_f64());

    if let Some(path) = &options.compare {
        compare(path, results);
    }
    if let Some(path) = &options.results {
        let lines: String = results.iter().map(|(test, o)| format!("{} {test}\n", o.status.name())).collect();
        if let Err(error) = std::fs::write(path, lines) {
            eprintln!("{}: {error}", path.display());
        }
    }
}

fn compare(path: &Path, results: &[(String, Outcome)]) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return eprintln!("{}: {error}", path.display()),
    };
    let before: HashMap<&str, &str> =
        text.lines().filter_map(|l| l.split_once(' ')).map(|(status, test)| (test, status)).collect();
    println!("\nChanges:");
    for (test, outcome) in results {
        let status = outcome.status.name();
        match before.get(test.as_str()) {
            Some(old) if *old != status => println!("{old} -> {status} {test}: {}", outcome.reason),
            _ => {}
        }
    }
}

// The worker's side.

fn run_worker(options: &Options) {
    let mut harness = Harness { root: options.root.clone(), files: HashMap::new() };
    for test in std::io::stdin().lines().map_while(Result::ok) {
        let outcome = run_test(options, &mut harness, &test);
        println!("{}\t{}", outcome.status.name(), outcome.reason.replace(['\n', '\r'], " "));
    }
}

/// The helper files of the suite, read once.
struct Harness {
    root: PathBuf,
    files: HashMap<String, String>,
}

impl Harness {
    fn file(&mut self, name: &str) -> &str {
        self.files.entry(name.to_owned()).or_insert_with(|| {
            std::fs::read_to_string(self.root.join("harness").join(name)).unwrap_or_default()
        })
    }
}

/// The part of a test's description that says how to run it.
#[derive(Debug, Default)]
struct Metadata {
    flags: Vec<String>,
    includes: Vec<String>,
    features: Vec<String>,
    /// The name of the error a negative test has to end with.
    negative: Option<String>,
}

impl Metadata {
    fn parse(source: &str) -> Self {
        let mut metadata = Self::default();
        let Some(text) = source.split_once("/*---").and_then(|(_, rest)| rest.split_once("---*/")) else {
            return metadata;
        };
        let mut key = "";
        for line in text.0.split(['\n', '\r']) {
            let trimmed = line.trim();
            let mut value = trimmed;
            if !line.starts_with([' ', '\t', '-']) {
                let Some((name, rest)) = trimmed.split_once(':') else { continue };
                key = name;
                value = rest.trim();
            }
            let list = match key {
                "flags" => &mut metadata.flags,
                "includes" => &mut metadata.includes,
                "features" => &mut metadata.features,
                "negative" => {
                    if let Some(name) = value.strip_prefix("type:") {
                        metadata.negative = Some(name.trim().to_owned());
                    }
                    continue;
                }
                _ => continue,
            };
            let items =
                value.trim_start_matches("- ").trim_start_matches('[').trim_end_matches(']').split(',');
            list.extend(items.map(|i| i.trim().to_owned()).filter(|i| !i.is_empty()));
        }
        metadata
    }

    fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

fn run_test(options: &Options, harness: &mut Harness, test: &str) -> Outcome {
    let path = options.root.join("test").join(test);
    let source = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => return Outcome { status: Status::Fail, reason: error.to_string() },
    };
    let metadata = Metadata::parse(&source);
    if let Some(reason) = skip_reason(&metadata) {
        return Outcome { status: Status::Skip, reason };
    }
    let is_fixed = ["onlyStrict", "noStrict", "raw", "module"].iter().any(|flag| metadata.has_flag(flag));
    let modes: &[bool] = match (is_fixed, metadata.has_flag("onlyStrict")) {
        (false, _) => &[false, true],
        (true, strict) => &[strict],
    };
    for strict in modes {
        if let Err((status, reason)) = run_mode(options, harness, &path, &source, &metadata, *strict) {
            let mode = if *strict { "strict: " } else { "" };
            return Outcome { status, reason: format!("{mode}{reason}") };
        }
    }
    Outcome { status: Status::Pass, reason: String::new() }
}

fn skip_reason(metadata: &Metadata) -> Option<String> {
    let unsupported = UNSUPPORTED.iter().find(|(name, _)| metadata.features.iter().any(|f| f == name));
    if let Some((feature, reason)) = unsupported {
        return Some(format!("{feature}: {reason}"));
    }
    None
}

/// The specifier of a module that has a source object.
const MODULE_SOURCE: &str = "<module source>";

/// Loads modules from files and stops tests that take too long.
struct TestHooks {
    deadline: Instant,
    /// Set when the test is over, for its agents.
    is_over: Arc<AtomicBool>,
}

impl Hooks for TestHooks {
    fn should_interrupt(&mut self) -> bool {
        Instant::now() > self.deadline || self.is_over.load(Ordering::Relaxed)
    }

    fn resolve_module(&mut self, _: u32, specifier: &str, referrer: &str) -> Result<String, String> {
        if specifier == MODULE_SOURCE {
            return Ok(specifier.to_owned());
        }
        let directory = Path::new(referrer).parent().unwrap_or(Path::new(""));
        Ok(directory.join(specifier.trim_start_matches("./")).to_string_lossy().into_owned())
    }

    fn load_module(&mut self, _: u32, address: &str, kind: Option<&str>) -> ModuleSource {
        if address == MODULE_SOURCE {
            return ModuleSource::Host(Rc::new(OtherModule::default()), address.to_owned());
        }
        if kind == Some("bytes") {
            return match std::fs::read(address) {
                Ok(bytes) => ModuleSource::Bytes(bytes),
                Err(error) => ModuleSource::Failed(error.to_string()),
            };
        }
        match std::fs::read_to_string(address) {
            Ok(text) => ModuleSource::Ready(text),
            Err(error) => ModuleSource::Failed(error.to_string()),
        }
    }
}

/// What the functions of a test need.
#[derive(Default)]
struct TestData {
    printed: Vec<String>,
    /// Functions to call later, for `setTimeout`.
    timers: Vec<(Instant, Persistent)>,
    agents: Agents,
}

/// Scripts of a test that run on other threads.
#[derive(Default)]
struct Agents {
    /// Gives each its memory. Sending blocks until it was received.
    broadcasts: Vec<SyncSender<Arc<SharedMemory>>>,
    /// For the agent itself.
    received: Option<Receiver<Arc<SharedMemory>>>,
    is_leaving: bool,
    reports: Arc<Mutex<VecDeque<String>>>,
    is_over: Arc<AtomicBool>,
    timeout: Duration,
}

/// Stops the agents of a test at its end.
struct StopAgents(Arc<AtomicBool>);

impl Drop for StopAgents {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn run_mode(
    options: &Options,
    harness: &mut Harness,
    path: &Path,
    source: &str,
    metadata: &Metadata,
    strict: bool,
) -> Result<(), (Status, String)> {
    let deadline = Instant::now() + options.timeout;
    let agents = Agents { timeout: options.timeout, ..Agents::default() };
    let _stop = StopAgents(Arc::clone(&agents.is_over));
    let hooks = TestHooks { deadline, is_over: Arc::clone(&agents.is_over) };
    let mut vm = Vm::new(
        Box::new(hooks),
        Limits {
            stress_gc: options.stress,
            can_block: !metadata.has_flag("CanBlockIsFalse"),
            ..Limits::default()
        },
    );
    vm.set_host_data(Box::new(TestData { agents, ..TestData::default() }));
    add_test_object(&mut vm);
    if metadata.includes.iter().any(|name| name == "atomicsHelper.js") {
        add_set_timeout(&mut vm);
    }

    let is_async = metadata.has_flag("async");
    let mut includes = Vec::new();
    if !metadata.has_flag("raw") {
        includes.extend(["assert.js", "sta.js"]);
        if is_async {
            includes.push("doneprintHandle.js");
        }
        includes.extend(metadata.includes.iter().map(String::as_str));
    }
    for name in includes {
        let result = vm.run_script(harness.file(name), name);
        finish(&mut vm, result.map(drop), None).map_err(|(status, e)| (status, format!("{name}: {e}")))?;
    }

    let address = path.to_string_lossy();
    let mut result = if metadata.has_flag("module") {
        match vm.import_source(source, &address) {
            Ok(promise) => {
                let handle = vm.persist(promise.into());
                let uncaught = vm.run_jobs();
                let promise = vm.persistent_value(&handle).as_object().unwrap_or(promise);
                match (uncaught.first().copied(), vm.promise_result(promise)) {
                    (Some(error), _) | (None, Some(Err(error))) => Err(Error::Exception(error)),
                    (None, Some(Ok(_))) => Ok(()),
                    (None, None) if is_async => Ok(()),
                    (None, None) => return Err((Status::Fail, "the module never finished".to_owned())),
                }
            }
            Err(error) => Err(error),
        }
    } else if strict {
        vm.run_script(&format!("\"use strict\";\n{source}"), &address).map(drop)
    } else {
        vm.run_script(source, &address).map(drop)
    };
    if result.is_ok() {
        result = run_events(&mut vm);
    }
    finish(&mut vm, result, metadata.negative.as_deref())?;
    if is_async && metadata.negative.is_none() {
        let printed = vm.host_data::<TestData>().map(|d| std::mem::take(&mut d.printed)).unwrap_or_default();
        return match printed.iter().find(|line| line.starts_with("Test262:Async")) {
            Some(line) if line == "Test262:AsyncTestComplete" => Ok(()),
            Some(line) => Err((Status::Fail, line.clone())),
            None => {
                let expired = vm.hooks().should_interrupt();
                let status = if expired { Status::Timeout } else { Status::Fail };
                Err((status, "$DONE was not called".to_owned()))
            }
        };
    }
    Ok(())
}

/// Runs jobs, timers and what waits for other agents until nothing is left.
fn run_events(vm: &mut Vm) -> Result<(), Error> {
    loop {
        vm.settle_waiters();
        if let Some(error) = vm.run_jobs().first() {
            return Err(Error::Exception(*error));
        }
        let now = Instant::now();
        let Some(data) = vm.host_data::<TestData>() else { return Ok(()) };
        let is_done = data.agents.is_leaving || data.printed.iter().any(|l| l.starts_with("Test262:Async"));
        let due = data.timers.iter().position(|(due, _)| *due <= now).map(|at| data.timers.remove(at));
        let is_waiting = !data.timers.is_empty();
        if let Some((_, callback)) = due {
            let function = vm.persistent_value(&callback);
            vm.release(callback);
            vm.call(function, Value::Undefined, &[])?;
            continue;
        }
        if is_done || !(is_waiting || vm.has_waiters()) || vm.hooks().should_interrupt() {
            return Ok(());
        }
        std::thread::park_timeout(Duration::from_millis(1));
    }
}

/// Compares how a script ended with how it should have.
fn finish(vm: &mut Vm, result: Result<(), Error>, expected: Option<&str>) -> Result<(), (Status, String)> {
    match (result, expected) {
        (Ok(()), None) => Ok(()),
        (Ok(()), Some(name)) => Err((Status::Fail, format!("expected a {name}"))),
        (Err(Error::Terminated), _) => Err((Status::Timeout, "stopped".to_owned())),
        (Err(Error::Exception(value)), expected) => {
            let text = vm.describe_exception(value);
            match expected {
                Some(name) if error_name(vm, value).as_deref() == Some(name) => Ok(()),
                Some(name) => Err((Status::Fail, format!("expected a {name}, got {text}"))),
                None => Err((Status::Fail, text)),
            }
        }
    }
}

fn error_name(vm: &mut Vm, error: Value) -> Option<String> {
    let (constructor, name) = (vm.key("constructor"), vm.key("name"));
    let constructor = vm.get(error.as_object()?, constructor).ok()?;
    let name = vm.get(constructor.as_object()?, name).ok()?;
    Some(vm.to_js_string(name).ok()?.to_string())
}

/// What `document.all` is like.
struct All;

impl HostClass for All {
    fn is_callable(&self) -> bool {
        true
    }

    fn call(&self, _: &mut Vm, _: &Call) -> JsResult {
        Ok(Value::Null)
    }
}

/// A module that is not made of JavaScript.
#[derive(Debug, Default)]
struct OtherModule(Cell<Value>);

impl HostData for OtherModule {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0.get());
    }

    fn module_source_name(&self) -> Option<&'static str> {
        Some("Other")
    }
}

impl HostModule for OtherModule {
    fn imports(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn exports(&self) -> Vec<String> {
        Vec::new()
    }

    fn source(&self, vm: &mut Vm) -> JsResult {
        if self.0.get().is_undefined() {
            let [_, parent] = vm.abstract_module_source();
            let object = vm.new_host_object(None, 0, Some(Rc::new(Self::default())), None);
            // Like the prototype of `WebAssembly.Module`.
            let prototype = vm.new_object();
            vm.set_prototype(prototype, Some(parent));
            vm.set_prototype(object, Some(prototype));
            self.0.set(object.into());
        }
        Ok(self.0.get())
    }

    fn evaluate(self: Rc<Self>, _: &mut Vm, _: ModuleId, _: Vec<HostImport>) -> JsResult<()> {
        Ok(())
    }
}

fn add_set_timeout(vm: &mut Vm) {
    let global = vm.global();
    vm.define_function(global, "setTimeout", 2, |vm, call| {
        let delay = vm.to_number(call.arg(vm, 1))?.clamp(0.0, 1e6);
        let due = Instant::now() + Duration::from_secs_f64(delay / 1000.0);
        let callback = vm.persist(call.arg(vm, 0));
        if let Some(data) = vm.host_data::<TestData>() {
            data.timers.push((due, callback));
            data.timers.sort_by_key(|(due, _)| *due);
        }
        Ok(Value::Undefined)
    });
}

/// Defines what tests and their agents both have in `$262.agent`.
fn new_agent_object(vm: &mut Vm) -> ObjectId {
    let object = vm.new_object();
    vm.define_function(object, "sleep", 1, |vm, call| {
        let time = vm.to_number(call.arg(vm, 0))?.clamp(0.0, 1e6);
        std::thread::sleep(Duration::from_secs_f64(time / 1000.0));
        Ok(Value::Undefined)
    });
    vm.define_function(object, "monotonicNow", 0, |_, _| {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        Ok(Value::Number(START.elapsed().as_secs_f64() * 1000.0))
    });
    object
}

/// `$262.agent` of a test.
fn add_agents(vm: &mut Vm, object: ObjectId) {
    let agent = new_agent_object(vm);
    vm.define_function(agent, "start", 1, |vm, call| {
        let source = vm.to_js_string(call.arg(vm, 0))?.to_string();
        let Some(data) = vm.host_data::<TestData>() else { return Ok(Value::Undefined) };
        let (sender, receiver) = sync_channel(0);
        data.agents.broadcasts.push(sender);
        let agents = Agents {
            received: Some(receiver),
            reports: Arc::clone(&data.agents.reports),
            is_over: Arc::clone(&data.agents.is_over),
            timeout: data.agents.timeout,
            ..Agents::default()
        };
        std::thread::spawn(move || run_agent(&source, agents));
        Ok(Value::Undefined)
    });
    vm.define_function(agent, "broadcast", 1, |vm, call| {
        let Some(memory) = vm.shared_memory(call.arg(vm, 0)) else {
            return vm.throw_type("Only a SharedArrayBuffer can be broadcast");
        };
        if let Some(data) = vm.host_data::<TestData>() {
            // An agent that ended early has reported why.
            data.agents.broadcasts.iter().for_each(|agent| drop(agent.send(Arc::clone(&memory))));
        }
        Ok(Value::Undefined)
    });
    vm.define_function(agent, "getReport", 0, |vm, _| {
        let data = vm.host_data::<TestData>();
        let report = data.and_then(|d| d.agents.reports.lock().ok()?.pop_front());
        Ok(report.map_or(Value::Null, |report| vm.new_string(&report)))
    });
    let name = vm.key("agent");
    vm.define_value(object, name, agent.into(), spook_js::Flags::ALL);
}

fn run_agent(source: &str, agents: Agents) {
    let hooks = TestHooks { deadline: Instant::now() + agents.timeout, is_over: Arc::clone(&agents.is_over) };
    let mut vm = Vm::new(Box::new(hooks), Limits { can_block: true, ..Limits::default() });
    let reports = Arc::clone(&agents.reports);
    vm.set_host_data(Box::new(TestData { agents, ..TestData::default() }));
    let agent = new_agent_object(&mut vm);
    vm.define_function(agent, "receiveBroadcast", 1, |vm, call| {
        let received = vm.host_data::<TestData>().and_then(|d| d.agents.received.as_ref()?.recv().ok());
        let Some(memory) = received else { return Ok(Value::Undefined) };
        let buffer = vm.new_shared_array_buffer(memory);
        vm.call(call.arg(vm, 0), Value::Undefined, &[buffer.into()])
    });
    vm.define_function(agent, "report", 1, |vm, call| {
        let text = vm.to_js_string(call.arg(vm, 0))?.to_string();
        if let Some(Ok(mut reports)) = vm.host_data::<TestData>().map(|d| d.agents.reports.lock()) {
            reports.push_back(text);
        }
        Ok(Value::Undefined)
    });
    vm.define_function(agent, "leaving", 0, |vm, _| {
        if let Some(data) = vm.host_data::<TestData>() {
            data.agents.is_leaving = true;
        }
        Ok(Value::Undefined)
    });
    let (global, object, name) = (vm.global(), vm.new_object(), vm.key("agent"));
    vm.define_value(object, name, agent.into(), spook_js::Flags::ALL);
    let name = vm.key("$262");
    vm.define_value(global, name, object.into(), spook_js::Flags::HIDDEN);
    let result = vm.run_script(source, "agent").map(drop).and_then(|()| run_events(&mut vm));
    if let Err(Error::Exception(error)) = result {
        let text = vm.describe_exception(error);
        reports.lock().into_iter().for_each(|mut reports| reports.push_back(text.clone()));
    }
}

/// Defines `print` and `$262` in the current realm. Returns `$262`.
fn add_test_object(vm: &mut Vm) -> ObjectId {
    let global = vm.global();
    vm.define_function(global, "print", 1, |vm, call| {
        let text = vm.to_js_string(call.arg(vm, 0))?.to_string();
        if let Some(data) = vm.host_data::<TestData>() {
            data.printed.push(text);
        }
        Ok(Value::Undefined)
    });
    let object = vm.new_object();
    vm.define_function(object, "evalScript", 1, |vm, call| {
        let source = vm.to_js_string(call.arg(vm, 0))?.to_string();
        vm.run_script(&source, "evalScript")
    });
    vm.define_function(object, "createRealm", 0, |vm, _| {
        let realm = vm.create_realm();
        Ok(vm.in_realm(realm, add_test_object).into())
    });
    vm.define_function(object, "detachArrayBuffer", 1, |vm, call| {
        if let Value::Object(buffer) = call.arg(vm, 0) {
            vm.detach_array_buffer(buffer);
        }
        Ok(Value::Null)
    });
    vm.define_function(object, "gc", 0, |vm, _| {
        vm.collect_garbage();
        Ok(Value::Undefined)
    });
    add_agents(vm, object);
    let (name, all) = (vm.key("IsHTMLDDA"), vm.new_host_object(Some(Rc::new(All)), 0, None, None));
    vm.make_undetectable(all);
    vm.define_value(object, name, all.into(), spook_js::Flags::ALL);
    let (name, [source, _]) = (vm.key("AbstractModuleSource"), vm.abstract_module_source());
    vm.define_value(object, name, source.into(), spook_js::Flags::ALL);
    let name = vm.key("global");
    vm.define_value(object, name, global.into(), spook_js::Flags::ALL);
    let name = vm.key("$262");
    vm.define_value(global, name, object.into(), spook_js::Flags::HIDDEN);
    object
}
